/*-------------------------------------------------------------------------
 *
 * basebackup_throttle.rs
 *	  Basebackup sink implementing throttling. Data is forwarded to the
 *	  next base backup sink in the chain at a rate no greater than the
 *	  configured maximum.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_throttle.rs
 *
 * Ported from basebackup_throttle.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{align_of, offset_of, size_of};

use pg_sys::*;

pg_check_decl!(bbsink_throttle_new(_, _));

#[repr(C)]
struct bbsink_throttle {
    /* Common information for all types of sink. */
    base: bbsink,

    /* The actual number of bytes, transfer of which may cause sleep. */
    throttling_sample: uint64,

    /* Amount of data already transferred but not yet throttled.  */
    throttling_counter: int64,

    /* The minimum time required to transfer throttling_sample bytes. */
    elapsed_min_unit: TimeOffset,

    /* The last check of the transfer rate. */
    throttled_last: TimestampTz,
}

/* The layout of the C's struct (sizeof/offsetof of the C, arm64 macOS). */
const _: () = assert!(size_of::<bbsink>() == 40);
const _: () = assert!(align_of::<bbsink_throttle>() == 8);
const _: () = assert!(offset_of!(bbsink_throttle, base) == 0);
const _: () = assert!(offset_of!(bbsink_throttle, throttling_sample) == 40);
const _: () = assert!(offset_of!(bbsink_throttle, throttling_counter) == 48);
const _: () = assert!(offset_of!(bbsink_throttle, elapsed_min_unit) == 56);
const _: () = assert!(offset_of!(bbsink_throttle, throttled_last) == 64);
const _: () = assert!(size_of::<bbsink_throttle>() == 72);

/*
 * bbsink_throttle_begin_backup, bbsink_throttle_archive_contents and
 * bbsink_throttle_manifest_contents are static in the C, but are called
 * through the function pointers of the table below, so they have the C ABI.
 */
static bbsink_throttle_ops: bbsink_ops = bbsink_ops {
    begin_backup: Some(bbsink_throttle_begin_backup),
    begin_archive: Some(bbsink_forward_begin_archive),
    archive_contents: Some(bbsink_throttle_archive_contents),
    end_archive: Some(bbsink_forward_end_archive),
    begin_manifest: Some(bbsink_forward_begin_manifest),
    manifest_contents: Some(bbsink_throttle_manifest_contents),
    end_manifest: Some(bbsink_forward_end_manifest),
    end_backup: Some(bbsink_forward_end_backup),
    cleanup: Some(bbsink_forward_cleanup),
};

/*
 * How frequently to throttle, as a fraction of the specified rate-second.
 */
/* #define THROTTLING_FREQUENCY	8: an int */
const THROTTLING_FREQUENCY: c_int = 8;

/*
 * Create a new basebackup sink that performs throttling and forwards data
 * to a successor sink.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_throttle_new(next: *mut bbsink, maxrate: uint32) -> *mut bbsink {
    let sink: *mut bbsink_throttle;

    Assert!(!next.is_null());
    Assert!(maxrate > 0);

    sink = palloc0_object::<bbsink_throttle>();
    /* *((const bbsink_ops **) &sink->base.bbs_ops) = &bbsink_throttle_ops; */
    (*sink).base.bbs_ops = &raw const bbsink_throttle_ops;
    (*sink).base.bbs_next = next;

    /*
     * (int64) maxrate * (int64) 1024 / THROTTLING_FREQUENCY, in int64 (the
     * int divisor is converted to it); assigned to the uint64 field.
     */
    (*sink).throttling_sample =
        ((maxrate as int64).wrapping_mul(1024 as int64) / THROTTLING_FREQUENCY as int64) as uint64;

    /*
     * The minimum amount of time for throttling_sample bytes to be
     * transferred.
     */
    /* USECS_PER_SEC / THROTTLING_FREQUENCY: int64 */
    (*sink).elapsed_min_unit = USECS_PER_SEC / THROTTLING_FREQUENCY as int64;

    &raw mut (*sink).base
}

/*
 * There's no real work to do here, but we need to record the current time so
 * that it can be used for future calculations.
 */
unsafe extern "C" fn bbsink_throttle_begin_backup(sink: *mut bbsink) {
    let mysink: *mut bbsink_throttle = sink as *mut bbsink_throttle;

    bbsink_forward_begin_backup(sink);

    /* The 'real data' starts now (header was ignored). */
    (*mysink).throttled_last = GetCurrentTimestamp();
}

/*
 * First throttle, and then pass archive contents to next sink.
 */
unsafe extern "C" fn bbsink_throttle_archive_contents(sink: *mut bbsink, len: usize) {
    throttle(sink as *mut bbsink_throttle, len);

    bbsink_forward_archive_contents(sink, len);
}

/*
 * First throttle, and then pass manifest contents to next sink.
 */
unsafe extern "C" fn bbsink_throttle_manifest_contents(sink: *mut bbsink, len: usize) {
    throttle(sink as *mut bbsink_throttle, len);

    bbsink_forward_manifest_contents(sink, len);
}

/*
 * Increment the network transfer counter by the given number of bytes,
 * and sleep if necessary to comply with the requested network transfer
 * rate.
 */
unsafe fn throttle(sink: *mut bbsink_throttle, increment: usize) {
    let elapsed_min: TimeOffset;

    Assert!((*sink).throttling_counter >= 0);

    /*
     * int64 += size_t: the sum is computed in uint64 (size_t) and converted
     * back to int64.
     */
    (*sink).throttling_counter =
        ((*sink).throttling_counter as uint64).wrapping_add(increment as uint64) as int64;
    /* int64 < uint64: compared as uint64 */
    if ((*sink).throttling_counter as uint64) < (*sink).throttling_sample {
        return;
    }

    /* How much time should have elapsed at minimum? */
    /*
     * int64 / uint64 is computed in uint64, and so is the int64 * uint64
     * product; the result is converted to the int64 TimeOffset.  The divisor
     * is never 0: bbsink_throttle_new() makes it maxrate * 128, maxrate > 0.
     */
    elapsed_min = ((*sink).elapsed_min_unit as uint64)
        .wrapping_mul(((*sink).throttling_counter as uint64) / (*sink).throttling_sample)
        as TimeOffset;

    /*
     * Since the latch could be set repeatedly because of concurrently WAL
     * activity, sleep in a loop to ensure enough time has passed.
     */
    loop {
        let elapsed: TimeOffset;
        let sleep: TimeOffset;
        let wait_result: c_int;

        /* Time elapsed since the last measurement (and possible wake up). */
        elapsed = GetCurrentTimestamp().wrapping_sub((*sink).throttled_last);

        /* sleep if the transfer is faster than it should be */
        sleep = elapsed_min.wrapping_sub(elapsed);
        if sleep <= 0 {
            break;
        }

        ResetLatch(MyLatch);

        /* We're eating a potentially set latch, so check for interrupts */
        CHECK_FOR_INTERRUPTS();

        /*
         * (TAR_SEND_SIZE / throttling_sample * elapsed_min_unit) should be
         * the maximum time to sleep. Thus the cast to long is safe.
         */
        wait_result = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            (sleep / 1000) as c_long,
            WAIT_EVENT_BASE_BACKUP_THROTTLE as uint32,
        );

        if (wait_result & WL_LATCH_SET) != 0 {
            CHECK_FOR_INTERRUPTS();
        }

        /* Done waiting? */
        if (wait_result & WL_TIMEOUT) != 0 {
            break;
        }
    }

    /*
     * As we work with integers, only whole multiple of throttling_sample was
     * processed. The rest will be done during the next call of this function.
     */
    /* int64 %= uint64: computed in uint64, converted back to int64 */
    (*sink).throttling_counter =
        (((*sink).throttling_counter as uint64) % (*sink).throttling_sample) as int64;

    /*
     * Time interval for the remaining amount and possible next increments
     * starts now.
     */
    (*sink).throttled_last = GetCurrentTimestamp();
}
