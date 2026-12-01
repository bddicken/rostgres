/*-------------------------------------------------------------------------
 *
 * skipsupport.rs
 *	  Support routines for B-Tree skip scan.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/skipsupport.rs
 *
 * Ported from skipsupport.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(PrepareSkipSupportFromOpclass(_, _, _));

/*
 * Fill in SkipSupport given an operator class (opfamily + opcintype).
 *
 * On success, returns skip support struct, allocating in caller's memory
 * context.  Otherwise returns NULL, indicating that operator class has no
 * skip support function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareSkipSupportFromOpclass(
    opfamily: Oid,
    opcintype: Oid,
    reverse: bool,
) -> SkipSupport {
    let skipSupportFunction: Oid;
    let sksup: SkipSupport;

    /* Look for a skip support function */
    skipSupportFunction =
        get_opfamily_proc(opfamily, opcintype, opcintype, BTSKIPSUPPORT_PROC as int16);
    if !OidIsValid(skipSupportFunction) {
        return null_mut();
    }

    sksup = palloc_object::<SkipSupportData>();
    let _ = OidFunctionCall1(skipSupportFunction, PointerGetDatum(sksup));

    if reverse {
        /*
         * DESC/reverse case: swap low_elem with high_elem, and swap decrement
         * with increment
         */
        let low_elem: Datum = (*sksup).low_elem;
        let decrement: SkipSupportIncDec = (*sksup).decrement;

        (*sksup).low_elem = (*sksup).high_elem;
        (*sksup).decrement = (*sksup).increment;

        (*sksup).high_elem = low_elem;
        (*sksup).increment = decrement;
    }

    sksup
}
