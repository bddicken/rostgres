/*----------------------------------------------------------------------
 *
 * tableamapi.rs
 *		Support routines for API for Postgres table access methods
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/table/tableamapi.rs
 *
 * Ported from tableamapi.c.
 *----------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(GetTableAmRoutine(_));
pg_check_decl!(check_default_table_access_method(_, _, _));

/*
 * GetTableAmRoutine
 *		Call the specified access method handler routine to get its
 *		TableAmRoutine struct, which we expect to be statically allocated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTableAmRoutine(amhandler: Oid) -> *const TableAmRoutine {
    pg_func!(GetTableAmRoutine);
    let datum: Datum;
    let routine: *const TableAmRoutine;

    datum = OidFunctionCall0(amhandler);
    routine = DatumGetPointer(datum) as *const TableAmRoutine;

    if routine.is_null() || !IsA(routine, T_TableAmRoutine) {
        elog!(
            ERROR,
            "table access method handler %u did not return a TableAmRoutine struct",
            amhandler
        );
    }

    /*
     * Assert that all required callbacks are present. That makes it a bit
     * easier to keep AMs up to date, e.g. when forward porting them to a new
     * major version.
     */
    Assert!((*routine).scan_begin.is_some());
    Assert!((*routine).scan_end.is_some());
    Assert!((*routine).scan_rescan.is_some());
    Assert!((*routine).scan_getnextslot.is_some());

    Assert!((*routine).parallelscan_estimate.is_some());
    Assert!((*routine).parallelscan_initialize.is_some());
    Assert!((*routine).parallelscan_reinitialize.is_some());

    Assert!((*routine).index_fetch_begin.is_some());
    Assert!((*routine).index_fetch_reset.is_some());
    Assert!((*routine).index_fetch_end.is_some());
    Assert!((*routine).index_fetch_tuple.is_some());

    Assert!((*routine).tuple_fetch_row_version.is_some());
    Assert!((*routine).tuple_tid_valid.is_some());
    Assert!((*routine).tuple_get_latest_tid.is_some());
    Assert!((*routine).tuple_satisfies_snapshot.is_some());
    Assert!((*routine).index_delete_tuples.is_some());

    Assert!((*routine).tuple_insert.is_some());

    /*
     * Could be made optional, but would require throwing error during
     * parse-analysis.
     */
    Assert!((*routine).tuple_insert_speculative.is_some());
    Assert!((*routine).tuple_complete_speculative.is_some());

    Assert!((*routine).multi_insert.is_some());
    Assert!((*routine).tuple_delete.is_some());
    Assert!((*routine).tuple_update.is_some());
    Assert!((*routine).tuple_lock.is_some());

    Assert!((*routine).relation_set_new_filelocator.is_some());
    Assert!((*routine).relation_nontransactional_truncate.is_some());
    Assert!((*routine).relation_copy_data.is_some());
    Assert!((*routine).relation_copy_for_cluster.is_some());
    Assert!((*routine).relation_vacuum.is_some());
    Assert!((*routine).scan_analyze_next_block.is_some());
    Assert!((*routine).scan_analyze_next_tuple.is_some());
    Assert!((*routine).index_build_range_scan.is_some());
    Assert!((*routine).index_validate_scan.is_some());

    Assert!((*routine).relation_size.is_some());
    Assert!((*routine).relation_needs_toast_table.is_some());

    Assert!((*routine).relation_estimate_size.is_some());

    Assert!((*routine).scan_sample_next_block.is_some());
    Assert!((*routine).scan_sample_next_tuple.is_some());

    routine
}

/* check_hook: validate new default_table_access_method */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_default_table_access_method(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    pg_func!(check_default_table_access_method);

    if **newval == b'\0' as c_char {
        GUC_check_errdetail!(
            "\"%s\" cannot be empty.",
            c"default_table_access_method".as_ptr()
        );
        return false;
    }

    if strlen(*newval) >= NAMEDATALEN as usize {
        GUC_check_errdetail!(
            "\"%s\" is too long (maximum %d characters).",
            c"default_table_access_method".as_ptr(),
            (NAMEDATALEN - 1) as c_int
        );
        return false;
    }

    /*
     * If we aren't inside a transaction, or not connected to a database, we
     * cannot do the catalog access necessary to verify the method.  Must
     * accept the value on faith.
     */
    if IsTransactionState() && MyDatabaseId != InvalidOid {
        if !OidIsValid(get_table_am_oid(*newval, true)) {
            /*
             * When source == PGC_S_TEST, don't throw a hard error for a
             * nonexistent table access method, only a NOTICE. See comments in
             * guc.h.
             */
            if source == PGC_S_TEST {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("table access method \"%s\" does not exist", *newval)
                );
            } else {
                GUC_check_errdetail!("Table access method \"%s\" does not exist.", *newval);
                return false;
            }
        }
    }

    true
}
