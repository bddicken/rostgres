/* ----------
 * backend_progress.rs
 *
 *	Command progress reporting infrastructure.
 *
 *	Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 *	src/backend/utils/activity/backend_progress.rs
 *
 *	Ported from backend_progress.c.
 * ----------
 */

/*
 * Every function here goes through a `volatile PgBackendStatus *beentry`.
 * Each read of a field through it is a read_volatile and each write a
 * write_volatile, once at each place the C reads or writes it.  MemSet casts
 * the qualifier away in the C, so its stores are plain, as here.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};
use core::ptr::{read_volatile, write_volatile};

use pg_sys::*;

pg_check_decl!(pgstat_progress_start_command(_, _));
pg_check_decl!(pgstat_progress_update_param(_, _));
pg_check_decl!(pgstat_progress_incr_param(_, _));
pg_check_decl!(pgstat_progress_parallel_incr_param(_, _));
pg_check_decl!(pgstat_progress_update_multi_param(_, _, _));
pg_check_decl!(pgstat_progress_end_command());

/* &beentry->st_progress_param[index]: the address, unchecked as in the C */
#[inline(always)]
unsafe fn st_progress_param_at(beentry: *mut PgBackendStatus, index: c_int) -> *mut int64 {
    (&raw mut (*beentry).st_progress_param)
        .cast::<int64>()
        .offset(index as isize)
}

/*-----------
 * pgstat_progress_start_command() -
 *
 * Set st_progress_command (and st_progress_command_target) in own backend
 * entry.  Also, zero-initialize st_progress_param array.
 *-----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_progress_start_command(cmdtype: ProgressCommandType, relid: Oid) {
    let beentry: *mut PgBackendStatus = MyBEEntry;

    if beentry.is_null() || !pgstat_track_activities {
        return;
    }

    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);
    write_volatile(&raw mut (*beentry).st_progress_command, cmdtype);
    write_volatile(&raw mut (*beentry).st_progress_command_target, relid);
    MemSet(
        &raw mut (*beentry).st_progress_param,
        0,
        size_of::<[int64; PGSTAT_NUM_PROGRESS_PARAM as usize]>(),
    );
    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/*-----------
 * pgstat_progress_update_param() -
 *
 * Update index'th member in st_progress_param[] of own backend entry.
 *-----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_progress_update_param(index: c_int, val: int64) {
    let beentry: *mut PgBackendStatus = MyBEEntry;

    Assert!(index >= 0 && index < PGSTAT_NUM_PROGRESS_PARAM);

    if beentry.is_null() || !pgstat_track_activities {
        return;
    }

    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);
    write_volatile(st_progress_param_at(beentry, index), val);
    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/*-----------
 * pgstat_progress_incr_param() -
 *
 * Increment index'th member in st_progress_param[] of own backend entry.
 *-----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_progress_incr_param(index: c_int, incr: int64) {
    let beentry: *mut PgBackendStatus = MyBEEntry;

    Assert!(index >= 0 && index < PGSTAT_NUM_PROGRESS_PARAM);

    if beentry.is_null() || !pgstat_track_activities {
        return;
    }

    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);
    let param: *mut int64 = st_progress_param_at(beentry, index);
    write_volatile(param, read_volatile(param).wrapping_add(incr));
    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/*-----------
 * pgstat_progress_parallel_incr_param() -
 *
 * A variant of pgstat_progress_incr_param to allow a worker to poke at
 * a leader to do an incremental progress update.
 *-----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_progress_parallel_incr_param(index: c_int, incr: int64) {
    /*
     * Parallel workers notify a leader through a PqMsg_Progress message to
     * update progress, passing the progress index and incremented value.
     * Leaders can just call pgstat_progress_incr_param directly.
     */
    if IsParallelWorker() {
        /* uninitialized in the C: a static, so zero */
        static mut progress_message: StringInfoData =
            unsafe { MaybeUninit::zeroed().assume_init() };

        pq_beginmessage(&raw mut progress_message, PqMsg_Progress as c_char);
        pq_sendint32(&raw mut progress_message, index as uint32);
        pq_sendint64(&raw mut progress_message, incr as uint64);
        pq_endmessage(&raw mut progress_message);
    } else {
        pgstat_progress_incr_param(index, incr);
    }
}

/*-----------
 * pgstat_progress_update_multi_param() -
 *
 * Update multiple members in st_progress_param[] of own backend entry.
 * This is atomic; readers won't see intermediate states.
 *-----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_progress_update_multi_param(
    nparam: c_int,
    index: *const c_int,
    val: *const int64,
) {
    let beentry: *mut PgBackendStatus = MyBEEntry;
    let mut i: c_int;

    if beentry.is_null() || !pgstat_track_activities || nparam == 0 {
        return;
    }

    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);

    i = 0;
    while i < nparam {
        Assert!(
            *index.offset(i as isize) >= 0 && *index.offset(i as isize) < PGSTAT_NUM_PROGRESS_PARAM
        );

        write_volatile(
            st_progress_param_at(beentry, *index.offset(i as isize)),
            *val.offset(i as isize),
        );
        i += 1;
    }

    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/*-----------
 * pgstat_progress_end_command() -
 *
 * Reset st_progress_command (and st_progress_command_target) in own backend
 * entry.  This signals the end of the command.
 *-----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_progress_end_command() {
    let beentry: *mut PgBackendStatus = MyBEEntry;

    if beentry.is_null() || !pgstat_track_activities {
        return;
    }

    if read_volatile(&raw const (*beentry).st_progress_command) == PROGRESS_COMMAND_INVALID {
        return;
    }

    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);
    write_volatile(
        &raw mut (*beentry).st_progress_command,
        PROGRESS_COMMAND_INVALID,
    );
    write_volatile(&raw mut (*beentry).st_progress_command_target, InvalidOid);
    PGSTAT_END_WRITE_ACTIVITY(beentry);
}
