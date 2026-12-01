/*-------------------------------------------------------------------------
 *
 * waitfuncs.rs
 *		Functions for SQL access to syntheses of multiple contention types.
 *
 * Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		src/backend/utils/adt/waitfuncs.rs
 *
 * Ported from waitfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::read_volatile;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(pg_isolation_test_session_is_blocked(_));

/*
 * #define UINT32_ACCESS_ONCE(var)		 ((uint32)(*((volatile uint32 *)&(var))))
 *
 * The C macro takes an lvalue and applies & to it; the caller here passes
 * the address.
 */
#[inline(always)]
unsafe fn UINT32_ACCESS_ONCE(var: *const uint32) -> uint32 {
    read_volatile(var)
}

/*
 * pg_isolation_test_session_is_blocked - support function for isolationtester
 *
 * Check if specified PID is blocked by any of the PIDs listed in the second
 * argument.  Currently, this looks for blocking caused by waiting for
 * injection points, heavyweight locks, or safe snapshots.  We ignore blockage
 * caused by PIDs not directly under the isolationtester's control, eg
 * autovacuum.
 *
 * This is an undocumented function intended for use by the isolation tester,
 * and may change in future releases as required for testing purposes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_isolation_test_session_is_blocked(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_isolation_test_session_is_blocked);
    let blocked_pid: c_int = PG_GETARG_INT32(fcinfo, 0);
    let interesting_pids_a: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let proc: *mut PGPROC;
    let wait_event_type: *const c_char;
    let blocking_pids_a: *mut ArrayType;
    let interesting_pids: *mut int32;
    let blocking_pids: *mut int32;
    let num_interesting_pids: c_int;
    let num_blocking_pids: c_int;
    let mut dummy: c_int = 0;
    let mut i: c_int;
    let mut j: c_int;

    /* Check if blocked_pid is in an injection point. */
    proc = BackendPidGetProc(blocked_pid);
    if proc.is_null() {
        return BoolGetDatum(false); /* session gone: definitely unblocked */
    }
    wait_event_type =
        pgstat_get_wait_event_type(UINT32_ACCESS_ONCE(&raw const (*proc).wait_event_info));
    if !wait_event_type.is_null() && strcmp(c"InjectionPoint".as_ptr(), wait_event_type) == 0 {
        return BoolGetDatum(true);
    }

    /* Validate the passed-in array */
    Assert!(ARR_ELEMTYPE(interesting_pids_a) == INT4OID as Oid);
    if array_contains_nulls(interesting_pids_a) {
        elog!(ERROR, "array must not contain nulls");
    }
    interesting_pids = ARR_DATA_PTR(interesting_pids_a) as *mut int32;
    num_interesting_pids =
        ArrayGetNItems(ARR_NDIM(interesting_pids_a), ARR_DIMS(interesting_pids_a));

    /*
     * Get the PIDs of all sessions blocking the given session's attempt to
     * acquire heavyweight locks.
     */
    blocking_pids_a = DatumGetArrayTypeP(DirectFunctionCall1(
        pg_blocking_pids,
        Int32GetDatum(blocked_pid),
    ));

    Assert!(ARR_ELEMTYPE(blocking_pids_a) == INT4OID as Oid);
    Assert!(!array_contains_nulls(blocking_pids_a));
    blocking_pids = ARR_DATA_PTR(blocking_pids_a) as *mut int32;
    num_blocking_pids = ArrayGetNItems(ARR_NDIM(blocking_pids_a), ARR_DIMS(blocking_pids_a));

    /*
     * Check if any of these are in the list of interesting PIDs, that being
     * the sessions that the isolation tester is running.  We don't use
     * "arrayoverlaps" here, because it would lead to cache lookups and one of
     * our goals is to run quickly with debug_discard_caches > 0.  We expect
     * blocking_pids to be usually empty and otherwise a very small number in
     * isolation tester cases, so make that the outer loop of a naive search
     * for a match.
     */
    i = 0;
    while i < num_blocking_pids {
        j = 0;
        while j < num_interesting_pids {
            if *blocking_pids.add(i as usize) == *interesting_pids.add(j as usize) {
                return BoolGetDatum(true);
            }
            j += 1;
        }
        i += 1;
    }

    /*
     * Check if blocked_pid is waiting for a safe snapshot.  We could in
     * theory check the resulting array of blocker PIDs against the
     * interesting PIDs list, but since there is no danger of autovacuum
     * blocking GetSafeSnapshot there seems to be no point in expending cycles
     * on allocating a buffer and searching for overlap; so it's presently
     * sufficient for the isolation tester's purposes to use a single element
     * buffer and check if the number of safe snapshot blockers is non-zero.
     */
    if GetSafeSnapshotBlockingPids(blocked_pid, &raw mut dummy, 1) > 0 {
        return BoolGetDatum(true);
    }

    BoolGetDatum(false)
}
