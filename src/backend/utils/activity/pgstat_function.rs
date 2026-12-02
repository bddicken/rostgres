/* -------------------------------------------------------------------------
 *
 * pgstat_function.rs
 *	  Implementation of function statistics.
 *
 * This file contains the implementation of function statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_function.rs
 *
 * Ported from pgstat_function.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pgstat_create_function(_));
pg_check_decl!(pgstat_drop_function(_));
pg_check_decl!(pgstat_init_function_usage(_, _));
pg_check_decl!(pgstat_end_function_usage(_, _));
pg_check_decl!(pgstat_function_flush_cb(_, _));
pg_check_decl!(pgstat_function_reset_timestamp_cb(_, _));
pg_check_decl!(find_funcstat_entry(_));
pg_check_decl!(pgstat_fetch_stat_funcentry(_));

/* ----------
 * GUC parameters
 * ----------
 */
#[unsafe(no_mangle)]
pub static mut pgstat_track_functions: c_int = TRACK_FUNC_OFF as c_int;

/* pgstat_track_functions has the type pgstat.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::pgstat_track_functions,
            &raw mut pgstat_track_functions,
        ];
    }
};

/*
 * Total time charged to functions so far in the current backend.
 * We use this to help separate "self" and "other" time charges.
 * (We assume this initializes to zero.)
 */
/* uninitialized in the C: a static, so zero */
static mut total_func_time: instr_time = unsafe { MaybeUninit::zeroed().assume_init() };

/*
 * Ensure that stats are dropped if transaction aborts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_create_function(proid: Oid) {
    pgstat_create_transactional(
        PGSTAT_KIND_FUNCTION as PgStat_Kind,
        MyDatabaseId,
        proid as uint64,
    );
}

/*
 * Ensure that stats are dropped if transaction commits.
 *
 * NB: This is only reliable because pgstat_init_function_usage() does some
 * extra work. If other places start emitting function stats they likely need
 * similar logic.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_function(proid: Oid) {
    pgstat_drop_transactional(
        PGSTAT_KIND_FUNCTION as PgStat_Kind,
        MyDatabaseId,
        proid as uint64,
    );
}

/*
 * Initialize function call usage data.
 * Called by the executor before invoking a function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_init_function_usage(
    fcinfo: FunctionCallInfo,
    fcu: *mut PgStat_FunctionCallUsage,
) {
    pg_func!(pgstat_init_function_usage);
    let entry_ref: *mut PgStat_EntryRef;
    let pending: *mut PgStat_FunctionCounts;
    let mut created_entry: bool = false;

    if pgstat_track_functions <= (*(*fcinfo).flinfo).fn_stats as c_int {
        /* stats not wanted */
        (*fcu).fs = null_mut();
        return;
    }

    entry_ref = pgstat_prep_pending_entry(
        PGSTAT_KIND_FUNCTION as PgStat_Kind,
        MyDatabaseId,
        (*(*fcinfo).flinfo).fn_oid as uint64,
        &raw mut created_entry,
    );

    /*
     * If no shared entry already exists, check if the function has been
     * deleted concurrently. This can go unnoticed until here because
     * executing a statement that just calls a function, does not trigger
     * cache invalidation processing. The reason we care about this case is
     * that otherwise we could create a new stats entry for an already dropped
     * function (for relations etc this is not possible because emitting stats
     * requires a lock for the relation to already have been acquired).
     *
     * It's somewhat ugly to have a behavioral difference based on
     * track_functions being enabled/disabled. But it seems acceptable, given
     * that there's already behavioral differences depending on whether the
     * function is the caches etc.
     *
     * For correctness it'd be sufficient to set ->dropped to true. However,
     * the accepted invalidation will commonly cause "low level" failures in
     * PL code, with an OID in the error message. Making this harder to
     * test...
     */
    if created_entry {
        AcceptInvalidationMessages();
        if !SearchSysCacheExists1(PROCOID, ObjectIdGetDatum((*(*fcinfo).flinfo).fn_oid)) {
            pgstat_drop_entry(
                PGSTAT_KIND_FUNCTION as PgStat_Kind,
                MyDatabaseId,
                (*(*fcinfo).flinfo).fn_oid as uint64,
                true,
            );
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!("function call to dropped function")
            );
        }
    }

    pending = (*entry_ref).pending as *mut PgStat_FunctionCounts;

    (*fcu).fs = pending;

    /* save stats for this function, later used to compensate for recursion */
    (*fcu).save_f_total_time = (*pending).total_time;

    /* save current backend-wide total time */
    (*fcu).save_total = total_func_time;

    /* get clock time as of function start */
    INSTR_TIME_SET_CURRENT(&raw mut (*fcu).start);
}

/*
 * Calculate function call usage and update stat counters.
 * Called by the executor after invoking a function.
 *
 * In the case of a set-returning function that runs in value-per-call mode,
 * we will see multiple pgstat_init_function_usage/pgstat_end_function_usage
 * calls for what the user considers a single call of the function.  The
 * finalize flag should be TRUE on the last call.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_end_function_usage(
    fcu: *mut PgStat_FunctionCallUsage,
    finalize: bool,
) {
    let fs: *mut PgStat_FunctionCounts = (*fcu).fs;
    /* uninitialized in the C */
    let mut total: instr_time = MaybeUninit::zeroed().assume_init();
    let mut others: instr_time;
    let mut self_: instr_time;

    /* stats not wanted? */
    if fs.is_null() {
        return;
    }

    /* total elapsed time in this function call */
    INSTR_TIME_SET_CURRENT(&raw mut total);
    INSTR_TIME_SUBTRACT(&raw mut total, (*fcu).start);

    /* self usage: elapsed minus anything already charged to other calls */
    others = total_func_time;
    INSTR_TIME_SUBTRACT(&raw mut others, (*fcu).save_total);
    self_ = total;
    INSTR_TIME_SUBTRACT(&raw mut self_, others);

    /* update backend-wide total time */
    INSTR_TIME_ADD(&raw mut total_func_time, self_);

    /*
     * Compute the new total_time as the total elapsed time added to the
     * pre-call value of total_time.  This is necessary to avoid
     * double-counting any time taken by recursive calls of myself.  (We do
     * not need any similar kluge for self time, since that already excludes
     * any recursive calls.)
     */
    INSTR_TIME_ADD(&raw mut total, (*fcu).save_f_total_time);

    /* update counters in function stats table */
    if finalize {
        (*fs).numcalls = (*fs).numcalls.wrapping_add(1);
    }
    (*fs).total_time = total;
    INSTR_TIME_ADD(&raw mut (*fs).self_time, self_);
}

/*
 * Flush out pending stats for the entry
 *
 * If nowait is true and the lock could not be immediately acquired, returns
 * false without flushing the entry.  Otherwise returns true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_function_flush_cb(
    entry_ref: *mut PgStat_EntryRef,
    nowait: bool,
) -> bool {
    let localent: *mut PgStat_FunctionCounts;
    let shfuncent: *mut PgStatShared_Function;

    localent = (*entry_ref).pending as *mut PgStat_FunctionCounts;
    shfuncent = (*entry_ref).shared_stats as *mut PgStatShared_Function;

    /* localent always has non-zero content */

    if !pgstat_lock_entry(entry_ref, nowait) {
        return false;
    }

    (*shfuncent).stats.numcalls = (*shfuncent)
        .stats
        .numcalls
        .wrapping_add((*localent).numcalls);
    (*shfuncent).stats.total_time = (*shfuncent)
        .stats
        .total_time
        .wrapping_add(INSTR_TIME_GET_MICROSEC((*localent).total_time));
    (*shfuncent).stats.self_time = (*shfuncent)
        .stats
        .self_time
        .wrapping_add(INSTR_TIME_GET_MICROSEC((*localent).self_time));

    pgstat_unlock_entry(entry_ref);

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_function_reset_timestamp_cb(
    header: *mut PgStatShared_Common,
    ts: TimestampTz,
) {
    (*(header as *mut PgStatShared_Function))
        .stats
        .stat_reset_timestamp = ts;
}

/*
 * find any existing PgStat_FunctionCounts entry for specified function
 *
 * If no entry, return NULL, don't create a new one
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_funcstat_entry(func_id: Oid) -> *mut PgStat_FunctionCounts {
    let entry_ref: *mut PgStat_EntryRef;

    entry_ref = pgstat_fetch_pending_entry(
        PGSTAT_KIND_FUNCTION as PgStat_Kind,
        MyDatabaseId,
        func_id as uint64,
    );

    if !entry_ref.is_null() {
        return (*entry_ref).pending as *mut PgStat_FunctionCounts;
    }
    null_mut()
}

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * the collected statistics for one function or NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_funcentry(func_id: Oid) -> *mut PgStat_StatFuncEntry {
    pgstat_fetch_entry(
        PGSTAT_KIND_FUNCTION as PgStat_Kind,
        MyDatabaseId,
        func_id as uint64,
        null_mut(),
    ) as *mut PgStat_StatFuncEntry
}
