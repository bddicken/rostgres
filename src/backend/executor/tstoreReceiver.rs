/*-------------------------------------------------------------------------
 *
 * tstoreReceiver.rs
 *	  An implementation of DestReceiver that stores the result tuples in
 *	  a Tuplestore.
 *
 * Optionally, we can force detoasting (but not decompression) of out-of-line
 * toasted values.  This is to support cursors WITH HOLD, which must retain
 * data even if the underlying table is dropped.
 *
 * Also optionally, we can apply a tuple conversion map before storing.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/executor/tstoreReceiver.rs
 *
 * Ported from tstoreReceiver.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(CreateTuplestoreDestReceiver());
pg_check_decl!(SetTuplestoreDestReceiverParams(_, _, _, _, _, _));

#[repr(C)]
struct TStoreState {
    pub_: DestReceiver,
    /* parameters: */
    tstore: *mut Tuplestorestate,   /* where to put the data */
    cxt: MemoryContext,             /* context containing tstore */
    detoast: bool,                  /* were we told to detoast? */
    target_tupdesc: TupleDesc,      /* target tupdesc, or NULL if none */
    map_failure_msg: *const c_char, /* tupdesc mapping failure message */
    /* workspace: */
    outvalues: *mut Datum,           /* values array for result tuple */
    tofree: *mut Datum,              /* temp values to be pfree'd */
    tupmap: *mut TupleConversionMap, /* conversion map, if needed */
    mapslot: *mut TupleTableSlot,    /* slot for mapped tuples */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<TStoreState>() == 112);
const _: () = assert!(offset_of!(TStoreState, pub_) == 0);
const _: () = assert!(offset_of!(TStoreState, tstore) == 40);
const _: () = assert!(offset_of!(TStoreState, cxt) == 48);
const _: () = assert!(offset_of!(TStoreState, detoast) == 56);
const _: () = assert!(offset_of!(TStoreState, target_tupdesc) == 64);
const _: () = assert!(offset_of!(TStoreState, map_failure_msg) == 72);
const _: () = assert!(offset_of!(TStoreState, outvalues) == 80);
const _: () = assert!(offset_of!(TStoreState, tofree) == 88);
const _: () = assert!(offset_of!(TStoreState, tupmap) == 96);
const _: () = assert!(offset_of!(TStoreState, mapslot) == 104);

/*
 * Prepare to receive tuples from executor.
 */
#[allow(unused_variables)]
unsafe extern "C" fn tstoreStartupReceiver(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    let myState: *mut TStoreState = self_ as *mut TStoreState;
    let mut needtoast: bool = false;
    let natts: c_int = (*typeinfo).natts;
    let mut i: c_int;

    /* Check if any columns require detoast work */
    if (*myState).detoast {
        i = 0;
        while i < natts {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(typeinfo, i);

            if CompactAttribute::attisdropped_raw(attr) {
                i += 1;
                continue;
            }
            if (*attr).attlen as c_int == -1 {
                needtoast = true;
                break;
            }
            i += 1;
        }
    }

    /* Check if tuple conversion is needed */
    if !(*myState).target_tupdesc.is_null() {
        (*myState).tupmap = convert_tuples_by_position(
            typeinfo,
            (*myState).target_tupdesc,
            (*myState).map_failure_msg,
        );
    } else {
        (*myState).tupmap = null_mut();
    }

    /* Set up appropriate callback */
    if needtoast {
        Assert!((*myState).tupmap.is_null());
        (*myState).pub_.receiveSlot = Some(tstoreReceiveSlot_detoast);
        /* Create workspace */
        (*myState).outvalues = MemoryContextAlloc(
            (*myState).cxt,
            (natts as usize).wrapping_mul(size_of::<Datum>()),
        ) as *mut Datum;
        (*myState).tofree = MemoryContextAlloc(
            (*myState).cxt,
            (natts as usize).wrapping_mul(size_of::<Datum>()),
        ) as *mut Datum;
        (*myState).mapslot = null_mut();
    } else if !(*myState).tupmap.is_null() {
        (*myState).pub_.receiveSlot = Some(tstoreReceiveSlot_tupmap);
        (*myState).outvalues = null_mut();
        (*myState).tofree = null_mut();
        (*myState).mapslot =
            MakeSingleTupleTableSlot((*myState).target_tupdesc, &raw const TTSOpsVirtual);
    } else {
        (*myState).pub_.receiveSlot = Some(tstoreReceiveSlot_notoast);
        (*myState).outvalues = null_mut();
        (*myState).tofree = null_mut();
        (*myState).mapslot = null_mut();
    }
}

/*
 * Receive a tuple from the executor and store it in the tuplestore.
 * This is for the easy case where we don't have to detoast nor map anything.
 */
unsafe extern "C" fn tstoreReceiveSlot_notoast(
    slot: *mut TupleTableSlot,
    self_: *mut DestReceiver,
) -> bool {
    let myState: *mut TStoreState = self_ as *mut TStoreState;

    tuplestore_puttupleslot((*myState).tstore, slot);

    true
}

/*
 * Receive a tuple from the executor and store it in the tuplestore.
 * This is for the case where we have to detoast any toasted values.
 */
unsafe extern "C" fn tstoreReceiveSlot_detoast(
    slot: *mut TupleTableSlot,
    self_: *mut DestReceiver,
) -> bool {
    let myState: *mut TStoreState = self_ as *mut TStoreState;
    let typeinfo: TupleDesc = (*slot).tts_tupleDescriptor;
    let natts: c_int = (*typeinfo).natts;
    let mut nfree: c_int;
    let mut i: c_int;
    let oldcxt: MemoryContext;

    /* Make sure the tuple is fully deconstructed */
    slot_getallattrs(slot);

    /*
     * Fetch back any out-of-line datums.  We build the new datums array in
     * myState->outvalues[] (but we can re-use the slot's isnull array). Also,
     * remember the fetched values to free afterwards.
     */
    nfree = 0;
    i = 0;
    while i < natts {
        let mut val: Datum = *(*slot).tts_values.offset(i as isize);
        let attr: *mut CompactAttribute = TupleDescCompactAttr(typeinfo, i);

        if !CompactAttribute::attisdropped_raw(attr)
            && (*attr).attlen as c_int == -1
            && !*(*slot).tts_isnull.offset(i as isize)
        {
            if VARATT_IS_EXTERNAL(DatumGetPointer(val)) {
                val = PointerGetDatum(detoast_external_attr(DatumGetPointer(val) as *mut varlena));
                *(*myState).tofree.offset(nfree as isize) = val;
                nfree += 1;
            }
        }

        *(*myState).outvalues.offset(i as isize) = val;
        i += 1;
    }

    /*
     * Push the modified tuple into the tuplestore.
     */
    oldcxt = MemoryContextSwitchTo((*myState).cxt);
    tuplestore_putvalues(
        (*myState).tstore,
        typeinfo,
        (*myState).outvalues,
        (*slot).tts_isnull,
    );
    MemoryContextSwitchTo(oldcxt);

    /* And release any temporary detoasted values */
    i = 0;
    while i < nfree {
        pfree(DatumGetPointer(*(*myState).tofree.offset(i as isize)));
        i += 1;
    }

    true
}

/*
 * Receive a tuple from the executor and store it in the tuplestore.
 * This is for the case where we must apply a tuple conversion map.
 */
unsafe extern "C" fn tstoreReceiveSlot_tupmap(
    slot: *mut TupleTableSlot,
    self_: *mut DestReceiver,
) -> bool {
    let myState: *mut TStoreState = self_ as *mut TStoreState;

    execute_attr_map_slot((*(*myState).tupmap).attrMap, slot, (*myState).mapslot);
    tuplestore_puttupleslot((*myState).tstore, (*myState).mapslot);

    true
}

/*
 * Clean up at end of an executor run
 */
unsafe extern "C" fn tstoreShutdownReceiver(self_: *mut DestReceiver) {
    let myState: *mut TStoreState = self_ as *mut TStoreState;

    /* Release workspace if any */
    if !(*myState).outvalues.is_null() {
        pfree((*myState).outvalues as *mut c_void);
    }
    (*myState).outvalues = null_mut();
    if !(*myState).tofree.is_null() {
        pfree((*myState).tofree as *mut c_void);
    }
    (*myState).tofree = null_mut();
    if !(*myState).tupmap.is_null() {
        free_conversion_map((*myState).tupmap);
    }
    (*myState).tupmap = null_mut();
    if !(*myState).mapslot.is_null() {
        ExecDropSingleTupleTableSlot((*myState).mapslot);
    }
    (*myState).mapslot = null_mut();
}

/*
 * Destroy receiver when done with it
 */
unsafe extern "C" fn tstoreDestroyReceiver(self_: *mut DestReceiver) {
    pfree(self_ as *mut c_void);
}

/*
 * Initially create a DestReceiver object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTuplestoreDestReceiver() -> *mut DestReceiver {
    let self_: *mut TStoreState = palloc0_object::<TStoreState>();

    (*self_).pub_.receiveSlot = Some(tstoreReceiveSlot_notoast); /* might change */
    (*self_).pub_.rStartup = Some(tstoreStartupReceiver);
    (*self_).pub_.rShutdown = Some(tstoreShutdownReceiver);
    (*self_).pub_.rDestroy = Some(tstoreDestroyReceiver);
    (*self_).pub_.mydest = DestTuplestore;

    /* private fields will be set by SetTuplestoreDestReceiverParams */

    self_ as *mut DestReceiver
}

/*
 * Set parameters for a TuplestoreDestReceiver
 *
 * tStore: where to store the tuples
 * tContext: memory context containing tStore
 * detoast: forcibly detoast contained data?
 * target_tupdesc: if not NULL, forcibly convert tuples to this rowtype
 * map_failure_msg: error message to use if mapping to target_tupdesc fails
 *
 * We don't currently support both detoast and target_tupdesc at the same
 * time, just because no existing caller needs that combination.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetTuplestoreDestReceiverParams(
    self_: *mut DestReceiver,
    tStore: *mut Tuplestorestate,
    tContext: MemoryContext,
    detoast: bool,
    target_tupdesc: TupleDesc,
    map_failure_msg: *const c_char,
) {
    let myState: *mut TStoreState = self_ as *mut TStoreState;

    Assert!(!(detoast && !target_tupdesc.is_null()));

    Assert!((*myState).pub_.mydest == DestTuplestore);
    (*myState).tstore = tStore;
    (*myState).cxt = tContext;
    (*myState).detoast = detoast;
    (*myState).target_tupdesc = target_tupdesc;
    (*myState).map_failure_msg = map_failure_msg;
}
