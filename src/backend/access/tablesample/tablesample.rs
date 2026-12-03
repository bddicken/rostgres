/*-------------------------------------------------------------------------
 *
 * tablesample.rs
 *		  Support functions for TABLESAMPLE feature
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *		  src/backend/access/tablesample/tablesample.rs
 *
 * Ported from tablesample.c.
 *
 * -------------------------------------------------------------------------
 */

use core::ptr::null;

use pg_sys::*;

pg_check_decl!(GetTsmRoutine(_));

/*
 * GetTsmRoutine --- get a TsmRoutine struct by invoking the handler.
 *
 * This is a convenience routine that's just meant to check for errors.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetTsmRoutine(tsmhandler: Oid) -> *mut TsmRoutine {
    pg_func!(GetTsmRoutine);
    let datum: Datum;
    let routine: *mut TsmRoutine;

    datum = OidFunctionCall1(tsmhandler, PointerGetDatum(null::<u8>()));
    routine = DatumGetPointer(datum) as *mut TsmRoutine;
    if routine.is_null() || !IsA(routine, T_TsmRoutine) {
        elog!(
            ERROR,
            "tablesample handler function %u did not return a TsmRoutine struct",
            tsmhandler
        );
    }

    routine
}
