/*-------------------------------------------------------------------------
 *
 * trigfuncs.rs
 *	  Builtin functions for useful trigger support.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/utils/adt/trigfuncs.rs
 *
 * Ported from trigfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

use pg_sys::libc::memcmp;
use pg_sys::*;

pg_check_decl!(suppress_redundant_updates_trigger(_));

/*
 * suppress_redundant_updates_trigger
 *
 * This trigger function will inhibit an update from being done
 * if the OLD and NEW records are identical.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn suppress_redundant_updates_trigger(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(suppress_redundant_updates_trigger);
    let trigdata: *mut TriggerData = (*fcinfo).context as *mut TriggerData;
    let newtuple: HeapTuple;
    let oldtuple: HeapTuple;
    let mut rettuple: HeapTuple;
    let newheader: HeapTupleHeader;
    let oldheader: HeapTupleHeader;

    /* make sure it's called as a trigger */
    if !CALLED_AS_TRIGGER(fcinfo) {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!("suppress_redundant_updates_trigger: must be called as trigger")
        );
    }

    /* and that it's called on update */
    if !TRIGGER_FIRED_BY_UPDATE((*trigdata).tg_event) {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!("suppress_redundant_updates_trigger: must be called on update")
        );
    }

    /* and that it's called before update */
    if !TRIGGER_FIRED_BEFORE((*trigdata).tg_event) {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!("suppress_redundant_updates_trigger: must be called before update")
        );
    }

    /* and that it's called for each row */
    if TRIGGER_FIRED_FOR_ROW((*trigdata).tg_event) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!("suppress_redundant_updates_trigger: must be called for each row")
        );
    }

    /* get tuple data, set default result */
    /* rettuple = newtuple = trigdata->tg_newtuple; */
    newtuple = (*trigdata).tg_newtuple;
    rettuple = newtuple;
    oldtuple = (*trigdata).tg_trigtuple;

    newheader = (*newtuple).t_data;
    oldheader = (*oldtuple).t_data;

    /* if the tuple payload is the same ... */
    /*
     * The masks are ints, so each uint16 infomask is promoted to int before
     * it is masked.  The memcmp length is uint32 - size_t, computed in
     * size_t.
     */
    if (*newtuple).t_len == (*oldtuple).t_len
        && (*newheader).t_hoff == (*oldheader).t_hoff
        && (HeapTupleHeaderGetNatts(newheader) == HeapTupleHeaderGetNatts(oldheader))
        && (((*newheader).t_infomask as c_int & !HEAP_XACT_MASK)
            == ((*oldheader).t_infomask as c_int & !HEAP_XACT_MASK))
        && memcmp(
            (newheader as *mut c_char).add(SizeofHeapTupleHeader) as *const c_void,
            (oldheader as *mut c_char).add(SizeofHeapTupleHeader) as *const c_void,
            ((*newtuple).t_len as usize).wrapping_sub(SizeofHeapTupleHeader),
        ) == 0
    {
        /* ... then suppress the update */
        rettuple = null_mut();
    }

    PointerGetDatum(rettuple)
}
