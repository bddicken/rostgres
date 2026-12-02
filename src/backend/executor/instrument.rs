/*-------------------------------------------------------------------------
 *
 * instrument.rs
 *	 functions for instrumentation of plan execution
 *
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/executor/instrument.rs
 *
 * Ported from instrument.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case, non_upper_case_globals)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::*;

pg_check_decl!(InstrAlloc(_));
pg_check_decl!(InstrInitOptions(_, _));
pg_check_decl!(InstrStart(_));
pg_check_decl!(InstrStop(_));
pg_check_decl!(InstrAllocNode(_, _));
pg_check_decl!(InstrInitNode(_, _, _));
pg_check_decl!(InstrStartNode(_));
pg_check_decl!(InstrStopNode(_, _));
pg_check_decl!(ExecProcNodeInstr(_));
pg_check_decl!(InstrUpdateTupleCount(_, _));
pg_check_decl!(InstrEndLoop(_));
pg_check_decl!(InstrAggNode(_, _));
pg_check_decl!(InstrAllocTrigger(_, _));
pg_check_decl!(InstrStartTrigger(_));
pg_check_decl!(InstrStopTrigger(_, _));
pg_check_decl!(InstrStartParallelQuery());
pg_check_decl!(InstrEndParallelQuery(_, _));
pg_check_decl!(InstrAccumParallelQuery(_, _));
pg_check_decl!(BufferUsageAccumDiff(_, _, _));
pg_check_decl!(WalUsageAccumDiff(_, _, _));
pg_check_decl!(check_timing_clock_source(_, _, _));
pg_check_decl!(assign_timing_clock_source(_, _));
pg_check_decl!(show_timing_clock_source());

#[unsafe(no_mangle)]
pub static mut pgBufferUsage: BufferUsage = unsafe { MaybeUninit::zeroed().assume_init() };
static mut save_pgBufferUsage: BufferUsage = unsafe { MaybeUninit::zeroed().assume_init() };
#[unsafe(no_mangle)]
pub static mut pgWalUsage: WalUsage = unsafe { MaybeUninit::zeroed().assume_init() };
static mut save_pgWalUsage: WalUsage = unsafe { MaybeUninit::zeroed().assume_init() };

/* The exported variables have the types executor/instrument.h declares. */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut BufferUsage; 2] = [&raw mut pg_sys::pgBufferUsage, &raw mut pgBufferUsage];
        let _: [*mut WalUsage; 2] = [&raw mut pg_sys::pgWalUsage, &raw mut pgWalUsage];
    }
};

/* General purpose instrumentation handling */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrAlloc(instrument_options: c_int) -> *mut Instrumentation {
    let instr: *mut Instrumentation = palloc0_object::<Instrumentation>();

    InstrInitOptions(instr, instrument_options);
    instr
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrInitOptions(instr: *mut Instrumentation, instrument_options: c_int) {
    (*instr).need_bufusage = (instrument_options & INSTRUMENT_BUFFERS as c_int) != 0;
    (*instr).need_walusage = (instrument_options & INSTRUMENT_WAL as c_int) != 0;
    (*instr).need_timer = (instrument_options & INSTRUMENT_TIMER as c_int) != 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrStart(instr: *mut Instrumentation) {
    pg_func!(InstrStart);

    if (*instr).need_timer {
        if !INSTR_TIME_IS_ZERO((*instr).starttime) {
            elog!(ERROR, "InstrStart called twice in a row");
        } else {
            INSTR_TIME_SET_CURRENT_FAST(&raw mut (*instr).starttime);
        }
    }

    /* save buffer usage totals at start, if needed */
    if (*instr).need_bufusage {
        (*instr).bufusage_start = pgBufferUsage;
    }

    if (*instr).need_walusage {
        (*instr).walusage_start = pgWalUsage;
    }
}

/*
 * Helper for InstrStop() and InstrStopNode(), to avoid code duplication
 * despite slightly different needs about how time is accumulated.
 */
#[inline(always)]
unsafe fn InstrStopCommon(instr: *mut Instrumentation, accum_time: *mut instr_time) {
    pg_func!(InstrStopCommon);
    let mut endtime = MaybeUninit::<instr_time>::uninit();

    /* update the time only if the timer was requested */
    if (*instr).need_timer {
        if INSTR_TIME_IS_ZERO((*instr).starttime) {
            elog!(ERROR, "InstrStop called without start");
        }

        INSTR_TIME_SET_CURRENT_FAST(endtime.as_mut_ptr());
        INSTR_TIME_ACCUM_DIFF(accum_time, endtime.assume_init(), (*instr).starttime);

        INSTR_TIME_SET_ZERO(&raw mut (*instr).starttime);
    }

    /* Add delta of buffer usage since InstrStart to the totals */
    if (*instr).need_bufusage {
        BufferUsageAccumDiff(
            &raw mut (*instr).bufusage,
            &raw const pgBufferUsage,
            &raw const (*instr).bufusage_start,
        );
    }

    if (*instr).need_walusage {
        WalUsageAccumDiff(
            &raw mut (*instr).walusage,
            &raw const pgWalUsage,
            &raw const (*instr).walusage_start,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrStop(instr: *mut Instrumentation) {
    InstrStopCommon(instr, &raw mut (*instr).total);
}

/* Node instrumentation handling */

/* Allocate new node instrumentation structure */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrAllocNode(
    instrument_options: c_int,
    async_mode: bool,
) -> *mut NodeInstrumentation {
    let instr: *mut NodeInstrumentation = palloc_object::<NodeInstrumentation>();

    InstrInitNode(instr, instrument_options, async_mode);

    instr
}

/* Initialize a pre-allocated instrumentation structure. */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrInitNode(
    instr: *mut NodeInstrumentation,
    instrument_options: c_int,
    async_mode: bool,
) {
    libc::memset(instr as *mut c_void, 0, size_of::<NodeInstrumentation>());
    InstrInitOptions(&raw mut (*instr).instr, instrument_options);
    (*instr).async_mode = async_mode;
}

/* Entry to a plan node */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrStartNode(instr: *mut NodeInstrumentation) {
    InstrStart(&raw mut (*instr).instr);
}

/* Exit from a plan node */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrStopNode(instr: *mut NodeInstrumentation, nTuples: f64) {
    let save_tuplecount: f64 = (*instr).tuplecount;

    /* count the returned tuples */
    (*instr).tuplecount += nTuples;

    /*
     * Note that in contrast to InstrStop() the time is accumulated into
     * NodeInstrumentation->counter, with total only getting updated in
     * InstrEndLoop.  We need the separate counter variable because we need to
     * calculate start-up time for the first tuple in each cycle, and then
     * accumulate it together.
     */
    InstrStopCommon(&raw mut (*instr).instr, &raw mut (*instr).counter);

    /* Is this the first tuple of this cycle? */
    if !(*instr).running {
        (*instr).running = true;
        (*instr).firsttuple = (*instr).counter;
    } else {
        /*
         * In async mode, if the plan node hadn't emitted any tuples before,
         * this might be the first tuple
         */
        if (*instr).async_mode && save_tuplecount < 1.0 {
            (*instr).firsttuple = (*instr).counter;
        }
    }
}

/*
 * ExecProcNode wrapper that performs instrumentation calls.  By keeping
 * this a separate function, we avoid overhead in the normal case where
 * no instrumentation is wanted.
 *
 * This is implemented in instrument.c as all the functions it calls directly
 * are here, allowing them to be inlined even when not using LTO.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecProcNodeInstr(node: *mut PlanState) -> *mut TupleTableSlot {
    let result: *mut TupleTableSlot;

    InstrStartNode((*node).instrument);

    result = (*node).ExecProcNodeReal.unwrap_unchecked()(node);

    InstrStopNode(
        (*node).instrument,
        if TupIsNull(result) { 0.0 } else { 1.0 },
    );

    result
}

/* Update tuple count */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrUpdateTupleCount(instr: *mut NodeInstrumentation, nTuples: f64) {
    /* count the returned tuples */
    (*instr).tuplecount += nTuples;
}

/* Finish a run cycle for a plan node */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrEndLoop(instr: *mut NodeInstrumentation) {
    pg_func!(InstrEndLoop);

    /* Skip if nothing has happened, or already shut down */
    if !(*instr).running {
        return;
    }

    if !INSTR_TIME_IS_ZERO((*instr).instr.starttime) {
        elog!(ERROR, "InstrEndLoop called on running node");
    }

    /* Accumulate per-cycle statistics into totals */
    INSTR_TIME_ADD(&raw mut (*instr).startup, (*instr).firsttuple);
    INSTR_TIME_ADD(&raw mut (*instr).instr.total, (*instr).counter);
    (*instr).ntuples += (*instr).tuplecount;
    (*instr).nloops += 1.0;

    /* Reset for next cycle (if any) */
    (*instr).running = false;
    INSTR_TIME_SET_ZERO(&raw mut (*instr).instr.starttime);
    INSTR_TIME_SET_ZERO(&raw mut (*instr).counter);
    INSTR_TIME_SET_ZERO(&raw mut (*instr).firsttuple);
    (*instr).tuplecount = 0.0;
}

/*
 * Aggregate instrumentation from parallel workers. Must be called after
 * InstrEndLoop.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrAggNode(
    dst: *mut NodeInstrumentation,
    add: *mut NodeInstrumentation,
) {
    Assert!(!(*add).running);

    INSTR_TIME_ADD(&raw mut (*dst).startup, (*add).startup);
    INSTR_TIME_ADD(&raw mut (*dst).instr.total, (*add).instr.total);
    (*dst).ntuples += (*add).ntuples;
    (*dst).ntuples2 += (*add).ntuples2;
    (*dst).nloops += (*add).nloops;
    (*dst).nfiltered1 += (*add).nfiltered1;
    (*dst).nfiltered2 += (*add).nfiltered2;

    if (*dst).instr.need_bufusage {
        BufferUsageAdd(
            &raw mut (*dst).instr.bufusage,
            &raw const (*add).instr.bufusage,
        );
    }

    if (*dst).instr.need_walusage {
        WalUsageAdd(
            &raw mut (*dst).instr.walusage,
            &raw mut (*add).instr.walusage,
        );
    }
}

/* Trigger instrumentation handling */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrAllocTrigger(
    n: c_int,
    instrument_options: c_int,
) -> *mut TriggerInstrumentation {
    let tginstr: *mut TriggerInstrumentation = palloc0_array::<TriggerInstrumentation>(n as Size);
    let mut i: c_int;

    i = 0;
    while i < n {
        InstrInitOptions(
            &raw mut (*tginstr.offset(i as isize)).instr,
            instrument_options,
        );
        i += 1;
    }

    tginstr
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrStartTrigger(tginstr: *mut TriggerInstrumentation) {
    InstrStart(&raw mut (*tginstr).instr);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrStopTrigger(tginstr: *mut TriggerInstrumentation, firings: int64) {
    InstrStop(&raw mut (*tginstr).instr);
    (*tginstr).firings = (*tginstr).firings.wrapping_add(firings);
}

/* note current values during parallel executor startup */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrStartParallelQuery() {
    save_pgBufferUsage = pgBufferUsage;
    save_pgWalUsage = pgWalUsage;
}

/* report usage after parallel executor shutdown */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrEndParallelQuery(
    bufusage: *mut BufferUsage,
    walusage: *mut WalUsage,
) {
    libc::memset(bufusage as *mut c_void, 0, size_of::<BufferUsage>());
    BufferUsageAccumDiff(
        bufusage,
        &raw const pgBufferUsage,
        &raw const save_pgBufferUsage,
    );
    libc::memset(walusage as *mut c_void, 0, size_of::<WalUsage>());
    WalUsageAccumDiff(walusage, &raw const pgWalUsage, &raw const save_pgWalUsage);
}

/* accumulate work done by workers in leader's stats */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InstrAccumParallelQuery(
    bufusage: *mut BufferUsage,
    walusage: *mut WalUsage,
) {
    BufferUsageAdd(&raw mut pgBufferUsage, bufusage);
    WalUsageAdd(&raw mut pgWalUsage, walusage);
}

/* dst += add */
unsafe fn BufferUsageAdd(dst: *mut BufferUsage, add: *const BufferUsage) {
    (*dst).shared_blks_hit = (*dst).shared_blks_hit.wrapping_add((*add).shared_blks_hit);
    (*dst).shared_blks_read = (*dst)
        .shared_blks_read
        .wrapping_add((*add).shared_blks_read);
    (*dst).shared_blks_dirtied = (*dst)
        .shared_blks_dirtied
        .wrapping_add((*add).shared_blks_dirtied);
    (*dst).shared_blks_written = (*dst)
        .shared_blks_written
        .wrapping_add((*add).shared_blks_written);
    (*dst).local_blks_hit = (*dst).local_blks_hit.wrapping_add((*add).local_blks_hit);
    (*dst).local_blks_read = (*dst).local_blks_read.wrapping_add((*add).local_blks_read);
    (*dst).local_blks_dirtied = (*dst)
        .local_blks_dirtied
        .wrapping_add((*add).local_blks_dirtied);
    (*dst).local_blks_written = (*dst)
        .local_blks_written
        .wrapping_add((*add).local_blks_written);
    (*dst).temp_blks_read = (*dst).temp_blks_read.wrapping_add((*add).temp_blks_read);
    (*dst).temp_blks_written = (*dst)
        .temp_blks_written
        .wrapping_add((*add).temp_blks_written);
    INSTR_TIME_ADD(
        &raw mut (*dst).shared_blk_read_time,
        (*add).shared_blk_read_time,
    );
    INSTR_TIME_ADD(
        &raw mut (*dst).shared_blk_write_time,
        (*add).shared_blk_write_time,
    );
    INSTR_TIME_ADD(
        &raw mut (*dst).local_blk_read_time,
        (*add).local_blk_read_time,
    );
    INSTR_TIME_ADD(
        &raw mut (*dst).local_blk_write_time,
        (*add).local_blk_write_time,
    );
    INSTR_TIME_ADD(
        &raw mut (*dst).temp_blk_read_time,
        (*add).temp_blk_read_time,
    );
    INSTR_TIME_ADD(
        &raw mut (*dst).temp_blk_write_time,
        (*add).temp_blk_write_time,
    );
}

/* dst += add - sub */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BufferUsageAccumDiff(
    dst: *mut BufferUsage,
    add: *const BufferUsage,
    sub: *const BufferUsage,
) {
    (*dst).shared_blks_hit = (*dst)
        .shared_blks_hit
        .wrapping_add((*add).shared_blks_hit.wrapping_sub((*sub).shared_blks_hit));
    (*dst).shared_blks_read = (*dst).shared_blks_read.wrapping_add(
        (*add)
            .shared_blks_read
            .wrapping_sub((*sub).shared_blks_read),
    );
    (*dst).shared_blks_dirtied = (*dst).shared_blks_dirtied.wrapping_add(
        (*add)
            .shared_blks_dirtied
            .wrapping_sub((*sub).shared_blks_dirtied),
    );
    (*dst).shared_blks_written = (*dst).shared_blks_written.wrapping_add(
        (*add)
            .shared_blks_written
            .wrapping_sub((*sub).shared_blks_written),
    );
    (*dst).local_blks_hit = (*dst)
        .local_blks_hit
        .wrapping_add((*add).local_blks_hit.wrapping_sub((*sub).local_blks_hit));
    (*dst).local_blks_read = (*dst)
        .local_blks_read
        .wrapping_add((*add).local_blks_read.wrapping_sub((*sub).local_blks_read));
    (*dst).local_blks_dirtied = (*dst).local_blks_dirtied.wrapping_add(
        (*add)
            .local_blks_dirtied
            .wrapping_sub((*sub).local_blks_dirtied),
    );
    (*dst).local_blks_written = (*dst).local_blks_written.wrapping_add(
        (*add)
            .local_blks_written
            .wrapping_sub((*sub).local_blks_written),
    );
    (*dst).temp_blks_read = (*dst)
        .temp_blks_read
        .wrapping_add((*add).temp_blks_read.wrapping_sub((*sub).temp_blks_read));
    (*dst).temp_blks_written = (*dst).temp_blks_written.wrapping_add(
        (*add)
            .temp_blks_written
            .wrapping_sub((*sub).temp_blks_written),
    );
    INSTR_TIME_ACCUM_DIFF(
        &raw mut (*dst).shared_blk_read_time,
        (*add).shared_blk_read_time,
        (*sub).shared_blk_read_time,
    );
    INSTR_TIME_ACCUM_DIFF(
        &raw mut (*dst).shared_blk_write_time,
        (*add).shared_blk_write_time,
        (*sub).shared_blk_write_time,
    );
    INSTR_TIME_ACCUM_DIFF(
        &raw mut (*dst).local_blk_read_time,
        (*add).local_blk_read_time,
        (*sub).local_blk_read_time,
    );
    INSTR_TIME_ACCUM_DIFF(
        &raw mut (*dst).local_blk_write_time,
        (*add).local_blk_write_time,
        (*sub).local_blk_write_time,
    );
    INSTR_TIME_ACCUM_DIFF(
        &raw mut (*dst).temp_blk_read_time,
        (*add).temp_blk_read_time,
        (*sub).temp_blk_read_time,
    );
    INSTR_TIME_ACCUM_DIFF(
        &raw mut (*dst).temp_blk_write_time,
        (*add).temp_blk_write_time,
        (*sub).temp_blk_write_time,
    );
}

/* helper functions for WAL usage accumulation */
#[inline(always)]
unsafe fn WalUsageAdd(dst: *mut WalUsage, add: *mut WalUsage) {
    (*dst).wal_bytes = (*dst).wal_bytes.wrapping_add((*add).wal_bytes);
    (*dst).wal_records = (*dst).wal_records.wrapping_add((*add).wal_records);
    (*dst).wal_fpi = (*dst).wal_fpi.wrapping_add((*add).wal_fpi);
    (*dst).wal_fpi_bytes = (*dst).wal_fpi_bytes.wrapping_add((*add).wal_fpi_bytes);
    (*dst).wal_buffers_full = (*dst)
        .wal_buffers_full
        .wrapping_add((*add).wal_buffers_full);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalUsageAccumDiff(
    dst: *mut WalUsage,
    add: *const WalUsage,
    sub: *const WalUsage,
) {
    (*dst).wal_bytes = (*dst)
        .wal_bytes
        .wrapping_add((*add).wal_bytes.wrapping_sub((*sub).wal_bytes));
    (*dst).wal_records = (*dst)
        .wal_records
        .wrapping_add((*add).wal_records.wrapping_sub((*sub).wal_records));
    (*dst).wal_fpi = (*dst)
        .wal_fpi
        .wrapping_add((*add).wal_fpi.wrapping_sub((*sub).wal_fpi));
    (*dst).wal_fpi_bytes = (*dst)
        .wal_fpi_bytes
        .wrapping_add((*add).wal_fpi_bytes.wrapping_sub((*sub).wal_fpi_bytes));
    (*dst).wal_buffers_full = (*dst).wal_buffers_full.wrapping_add(
        (*add)
            .wal_buffers_full
            .wrapping_sub((*sub).wal_buffers_full),
    );
}

/* GUC hooks for timing_clock_source */

/*
 * PG_INSTR_TSC_CLOCK (portability/instr_time.h) is 1 exactly on x86-64
 * (`defined(__x86_64__) || defined(_M_X64)`): it is chosen by the compiler's
 * target, not by pg_config.h, so `#if PG_INSTR_TSC_CLOCK` is
 * cfg(target_arch = "x86_64") here, as in the instr_time.h twins.
 * EXEC_BACKEND is one of pg_sys's MANUAL_CFGS.
 */

#[allow(unused_variables)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_timing_clock_source(
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    /*
     * Do nothing if timing is not initialized. This is only expected on child
     * processes in EXEC_BACKEND builds, as GUC hooks can be called during
     * InitializeGUCOptions() before InitProcessGlobals() has had a chance to
     * run pg_initialize_timing(). Instead, TSC will be initialized via
     * restore_backend_variables.
     */
    #[cfg(EXEC_BACKEND)]
    if !timing_initialized {
        return true;
    }
    #[cfg(not(EXEC_BACKEND))]
    Assert!(timing_initialized);

    #[cfg(target_arch = "x86_64")]
    {
        pg_initialize_timing_tsc();

        if *newval == TIMING_CLOCK_SOURCE_TSC as c_int && timing_tsc_frequency_khz <= 0 {
            GUC_check_errdetail!("TSC is not supported as timing clock source");
            return false;
        }
    }

    true
}

#[allow(unused_variables)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_timing_clock_source(newval: c_int, extra: *mut c_void) {
    #[cfg(EXEC_BACKEND)]
    if !timing_initialized {
        return;
    }
    #[cfg(not(EXEC_BACKEND))]
    Assert!(timing_initialized);

    /*
     * Ignore the return code since the check hook already verified TSC is
     * usable if it's explicitly requested.
     */
    pg_set_timing_clock_source(newval as TimingClockSourceType);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_timing_clock_source() -> *const c_char {
    /*
     * timing_clock_source is an int; converted to the enum's unsigned type,
     * a value that is no enumerator still matches no case.
     */
    match timing_clock_source as TimingClockSourceType {
        TIMING_CLOCK_SOURCE_AUTO => {
            #[cfg(target_arch = "x86_64")]
            if pg_current_timing_clock_source() == TIMING_CLOCK_SOURCE_TSC {
                return c"auto (tsc)".as_ptr();
            }
            return c"auto (system)".as_ptr();
        }
        TIMING_CLOCK_SOURCE_SYSTEM => {
            return c"system".as_ptr();
        }
        #[cfg(target_arch = "x86_64")]
        TIMING_CLOCK_SOURCE_TSC => {
            return c"tsc".as_ptr();
        }
        _ => {}
    }

    /* unreachable */
    c"?".as_ptr()
}
