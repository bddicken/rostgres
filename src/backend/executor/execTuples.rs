/*-------------------------------------------------------------------------
 *
 * execTuples.rs
 *	  Routines dealing with TupleTableSlots.  These are used for resource
 *	  management associated with tuples (eg, releasing buffer pins for
 *	  tuples in disk buffers, or freeing the memory occupied by transient
 *	  tuples).  Slots also provide access abstraction that lets us implement
 *	  "virtual" tuples to reduce data-copying overhead.
 *
 *	  Routines dealing with the type information for tuples. Currently,
 *	  the type information for a tuple is an array of FormData_pg_attribute.
 *	  This information is needed by routines manipulating tuples
 *	  (getattribute, formtuple, etc.).
 *
 *
 *	 EXAMPLE OF HOW TABLE ROUTINES WORK
 *		Suppose we have a query such as SELECT emp.name FROM emp and we have
 *		a single SeqScan node in the query plan.
 *
 *		At ExecutorStart()
 *		----------------
 *
 *		- ExecInitSeqScan() calls ExecInitScanTupleSlot() to construct a
 *		  TupleTableSlots for the tuples returned by the access method, and
 *		  ExecInitResultTypeTL() to define the node's return
 *		  type. ExecAssignScanProjectionInfo() will, if necessary, create
 *		  another TupleTableSlot for the tuples resulting from performing
 *		  target list projections.
 *
 *		During ExecutorRun()
 *		----------------
 *		- SeqNext() calls ExecStoreBufferHeapTuple() to place the tuple
 *		  returned by the access method into the scan tuple slot.
 *
 *		- ExecSeqScan() (via ExecScan), if necessary, calls ExecProject(),
 *		  putting the result of the projection in the result tuple slot. If
 *		  not necessary, it directly returns the slot returned by SeqNext().
 *
 *		- ExecutePlan() calls the output function.
 *
 *		The important thing to watch in the executor code is how pointers
 *		to the slots containing tuples are passed instead of the tuples
 *		themselves.  This facilitates the communication of related information
 *		(such as whether or not a tuple should be pfreed, what buffer contains
 *		this tuple, the tuple's tuple descriptor, etc).  It also allows us
 *		to avoid physically constructing projection tuples in many cases.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execTuples.rs
 *
 * Ported from execTuples.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strchr, strlen};
use pg_sys::*;

pg_check_decl!(MakeTupleTableSlot(_, _, _));
pg_check_decl!(ExecAllocTableSlot(_, _, _, _));
pg_check_decl!(ExecResetTupleTable(_, _));
pg_check_decl!(MakeSingleTupleTableSlot(_, _));
pg_check_decl!(ExecDropSingleTupleTableSlot(_));
pg_check_decl!(ExecSetSlotDescriptor(_, _));
pg_check_decl!(ExecStoreHeapTuple(_, _, _));
pg_check_decl!(ExecStoreBufferHeapTuple(_, _, _));
pg_check_decl!(ExecStorePinnedBufferHeapTuple(_, _, _));
pg_check_decl!(ExecStoreMinimalTuple(_, _, _));
pg_check_decl!(ExecForceStoreHeapTuple(_, _, _));
pg_check_decl!(ExecForceStoreMinimalTuple(_, _, _));
pg_check_decl!(ExecStoreVirtualTuple(_));
pg_check_decl!(ExecStoreAllNullTuple(_));
pg_check_decl!(ExecStoreHeapTupleDatum(_, _));
pg_check_decl!(ExecFetchSlotHeapTuple(_, _, _));
pg_check_decl!(ExecFetchSlotMinimalTuple(_, _));
pg_check_decl!(ExecFetchSlotHeapTupleDatum(_));
pg_check_decl!(ExecInitResultTypeTL(_));
pg_check_decl!(ExecInitResultSlot(_, _));
pg_check_decl!(ExecInitResultTupleSlotTL(_, _));
pg_check_decl!(ExecInitScanTupleSlot(_, _, _, _, _));
pg_check_decl!(ExecInitExtraTupleSlot(_, _, _));
pg_check_decl!(ExecInitNullTupleSlot(_, _, _));
pg_check_decl!(slot_getmissingattrs(_, _, _));
pg_check_decl!(slot_getsomeattrs_int(_, _));
pg_check_decl!(ExecTypeFromTL(_));
pg_check_decl!(ExecCleanTypeFromTL(_));
pg_check_decl!(ExecTypeFromExprList(_));
pg_check_decl!(ExecTypeSetColNames(_, _));
pg_check_decl!(BlessTupleDesc(_));
pg_check_decl!(TupleDescGetAttInMetadata(_));
pg_check_decl!(BuildTupleFromCStrings(_, _));
pg_check_decl!(HeapTupleHeaderGetDatum(_));
pg_check_decl!(begin_tup_output_tupdesc(_, _, _));
pg_check_decl!(do_tup_output(_, _, _));
pg_check_decl!(do_text_output_multiline(_, _));
pg_check_decl!(end_tup_output(_));

/*
 * The C declares ExecTypeFromTLInternal, slot_deform_heap_tuple,
 * tts_buffer_heap_store_tuple and tts_heap_store_tuple here, and the four
 * TupleTableSlotOps tables as tentative definitions.  Rust needs no forward
 * declarations; the tables are defined below, where the C initializes them.
 */

/*
 * TupleTableSlotOps implementations.
 */

/*
 * TupleTableSlotOps implementation for VirtualTupleTableSlot.
 */
#[allow(unused_variables)]
unsafe extern "C" fn tts_virtual_init(slot: *mut TupleTableSlot) {}

#[allow(unused_variables)]
unsafe extern "C" fn tts_virtual_release(slot: *mut TupleTableSlot) {}

unsafe extern "C" fn tts_virtual_clear(slot: *mut TupleTableSlot) {
    if unlikely(TTS_SHOULDFREE(slot)) {
        let vslot: *mut VirtualTupleTableSlot = slot as *mut VirtualTupleTableSlot;

        pfree((*vslot).data as *mut c_void);
        (*vslot).data = null_mut();

        (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_SHOULDFREE) as uint16;
    }

    (*slot).tts_nvalid = 0;
    (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_EMPTY) as uint16;
    ItemPointerSetInvalid(&raw mut (*slot).tts_tid);
}

/*
 * VirtualTupleTableSlots always have fully populated tts_values and
 * tts_isnull arrays.  So this function should never be called.
 */
#[allow(unused_variables)]
unsafe extern "C" fn tts_virtual_getsomeattrs(slot: *mut TupleTableSlot, natts: c_int) {
    pg_func!(tts_virtual_getsomeattrs);
    elog!(
        ERROR,
        "getsomeattrs is not required to be called on a virtual tuple table slot"
    );
}

/*
 * VirtualTupleTableSlots never provide system attributes (except those
 * handled generically, such as tableoid).  We generally shouldn't get
 * here, but provide a user-friendly message if we do.
 */
#[allow(unused_variables)]
unsafe extern "C" fn tts_virtual_getsysattr(
    slot: *mut TupleTableSlot,
    attnum: c_int,
    isnull: *mut bool,
) -> Datum {
    pg_func!(tts_virtual_getsysattr);
    Assert!(!TTS_EMPTY(slot));

    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot retrieve a system column in this context")
    );

    /* return 0; silence compiler warnings: never reached */
}

/*
 * VirtualTupleTableSlots never have storage tuples.  We generally
 * shouldn't get here, but provide a user-friendly message if we do.
 */
unsafe extern "C" fn tts_virtual_is_current_xact_tuple(slot: *mut TupleTableSlot) -> bool {
    pg_func!(tts_virtual_is_current_xact_tuple);
    Assert!(!TTS_EMPTY(slot));

    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("don't have transaction information for this type of tuple")
    );

    /* return false; silence compiler warnings: never reached */
}

/*
 * To materialize a virtual slot all the datums that aren't passed by value
 * have to be copied into the slot's memory context.  To do so, compute the
 * required size, and allocate enough memory to store all attributes.  That's
 * good for cache hit ratio, but more importantly requires only memory
 * allocation/deallocation.
 */
unsafe extern "C" fn tts_virtual_materialize(slot: *mut TupleTableSlot) {
    pg_func!(tts_virtual_materialize);
    let vslot: *mut VirtualTupleTableSlot = slot as *mut VirtualTupleTableSlot;
    let desc: TupleDesc = (*slot).tts_tupleDescriptor;
    let mut sz: Size = 0;
    let mut data: *mut c_char;

    /* already materialized */
    if TTS_SHOULDFREE(slot) {
        return;
    }

    /* compute size of memory required */
    let mut natt: c_int = 0;
    while natt < (*desc).natts {
        let att: *mut CompactAttribute = TupleDescCompactAttr(desc, natt);
        let val: Datum;

        if (*att).attbyval || *(*slot).tts_isnull.offset(natt as isize) {
            natt += 1;
            continue;
        }

        val = *(*slot).tts_values.offset(natt as isize);

        if (*att).attlen as c_int == -1 && VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(val)) {
            /*
             * We want to flatten the expanded value so that the materialized
             * slot doesn't depend on it.
             */
            sz = att_nominal_alignby(sz, (*att).attalignby as usize);
            sz = sz.wrapping_add(EOH_get_flat_size(DatumGetEOHP(val)));
        } else {
            sz = att_nominal_alignby(sz, (*att).attalignby as usize);
            sz = att_addlength_datum(sz, (*att).attlen as c_int, val);
        }

        if !AllocSizeIsValid(sz) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("tuple is too big")
            );
        }
        natt += 1;
    }

    /* all data is byval */
    if sz == 0 {
        return;
    }

    /* allocate memory */
    data = MemoryContextAlloc((*slot).tts_mcxt, sz) as *mut c_char;
    (*vslot).data = data;
    (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_SHOULDFREE) as uint16;

    /* and copy all attributes into the pre-allocated space */
    let mut natt: c_int = 0;
    while natt < (*desc).natts {
        let att: *mut CompactAttribute = TupleDescCompactAttr(desc, natt);
        let val: Datum;

        if (*att).attbyval || *(*slot).tts_isnull.offset(natt as isize) {
            natt += 1;
            continue;
        }

        val = *(*slot).tts_values.offset(natt as isize);

        if (*att).attlen as c_int == -1 && VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(val)) {
            let data_length: Size;

            /*
             * We want to flatten the expanded value so that the materialized
             * slot doesn't depend on it.
             */
            let eoh: *mut ExpandedObjectHeader = DatumGetEOHP(val);

            data = data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));
            data_length = EOH_get_flat_size(eoh);
            EOH_flatten_into(eoh, data as *mut c_void, data_length);

            *(*slot).tts_values.offset(natt as isize) = PointerGetDatum(data);
            data = data.wrapping_add(data_length);
        } else {
            let mut data_length: Size = 0;

            data = data.with_addr(att_nominal_alignby(data.addr(), (*att).attalignby as usize));
            data_length = att_addlength_datum(data_length, (*att).attlen as c_int, val);

            memcpy(
                data as *mut c_void,
                DatumGetPointer(val) as *const c_void,
                data_length,
            );

            *(*slot).tts_values.offset(natt as isize) = PointerGetDatum(data);
            data = data.wrapping_add(data_length);
        }
        natt += 1;
    }
}

unsafe extern "C" fn tts_virtual_copyslot(
    dstslot: *mut TupleTableSlot,
    srcslot: *mut TupleTableSlot,
) {
    let srcdesc: TupleDesc = (*srcslot).tts_tupleDescriptor;

    tts_virtual_clear(dstslot);

    slot_getallattrs(srcslot);

    let mut natt: c_int = 0;
    while natt < (*srcdesc).natts {
        *(*dstslot).tts_values.offset(natt as isize) = *(*srcslot).tts_values.offset(natt as isize);
        *(*dstslot).tts_isnull.offset(natt as isize) = *(*srcslot).tts_isnull.offset(natt as isize);
        natt += 1;
    }

    (*dstslot).tts_nvalid = (*srcdesc).natts as AttrNumber;
    (*dstslot).tts_flags = ((*dstslot).tts_flags as c_int & !TTS_FLAG_EMPTY) as uint16;

    /* make sure storage doesn't depend on external memory */
    tts_virtual_materialize(dstslot);
}

unsafe extern "C" fn tts_virtual_copy_heap_tuple(slot: *mut TupleTableSlot) -> HeapTuple {
    Assert!(!TTS_EMPTY(slot));

    heap_form_tuple(
        (*slot).tts_tupleDescriptor,
        (*slot).tts_values,
        (*slot).tts_isnull,
    )
}

unsafe extern "C" fn tts_virtual_copy_minimal_tuple(
    slot: *mut TupleTableSlot,
    extra: Size,
) -> MinimalTuple {
    Assert!(!TTS_EMPTY(slot));

    heap_form_minimal_tuple(
        (*slot).tts_tupleDescriptor,
        (*slot).tts_values,
        (*slot).tts_isnull,
        extra,
    )
}

/*
 * TupleTableSlotOps implementation for HeapTupleTableSlot.
 */

#[allow(unused_variables)]
unsafe extern "C" fn tts_heap_init(slot: *mut TupleTableSlot) {}

#[allow(unused_variables)]
unsafe extern "C" fn tts_heap_release(slot: *mut TupleTableSlot) {}

unsafe extern "C" fn tts_heap_clear(slot: *mut TupleTableSlot) {
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;

    /* Free the memory for the heap tuple if it's allowed. */
    if TTS_SHOULDFREE(slot) {
        heap_freetuple((*hslot).tuple);
        (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_SHOULDFREE) as uint16;
    }

    (*slot).tts_nvalid = 0;
    (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_EMPTY) as uint16;
    ItemPointerSetInvalid(&raw mut (*slot).tts_tid);
    (*hslot).off = 0;
    (*hslot).tuple = null_mut();
}

unsafe extern "C" fn tts_heap_getsomeattrs(slot: *mut TupleTableSlot, natts: c_int) {
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));

    slot_deform_heap_tuple(
        slot,
        (*hslot).tuple,
        &raw mut (*hslot).off,
        natts,
        false,
        false,
    );
}

unsafe extern "C" fn tts_heap_getsysattr(
    slot: *mut TupleTableSlot,
    attnum: c_int,
    isnull: *mut bool,
) -> Datum {
    pg_func!(tts_heap_getsysattr);
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));

    /*
     * In some code paths it's possible to get here with a non-materialized
     * slot, in which case we can't retrieve system columns.
     */
    if (*hslot).tuple.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot retrieve a system column in this context")
        );
    }

    heap_getsysattr((*hslot).tuple, attnum, (*slot).tts_tupleDescriptor, isnull)
}

unsafe extern "C" fn tts_heap_is_current_xact_tuple(slot: *mut TupleTableSlot) -> bool {
    pg_func!(tts_heap_is_current_xact_tuple);
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;
    let xmin: TransactionId;

    Assert!(!TTS_EMPTY(slot));

    /*
     * In some code paths it's possible to get here with a non-materialized
     * slot, in which case we can't check if tuple is created by the current
     * transaction.
     */
    if (*hslot).tuple.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("don't have a storage tuple in this context")
        );
    }

    xmin = HeapTupleHeaderGetRawXmin((*(*hslot).tuple).t_data);

    TransactionIdIsCurrentTransactionId(xmin)
}

unsafe extern "C" fn tts_heap_materialize(slot: *mut TupleTableSlot) {
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;
    let oldContext: MemoryContext;

    Assert!(!TTS_EMPTY(slot));

    /* If slot has its tuple already materialized, nothing to do. */
    if TTS_SHOULDFREE(slot) {
        return;
    }

    oldContext = MemoryContextSwitchTo((*slot).tts_mcxt);

    /*
     * Have to deform from scratch, otherwise tts_values[] entries could point
     * into the non-materialized tuple (which might be gone when accessed).
     */
    (*slot).tts_nvalid = 0;
    (*hslot).off = 0;

    if (*hslot).tuple.is_null() {
        (*hslot).tuple = heap_form_tuple(
            (*slot).tts_tupleDescriptor,
            (*slot).tts_values,
            (*slot).tts_isnull,
        );
    } else {
        /*
         * The tuple contained in this slot is not allocated in the memory
         * context of the given slot (else it would have TTS_FLAG_SHOULDFREE
         * set).  Copy the tuple into the given slot's memory context.
         */
        (*hslot).tuple = heap_copytuple((*hslot).tuple);
    }

    (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_SHOULDFREE) as uint16;

    MemoryContextSwitchTo(oldContext);
}

unsafe extern "C" fn tts_heap_copyslot(dstslot: *mut TupleTableSlot, srcslot: *mut TupleTableSlot) {
    let tuple: HeapTuple;
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*dstslot).tts_mcxt);
    tuple = ExecCopySlotHeapTuple(srcslot);
    MemoryContextSwitchTo(oldcontext);

    ExecStoreHeapTuple(tuple, dstslot, true);
}

unsafe extern "C" fn tts_heap_get_heap_tuple(slot: *mut TupleTableSlot) -> HeapTuple {
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));
    if (*hslot).tuple.is_null() {
        tts_heap_materialize(slot);
    }

    (*hslot).tuple
}

unsafe extern "C" fn tts_heap_copy_heap_tuple(slot: *mut TupleTableSlot) -> HeapTuple {
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));
    if (*hslot).tuple.is_null() {
        tts_heap_materialize(slot);
    }

    heap_copytuple((*hslot).tuple)
}

unsafe extern "C" fn tts_heap_copy_minimal_tuple(
    slot: *mut TupleTableSlot,
    extra: Size,
) -> MinimalTuple {
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;

    if (*hslot).tuple.is_null() {
        tts_heap_materialize(slot);
    }

    minimal_tuple_from_heap_tuple((*hslot).tuple, extra)
}

unsafe fn tts_heap_store_tuple(slot: *mut TupleTableSlot, tuple: HeapTuple, shouldFree: bool) {
    let hslot: *mut HeapTupleTableSlot = slot as *mut HeapTupleTableSlot;

    /*
     * The tuple later will likely get deformed and/or copied. Validate a
     * versioned datum once when it enters the slot, rather than having to
     * check on every copy and each incremental deformation.
     */
    if HeapTupleHeaderIsVersionedDatum((*tuple).t_data) {
        heap_datum_check((*tuple).t_data, (*slot).tts_tupleDescriptor);
    }

    tts_heap_clear(slot);

    (*slot).tts_nvalid = 0;
    (*hslot).tuple = tuple;
    (*hslot).off = 0;
    (*slot).tts_flags =
        ((*slot).tts_flags as c_int & !(TTS_FLAG_EMPTY | TTS_FLAG_SHOULDFREE)) as uint16;
    (*slot).tts_tid = (*tuple).t_self;

    if shouldFree {
        (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_SHOULDFREE) as uint16;
    }
}

/*
 * TupleTableSlotOps implementation for MinimalTupleTableSlot.
 */

unsafe extern "C" fn tts_minimal_init(slot: *mut TupleTableSlot) {
    let mslot: *mut MinimalTupleTableSlot = slot as *mut MinimalTupleTableSlot;

    /*
     * Initialize the heap tuple pointer to access attributes of the minimal
     * tuple contained in the slot as if it's a heap tuple.
     */
    (*mslot).tuple = &raw mut (*mslot).minhdr;
}

#[allow(unused_variables)]
unsafe extern "C" fn tts_minimal_release(slot: *mut TupleTableSlot) {}

unsafe extern "C" fn tts_minimal_clear(slot: *mut TupleTableSlot) {
    let mslot: *mut MinimalTupleTableSlot = slot as *mut MinimalTupleTableSlot;

    if TTS_SHOULDFREE(slot) {
        heap_free_minimal_tuple((*mslot).mintuple);
        (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_SHOULDFREE) as uint16;
    }

    (*slot).tts_nvalid = 0;
    (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_EMPTY) as uint16;
    ItemPointerSetInvalid(&raw mut (*slot).tts_tid);
    (*mslot).off = 0;
    (*mslot).mintuple = null_mut();
}

unsafe extern "C" fn tts_minimal_getsomeattrs(slot: *mut TupleTableSlot, natts: c_int) {
    let mslot: *mut MinimalTupleTableSlot = slot as *mut MinimalTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));

    slot_deform_heap_tuple(
        slot,
        (*mslot).tuple,
        &raw mut (*mslot).off,
        natts,
        true,
        true,
    );
}

/*
 * MinimalTupleTableSlots never provide system attributes. We generally
 * shouldn't get here, but provide a user-friendly message if we do.
 */
#[allow(unused_variables)]
unsafe extern "C" fn tts_minimal_getsysattr(
    slot: *mut TupleTableSlot,
    attnum: c_int,
    isnull: *mut bool,
) -> Datum {
    pg_func!(tts_minimal_getsysattr);
    Assert!(!TTS_EMPTY(slot));

    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot retrieve a system column in this context")
    );

    /* return 0; silence compiler warnings: never reached */
}

/*
 * Within MinimalTuple abstraction transaction information is unavailable.
 * We generally shouldn't get here, but provide a user-friendly message if
 * we do.
 */
unsafe extern "C" fn tts_minimal_is_current_xact_tuple(slot: *mut TupleTableSlot) -> bool {
    pg_func!(tts_minimal_is_current_xact_tuple);
    Assert!(!TTS_EMPTY(slot));

    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("don't have transaction information for this type of tuple")
    );

    /* return false; silence compiler warnings: never reached */
}

unsafe extern "C" fn tts_minimal_materialize(slot: *mut TupleTableSlot) {
    let mslot: *mut MinimalTupleTableSlot = slot as *mut MinimalTupleTableSlot;
    let oldContext: MemoryContext;

    Assert!(!TTS_EMPTY(slot));

    /* If slot has its tuple already materialized, nothing to do. */
    if TTS_SHOULDFREE(slot) {
        return;
    }

    oldContext = MemoryContextSwitchTo((*slot).tts_mcxt);

    /*
     * Have to deform from scratch, otherwise tts_values[] entries could point
     * into the non-materialized tuple (which might be gone when accessed).
     */
    (*slot).tts_nvalid = 0;
    (*mslot).off = 0;

    if (*mslot).mintuple.is_null() {
        (*mslot).mintuple = heap_form_minimal_tuple(
            (*slot).tts_tupleDescriptor,
            (*slot).tts_values,
            (*slot).tts_isnull,
            0,
        );
    } else {
        /*
         * The minimal tuple contained in this slot is not allocated in the
         * memory context of the given slot (else it would have
         * TTS_FLAG_SHOULDFREE set).  Copy the minimal tuple into the given
         * slot's memory context.
         */
        (*mslot).mintuple = heap_copy_minimal_tuple((*mslot).mintuple, 0);
    }

    (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_SHOULDFREE) as uint16;

    Assert!((*mslot).tuple == &raw mut (*mslot).minhdr);

    /* uint32 + size_t, computed in size_t and truncated to the uint32 */
    (*mslot).minhdr.t_len =
        ((*(*mslot).mintuple).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint32;
    (*mslot).minhdr.t_data =
        ((*mslot).mintuple as *mut c_char).wrapping_sub(MINIMAL_TUPLE_OFFSET) as HeapTupleHeader;

    MemoryContextSwitchTo(oldContext);
}

unsafe extern "C" fn tts_minimal_copyslot(
    dstslot: *mut TupleTableSlot,
    srcslot: *mut TupleTableSlot,
) {
    let oldcontext: MemoryContext;
    let mintuple: MinimalTuple;

    oldcontext = MemoryContextSwitchTo((*dstslot).tts_mcxt);
    mintuple = ExecCopySlotMinimalTuple(srcslot);
    MemoryContextSwitchTo(oldcontext);

    ExecStoreMinimalTuple(mintuple, dstslot, true);
}

unsafe extern "C" fn tts_minimal_get_minimal_tuple(slot: *mut TupleTableSlot) -> MinimalTuple {
    let mslot: *mut MinimalTupleTableSlot = slot as *mut MinimalTupleTableSlot;

    if (*mslot).mintuple.is_null() {
        tts_minimal_materialize(slot);
    }

    (*mslot).mintuple
}

unsafe extern "C" fn tts_minimal_copy_heap_tuple(slot: *mut TupleTableSlot) -> HeapTuple {
    let mslot: *mut MinimalTupleTableSlot = slot as *mut MinimalTupleTableSlot;

    if (*mslot).mintuple.is_null() {
        tts_minimal_materialize(slot);
    }

    heap_tuple_from_minimal_tuple((*mslot).mintuple)
}

unsafe extern "C" fn tts_minimal_copy_minimal_tuple(
    slot: *mut TupleTableSlot,
    extra: Size,
) -> MinimalTuple {
    let mslot: *mut MinimalTupleTableSlot = slot as *mut MinimalTupleTableSlot;

    if (*mslot).mintuple.is_null() {
        tts_minimal_materialize(slot);
    }

    heap_copy_minimal_tuple((*mslot).mintuple, extra)
}

unsafe fn tts_minimal_store_tuple(slot: *mut TupleTableSlot, mtup: MinimalTuple, shouldFree: bool) {
    let mslot: *mut MinimalTupleTableSlot = slot as *mut MinimalTupleTableSlot;

    tts_minimal_clear(slot);

    Assert!(!TTS_SHOULDFREE(slot));
    Assert!(TTS_EMPTY(slot));

    (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_EMPTY) as uint16;
    (*slot).tts_nvalid = 0;
    (*mslot).off = 0;

    (*mslot).mintuple = mtup;
    Assert!((*mslot).tuple == &raw mut (*mslot).minhdr);
    /* uint32 + size_t, computed in size_t and truncated to the uint32 */
    (*mslot).minhdr.t_len = ((*mtup).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint32;
    (*mslot).minhdr.t_data =
        (mtup as *mut c_char).wrapping_sub(MINIMAL_TUPLE_OFFSET) as HeapTupleHeader;
    /* no need to set t_self or t_tableOid since we won't allow access */

    if shouldFree {
        (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_SHOULDFREE) as uint16;
    }
}

/*
 * TupleTableSlotOps implementation for BufferHeapTupleTableSlot.
 */

#[allow(unused_variables)]
unsafe extern "C" fn tts_buffer_heap_init(slot: *mut TupleTableSlot) {}

#[allow(unused_variables)]
unsafe extern "C" fn tts_buffer_heap_release(slot: *mut TupleTableSlot) {}

unsafe extern "C" fn tts_buffer_heap_clear(slot: *mut TupleTableSlot) {
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

    /*
     * Free the memory for heap tuple if allowed. A tuple coming from buffer
     * can never be freed. But we may have materialized a tuple from buffer.
     * Such a tuple can be freed.
     */
    if TTS_SHOULDFREE(slot) {
        /* We should have unpinned the buffer while materializing the tuple. */
        Assert!(!BufferIsValid((*bslot).buffer));

        heap_freetuple((*bslot).base.tuple);
        (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_SHOULDFREE) as uint16;
    }

    if BufferIsValid((*bslot).buffer) {
        ReleaseBuffer((*bslot).buffer);
    }

    (*slot).tts_nvalid = 0;
    (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_EMPTY) as uint16;
    ItemPointerSetInvalid(&raw mut (*slot).tts_tid);
    (*bslot).base.tuple = null_mut();
    (*bslot).base.off = 0;
    (*bslot).buffer = InvalidBuffer;
}

unsafe extern "C" fn tts_buffer_heap_getsomeattrs(slot: *mut TupleTableSlot, natts: c_int) {
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));

    slot_deform_heap_tuple(
        slot,
        (*bslot).base.tuple,
        &raw mut (*bslot).base.off,
        natts,
        false,
        false,
    );
}

unsafe extern "C" fn tts_buffer_heap_getsysattr(
    slot: *mut TupleTableSlot,
    attnum: c_int,
    isnull: *mut bool,
) -> Datum {
    pg_func!(tts_buffer_heap_getsysattr);
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));

    /*
     * In some code paths it's possible to get here with a non-materialized
     * slot, in which case we can't retrieve system columns.
     */
    if (*bslot).base.tuple.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot retrieve a system column in this context")
        );
    }

    heap_getsysattr(
        (*bslot).base.tuple,
        attnum,
        (*slot).tts_tupleDescriptor,
        isnull,
    )
}

unsafe extern "C" fn tts_buffer_is_current_xact_tuple(slot: *mut TupleTableSlot) -> bool {
    pg_func!(tts_buffer_is_current_xact_tuple);
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;
    let xmin: TransactionId;

    Assert!(!TTS_EMPTY(slot));

    /*
     * In some code paths it's possible to get here with a non-materialized
     * slot, in which case we can't check if tuple is created by the current
     * transaction.
     */
    if (*bslot).base.tuple.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("don't have a storage tuple in this context")
        );
    }

    xmin = HeapTupleHeaderGetRawXmin((*(*bslot).base.tuple).t_data);

    TransactionIdIsCurrentTransactionId(xmin)
}

unsafe extern "C" fn tts_buffer_heap_materialize(slot: *mut TupleTableSlot) {
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;
    let oldContext: MemoryContext;

    Assert!(!TTS_EMPTY(slot));

    /* If slot has its tuple already materialized, nothing to do. */
    if TTS_SHOULDFREE(slot) {
        return;
    }

    oldContext = MemoryContextSwitchTo((*slot).tts_mcxt);

    /*
     * Have to deform from scratch, otherwise tts_values[] entries could point
     * into the non-materialized tuple (which might be gone when accessed).
     */
    (*bslot).base.off = 0;
    (*slot).tts_nvalid = 0;

    if (*bslot).base.tuple.is_null() {
        /*
         * Normally BufferHeapTupleTableSlot should have a tuple + buffer
         * associated with it, unless it's materialized (which would've
         * returned above). But when it's useful to allow storing virtual
         * tuples in a buffer slot, which then also needs to be
         * materializable.
         */
        (*bslot).base.tuple = heap_form_tuple(
            (*slot).tts_tupleDescriptor,
            (*slot).tts_values,
            (*slot).tts_isnull,
        );
    } else {
        (*bslot).base.tuple = heap_copytuple((*bslot).base.tuple);

        /*
         * A heap tuple stored in a BufferHeapTupleTableSlot should have a
         * buffer associated with it, unless it's materialized or virtual.
         */
        if likely(BufferIsValid((*bslot).buffer)) {
            ReleaseBuffer((*bslot).buffer);
        }
        (*bslot).buffer = InvalidBuffer;
    }

    /*
     * We don't set TTS_FLAG_SHOULDFREE until after releasing the buffer, if
     * any.  This avoids having a transient state that would fall foul of our
     * assertions that a slot with TTS_FLAG_SHOULDFREE doesn't own a buffer.
     * In the unlikely event that ReleaseBuffer() above errors out, we'd
     * effectively leak the copied tuple, but that seems fairly harmless.
     */
    (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_SHOULDFREE) as uint16;

    MemoryContextSwitchTo(oldContext);
}

unsafe extern "C" fn tts_buffer_heap_copyslot(
    dstslot: *mut TupleTableSlot,
    srcslot: *mut TupleTableSlot,
) {
    let bsrcslot: *mut BufferHeapTupleTableSlot = srcslot as *mut BufferHeapTupleTableSlot;
    let bdstslot: *mut BufferHeapTupleTableSlot = dstslot as *mut BufferHeapTupleTableSlot;

    /* ---
     * If the source slot is of a different kind, or is a buffer slot that has
     * been materialized / is virtual, make a new copy of the tuple. Otherwise
     * make a new reference to the in-buffer tuple.
     *
     * There's no need to call heap_datum_check() here:
     *
     * - If the source is a buffer slot with a tuple in a buffer, the table
     *   locking protects (and the tuple is not marked as versioned)
     *
     * - If the source is a buffer slot with an allocated tuple or a heap slot,
     *   the tuple was checked when stored into the slot
     *
     * - If the source is a virtual slot, the heap tuple acquired below was
     *   just formed and thus will match the source slot's descriptor
     *
     * - Minimal slots do not carry composite tuples
     *
     * In all cases the planner / executor startup needs to have made sure the
     * slot's descriptors are compatible. It might make sense to verify that,
     * but that'd need to be done regardless of the tuple being a composite
     * tuple or a row tuple.
     * ---
     */
    if (*dstslot).tts_ops != (*srcslot).tts_ops
        || TTS_SHOULDFREE(srcslot)
        || (*bsrcslot).base.tuple.is_null()
    {
        let oldContext: MemoryContext;

        ExecClearTuple(dstslot);
        (*dstslot).tts_flags = ((*dstslot).tts_flags as c_int & !TTS_FLAG_EMPTY) as uint16;
        oldContext = MemoryContextSwitchTo((*dstslot).tts_mcxt);
        (*bdstslot).base.tuple = ExecCopySlotHeapTuple(srcslot);
        (*dstslot).tts_flags = ((*dstslot).tts_flags as c_int | TTS_FLAG_SHOULDFREE) as uint16;
        MemoryContextSwitchTo(oldContext);
    } else {
        Assert!(BufferIsValid((*bsrcslot).buffer));

        tts_buffer_heap_store_tuple(dstslot, (*bsrcslot).base.tuple, (*bsrcslot).buffer, false);

        /*
         * The HeapTupleData portion of the source tuple might be shorter
         * lived than the destination slot. Therefore copy the HeapTuple into
         * our slot's tupdata, which is guaranteed to live long enough (but
         * will still point into the buffer).
         */
        memcpy(
            (&raw mut (*bdstslot).base.tupdata) as *mut c_void,
            (*bdstslot).base.tuple as *const c_void,
            size_of::<HeapTupleData>(),
        );
        (*bdstslot).base.tuple = &raw mut (*bdstslot).base.tupdata;
    }
}

unsafe extern "C" fn tts_buffer_heap_get_heap_tuple(slot: *mut TupleTableSlot) -> HeapTuple {
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));

    if (*bslot).base.tuple.is_null() {
        tts_buffer_heap_materialize(slot);
    }

    (*bslot).base.tuple
}

unsafe extern "C" fn tts_buffer_heap_copy_heap_tuple(slot: *mut TupleTableSlot) -> HeapTuple {
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));

    if (*bslot).base.tuple.is_null() {
        tts_buffer_heap_materialize(slot);
    }

    heap_copytuple((*bslot).base.tuple)
}

unsafe extern "C" fn tts_buffer_heap_copy_minimal_tuple(
    slot: *mut TupleTableSlot,
    extra: Size,
) -> MinimalTuple {
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

    Assert!(!TTS_EMPTY(slot));

    if (*bslot).base.tuple.is_null() {
        tts_buffer_heap_materialize(slot);
    }

    minimal_tuple_from_heap_tuple((*bslot).base.tuple, extra)
}

#[inline]
unsafe fn tts_buffer_heap_store_tuple(
    slot: *mut TupleTableSlot,
    tuple: HeapTuple,
    buffer: Buffer,
    transfer_pin: bool,
) {
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

    /*
     * NB: We don't check the tuple version here, as this is an on-disk tuple
     * that is protected otherwise (and will not be marked as versioned).
     */

    if TTS_SHOULDFREE(slot) {
        /* materialized slot shouldn't have a buffer to release */
        Assert!(!BufferIsValid((*bslot).buffer));

        heap_freetuple((*bslot).base.tuple);
        (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_SHOULDFREE) as uint16;
    }

    (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_EMPTY) as uint16;
    (*slot).tts_nvalid = 0;
    (*bslot).base.tuple = tuple;
    (*bslot).base.off = 0;
    (*slot).tts_tid = (*tuple).t_self;

    /*
     * If tuple is on a disk page, keep the page pinned as long as we hold a
     * pointer into it.  We assume the caller already has such a pin.  If
     * transfer_pin is true, we'll transfer that pin to this slot, if not
     * we'll pin it again ourselves.
     *
     * This is coded to optimize the case where the slot previously held a
     * tuple on the same disk page: in that case releasing and re-acquiring
     * the pin is a waste of cycles.  This is a common situation during
     * seqscans, so it's worth troubling over.
     */
    if (*bslot).buffer != buffer {
        if BufferIsValid((*bslot).buffer) {
            ReleaseBuffer((*bslot).buffer);
        }

        (*bslot).buffer = buffer;

        if !transfer_pin && BufferIsValid(buffer) {
            IncrBufferRefCount(buffer);
        }
    } else if transfer_pin && BufferIsValid(buffer) {
        /*
         * In transfer_pin mode the caller won't know about the same-page
         * optimization, so we gotta release its pin.
         */
        ReleaseBuffer(buffer);
    }
}

/*
 * slot_deform_heap_tuple
 *		Given a TupleTableSlot, extract data from the slot's physical tuple
 *		into its Datum/isnull arrays.  Data is extracted up through the
 *		reqnatts'th column.  If there are insufficient attributes in the given
 *		tuple, then slot_getmissingattrs() is called to populate the
 *		remainder.  If reqnatts is above the number of attributes in the
 *		slot's TupleDesc, an error is raised.
 *
 *		This is essentially an incremental version of heap_deform_tuple:
 *		on each call we extract attributes up to the one needed, without
 *		re-computing information about previously extracted attributes.
 *		slot->tts_nvalid is the number of attributes already extracted.
 *
 * This is marked as always inline, so the different offp for different types
 * of slots gets optimized away.
 *
 * support_cstring should be passed as a const to allow the compiler only
 * emit code during inlining for cstring deforming when it's required.
 * cstrings can exist in MinimalTuples, but not in HeapTuples.
 *
 * The C's types are kept: attnum is a size_t, compared with the int bounds
 * converted to size_t (all of them are >= 0 here) as the usual arithmetic
 * conversions do; off is a uint32, to which attcacheoff (int16) and attlen
 * (int) are converted.  The C's `goto done` is a `break 'done` out of the
 * labelled block that ends where the label stands.
 */
#[inline(always)]
unsafe fn slot_deform_heap_tuple(
    slot: *mut TupleTableSlot,
    tuple: HeapTuple,
    offp: *mut uint32,
    reqnatts: c_int,
    support_cstring: bool,
    cstring_out_of_line: bool,
) {
    let cattrs: *mut CompactAttribute;
    let mut cattr: *mut CompactAttribute;
    let tupleDesc: TupleDesc = (*slot).tts_tupleDescriptor;
    let tup: HeapTupleHeader = (*tuple).t_data;
    let mut attnum: usize;
    let mut firstNonCacheOffsetAttr: c_int;
    let firstNonGuaranteedAttr: c_int;
    let firstNullAttr: c_int;
    let mut natts: c_int;
    let values: *mut Datum;
    let isnull: *mut bool;
    let tp: *mut c_char; /* ptr to tuple data */
    let mut off: uint32; /* offset in tuple data */

    /* Did someone forget to call TupleDescFinalize()? */
    Assert!((*tupleDesc).firstNonCachedOffsetAttr >= 0);

    isnull = (*slot).tts_isnull;

    /*
     * PERF: the tuple has no NULLs and every requested attribute is present
     * in it (or guaranteed to be).  19.0 gets there through the code below,
     * with firstNullAttr equal to natts equal to reqnatts: its
     * guaranteed-attribute loop and then its cached-offset loop read each
     * attribute that has a cached offset at tp + attcacheoff with
     * fetch_att_noerr (for a guaranteed attribute attbyval is known to be
     * true, and every guaranteed attribute has a cached offset), set isnull
     * to false, and leave 'off' just past the last one, attcacheoff +
     * attlen; or, when the slot already holds every attribute with a cached
     * offset, 'off' starts from *offp.  Its loop without NULL checks then
     * aligns, fetches and steps over each remaining attribute, and the loop
     * with them and the missing-attribute call have nothing left to do.
     * This is the same work in the same order without the set-up the
     * general case needs (the NULL bitmap, the minimums over the five
     * bounds).  If nothing is requested beyond tts_nvalid, 19.0 leaves
     * *offp as it is and sets tts_nvalid to reqnatts, as this does.
     */
    if !HeapTupleHasNulls(tuple)
        && (reqnatts <= (*slot).tts_first_nonguaranteed || reqnatts <= HeapTupleHeaderGetNatts(tup))
    {
        let cattrs: *const CompactAttribute =
            (&raw const (*tupleDesc).compact_attrs).cast::<CompactAttribute>();
        let values: *mut Datum = (*slot).tts_values;
        let tp: *const c_char =
            (tup as *const c_char).add(MAXALIGN(offset_of!(HeapTupleHeaderData, t_bits)));
        let ncached: usize = Min(reqnatts, (*tupleDesc).firstNonCachedOffsetAttr) as usize;
        let mut attnum: usize = (*slot).tts_nvalid as usize;
        let mut off: uint32;

        Assert!(tp == (tup as *const c_char).add((*tup).t_hoff as usize));

        if attnum < ncached {
            let mut attlen: c_int;

            /*
             * PERF: for heap tuples, the guaranteed attributes first, which
             * 19.0's loop for them reads with attbyval known to be true
             * (each of them has a cached offset): no test of attbyval for
             * those.  The loops leave 'off' at the last attribute read, as
             * 19.0's do.
             */
            let nguar: usize = if support_cstring {
                attnum
            } else {
                Min(ncached as c_int, (*slot).tts_first_nonguaranteed) as usize
            };

            off = 0;
            attlen = 0;
            while attnum < nguar {
                let cattr: *const CompactAttribute = cattrs.add(attnum);

                Assert!((*cattr).attbyval);
                attlen = (*cattr).attlen as c_int;
                off = (*cattr).attcacheoff as uint32;
                *isnull.add(attnum) = false;
                *values.add(attnum) = deform_fetch_byval(tp.add(off as usize), attlen);
                attnum += 1;
            }
            while attnum < ncached {
                let cattr: *const CompactAttribute = cattrs.add(attnum);

                attlen = (*cattr).attlen as c_int;
                *isnull.add(attnum) = false;
                off = (*cattr).attcacheoff as uint32;
                *values.add(attnum) = if (*cattr).attbyval {
                    deform_fetch_byval(tp.add(off as usize), attlen)
                } else {
                    PointerGetDatum(tp.add(off as usize))
                };
                attnum += 1;
            }
            off = off.wrapping_add(attlen as uint32);
        } else {
            off = *offp;

            /* We expect *offp to be set to 0 when attnum == 0 */
            Assert!(off == 0 || attnum > 0);
        }

        if !support_cstring {
            off = deform_rest_nonull(cattrs, tp, values, isnull, attnum, reqnatts as usize, off);
            attnum = reqnatts as usize;
        }

        while attnum < reqnatts as usize {
            let cattr: *const CompactAttribute = cattrs.add(attnum);
            let attlen: c_int = (*cattr).attlen as c_int;

            *isnull.add(attnum) = false;

            /* PERF: see slot_deform_minimal_cstring */
            if support_cstring && cstring_out_of_line && attlen == -2 {
                (*slot).tts_nvalid = attnum as AttrNumber;
                *offp = off;
                slot_deform_minimal_cstring(slot, tuple, offp, reqnatts);
                return;
            }
            if !support_cstring || cstring_out_of_line {
                pg_assume!(attlen > 0 || attlen == -1);
            }

            *values.add(attnum) = deform_fetch_then_add(
                tp,
                &raw mut off,
                (*cattr).attbyval,
                attlen,
                (*cattr).attalignby,
            );
            attnum += 1;
        }

        (*slot).tts_nvalid = reqnatts as AttrNumber;
        *offp = off;
        return;
    }

    /*
     * Some callers may form and deform tuples prior to NOT NULL constraints
     * being checked.  Here we'd like to optimize the case where we only need
     * to fetch attributes before or up to the point where the attribute is
     * guaranteed to exist in the tuple.  We rely on the slot flag being set
     * correctly to only enable this optimization when it's valid to do so.
     * This optimization allows us to save fetching the number of attributes
     * from the tuple and saves the additional cost of handling non-byval
     * attrs.
     */
    firstNonGuaranteedAttr = Min(reqnatts, (*slot).tts_first_nonguaranteed);

    firstNonCacheOffsetAttr = (*tupleDesc).firstNonCachedOffsetAttr;

    if HeapTupleHasNulls(tuple) {
        natts = HeapTupleHeaderGetNatts(tup);
        /* size_t + int, computed in size_t */
        tp = (tup as *mut c_char).add(MAXALIGN(
            offset_of!(HeapTupleHeaderData, t_bits).wrapping_add(BITMAPLEN(natts) as usize),
        ));

        natts = Min(natts, reqnatts);
        if natts > firstNonGuaranteedAttr {
            let bp: *mut uint8 = (&raw mut (*tup).t_bits).cast::<uint8>();

            /* Find the first NULL attr */
            firstNullAttr = first_null_attr(bp, natts);

            /*
             * And populate the isnull array for all attributes being fetched
             * from the tuple.
             */
            populate_isnull_array(bp, natts, isnull);
        } else {
            /* Otherwise all required columns are guaranteed to exist */
            firstNullAttr = natts;

            /*
             * Check TupleDescFinalize() didn't get confused when setting
             * firstNonGuaranteedAttr.  There should never be a NULL in a
             * guaranteed column.
             */
            Assert!(
                first_null_attr((&raw mut (*tup).t_bits).cast::<uint8>(), natts) >= firstNullAttr
            );
        }
    } else {
        tp = (tup as *mut c_char).add(MAXALIGN(offset_of!(HeapTupleHeaderData, t_bits)));

        /*
         * We only need to look at the tuple's natts if we need more than the
         * guaranteed number of columns
         */
        if reqnatts > firstNonGuaranteedAttr {
            natts = Min(HeapTupleHeaderGetNatts(tup), reqnatts);
        } else {
            /* No need to access the number of attributes in the tuple */
            natts = reqnatts;
        }

        /* All attrs can be fetched without checking for NULLs */
        firstNullAttr = natts;
    }

    /* AttrNumber (int16) converted to size_t */
    attnum = (*slot).tts_nvalid as usize;
    values = (*slot).tts_values;
    (*slot).tts_nvalid = reqnatts as AttrNumber;

    /*
     * We store the tupleDesc's CompactAttribute array in 'cattrs' as gcc
     * seems to be unwilling to optimize accessing the CompactAttribute
     * element efficiently when accessing it via TupleDescCompactAttr().
     */
    cattrs = (&raw mut (*tupleDesc).compact_attrs).cast::<CompactAttribute>();

    /* Ensure we calculated tp correctly */
    Assert!(tp == (tup as *mut c_char).add((*tup).t_hoff as usize));

    'done: {
        if attnum < firstNonGuaranteedAttr as usize {
            let mut attlen: c_int;

            loop {
                *isnull.add(attnum) = false;
                cattr = cattrs.add(attnum);
                attlen = (*cattr).attlen as c_int;

                /* We don't expect any non-byval types */
                pg_assume!(attlen > 0);
                Assert!((*cattr).attbyval == true);

                off = (*cattr).attcacheoff as uint32;
                *values.add(attnum) = fetch_att_noerr(tp.add(off as usize), true, attlen);
                attnum += 1;
                if !(attnum < firstNonGuaranteedAttr as usize) {
                    break;
                }
            }

            off = off.wrapping_add(attlen as uint32);

            if attnum == reqnatts as usize {
                break 'done;
            }
        } else {
            /*
             * We may be incrementally deforming the tuple, so set 'off' to the
             * previously cached value.  This may be 0, if the slot has just
             * received a new tuple.
             */
            off = *offp;

            /* We expect *offp to be set to 0 when attnum == 0 */
            Assert!(off == 0 || attnum > 0);
        }

        /* We can use attcacheoff up until the first NULL */
        firstNonCacheOffsetAttr = Min(firstNonCacheOffsetAttr, firstNullAttr);

        /*
         * Handle the portion of the tuple that we have cached the offset for up
         * to the first NULL attribute.  The offset is effectively fixed for
         * these, so we can use the CompactAttribute's attcacheoff.
         */
        if attnum < firstNonCacheOffsetAttr as usize {
            let mut attlen: c_int;

            loop {
                *isnull.add(attnum) = false;
                cattr = cattrs.add(attnum);
                attlen = (*cattr).attlen as c_int;
                off = (*cattr).attcacheoff as uint32;
                *values.add(attnum) =
                    fetch_att_noerr(tp.add(off as usize), (*cattr).attbyval, attlen);
                attnum += 1;
                if !(attnum < firstNonCacheOffsetAttr as usize) {
                    break;
                }
            }

            /*
             * Point the offset after the end of the last attribute with a cached
             * offset.  We expect the final cached offset attribute to have a
             * fixed width, so just add the attlen to the attcacheoff
             */
            Assert!(attlen > 0);
            off = off.wrapping_add(attlen as uint32);
        }

        /*
         * Handle any portion of the tuple that doesn't have a fixed offset up
         * until the first NULL attribute.  This loop only differs from the one
         * after it by the NULL checks.
         */
        while attnum < firstNullAttr as usize {
            let attlen: c_int;

            *isnull.add(attnum) = false;
            cattr = cattrs.add(attnum);
            attlen = (*cattr).attlen as c_int;

            /* PERF: see slot_deform_minimal_cstring */
            if support_cstring && cstring_out_of_line && attlen == -2 {
                (*slot).tts_nvalid = attnum as AttrNumber;
                *offp = off;
                slot_deform_minimal_cstring(slot, tuple, offp, reqnatts);
                return;
            }

            /*
             * Only emit the cstring-related code in align_fetch_then_add() when
             * cstring support is needed.  We assume support_cstring will be
             * passed as a const to allow the compiler to eliminate this branch.
             */
            if !support_cstring || cstring_out_of_line {
                pg_assume!(attlen > 0 || attlen == -1);
            }

            /* align 'off', fetch the datum, and increment off beyond the datum */
            *values.add(attnum) = deform_fetch_then_add(
                tp,
                &raw mut off,
                (*cattr).attbyval,
                attlen,
                (*cattr).attalignby,
            );
            attnum += 1;
        }

        /*
         * Now handle any remaining attributes in the tuple up to the requested
         * attnum.  This time, include NULL checks as we're now at the first NULL
         * attribute.
         */
        while attnum < natts as usize {
            let attlen: c_int;

            if *isnull.add(attnum) {
                *values.add(attnum) = 0 as Datum;
                attnum += 1;
                continue;
            }

            cattr = cattrs.add(attnum);
            attlen = (*cattr).attlen as c_int;

            /* PERF: see slot_deform_minimal_cstring */
            if support_cstring && cstring_out_of_line && attlen == -2 {
                (*slot).tts_nvalid = attnum as AttrNumber;
                *offp = off;
                slot_deform_minimal_cstring(slot, tuple, offp, reqnatts);
                return;
            }

            /* As above, only emit cstring code when needed. */
            if !support_cstring || cstring_out_of_line {
                pg_assume!(attlen > 0 || attlen == -1);
            }

            /* align 'off', fetch the datum, and increment off beyond the datum */
            *values.add(attnum) = deform_fetch_then_add(
                tp,
                &raw mut off,
                (*cattr).attbyval,
                attlen,
                (*cattr).attalignby,
            );
            attnum += 1;
        }

        /* Fetch any missing attrs and raise an error if reqnatts is invalid */
        if unlikely(attnum < reqnatts as usize) {
            /*
             * Cache the offset before calling the function to allow the compiler
             * to implement a tail-call optimization
             */
            *offp = off;

            Assert!(HeapTupleHeaderGetNatts(tup) as usize <= attnum);

            /*
             * Fetch all missing attributes.  We pass natts rather than attnum as
             * if we're deforming attributes after having already deformed some
             * missing attributes, then the call to populate_isnull_array() may
             * have overwritten the previous tts_isnull values from what was
             * stored in the previous call to slot_getmissingattrs().
             */
            slot_getmissingattrs(slot, HeapTupleHeaderGetNatts(tup), reqnatts);
            return;
        }
    }
    /* done: */

    /* Save current offset for next execution */
    *offp = off;
}

/*
 * PERF: a cstring attribute in a minimal tuple.  19.0 inlines the cstring
 * case (a call to strlen) into tts_minimal_getsomeattrs, and that call makes
 * the whole function save and restore its registers on every call, for a
 * case that only tuples of a few internal paths have.  Here the inlined loops
 * stop at a cstring attribute and hand over to this out-of-line copy of the
 * deforming code, which handles cstrings in place.  It resumes where the loop
 * stopped, as an incremental call does: tts_nvalid is the attribute reached
 * and *offp its unaligned offset, both as they would be had a previous call
 * stopped just before it (an attribute of length -2 lies past every cached
 * offset and every guaranteed attribute, so the resumed call takes *offp).
 * The values, the isnull array and the offset left in *offp are those of a
 * single 19.0 call.
 */
#[inline(never)]
#[cold]
unsafe fn slot_deform_minimal_cstring(
    slot: *mut TupleTableSlot,
    tuple: HeapTuple,
    offp: *mut uint32,
    reqnatts: c_int,
) {
    slot_deform_heap_tuple(slot, tuple, offp, reqnatts, true, false);
}

/*
 * PERF: the variable-offset part of slot_deform_heap_tuple's path for a
 * tuple without NULLs, for heap tuples (no cstring attributes): attributes
 * attnum .. reqnatts - 1, starting at offset 'off', returning the offset past
 * the last one.  Each attribute is what deform_fetch_then_add (19.0's
 * align_fetch_then_add) gives, in the same order, with isnull set to false.
 * The loop is shaped for the common attribute, a varlena with a 1-byte
 * header that is not an external pointer: one load of the header byte, which
 * is VARATT_IS_1B and not VARATT_IS_1B_E, so 19.0 leaves 'off' unaligned and
 * steps over VARSIZE_1B bytes; every other varlena header is handed to
 * deform_fetch_then_add, which tests the same byte again and takes 19.0's
 * path.  A fixed-width attribute is aligned with TYPEALIGN and fetched as
 * there.  'off' is kept as a usize inside the loop: it stays below the
 * tuple's length (under 1 GB), so it never wraps where 19.0's uint32 would.
 */
#[inline(always)]
unsafe fn deform_rest_nonull(
    cattrs: *const CompactAttribute,
    tp: *const c_char,
    values: *mut Datum,
    isnull: *mut bool,
    mut attnum: usize,
    reqnatts: usize,
    off: uint32,
) -> uint32 {
    let mut off: usize = off as usize;

    while attnum < reqnatts {
        let cattr: *const CompactAttribute = cattrs.add(attnum);
        let attlen: c_int = (*cattr).attlen as c_int;
        let value: Datum;

        *isnull.add(attnum) = false;
        pg_assume!(attlen > 0 || attlen == -1);

        if attlen == -1 {
            let p: *const c_char = tp.add(off);

            if VARATT_IS_1B(p) && !VARATT_IS_1B_E(p) {
                off += VARSIZE_1B(p) as usize;
                value = PointerGetDatum(p);
            } else {
                let mut off32: uint32 = off as uint32;

                value = deform_fetch_then_add(tp, &raw mut off32, false, -1, (*cattr).attalignby);
                off = off32 as usize;
            }
        } else {
            let p: *const c_char;

            off = TYPEALIGN((*cattr).attalignby as usize, off);
            p = tp.add(off);
            off += attlen as usize;
            value = if (*cattr).attbyval {
                deform_fetch_byval(p, attlen)
            } else {
                PointerGetDatum(p)
            };
        }
        *values.add(attnum) = value;
        attnum += 1;
    }
    off as uint32
}

/*
 * PERF: fetch_att_noerr() of a pass-by-value attribute.  19.0 switches on
 * attlen: 4, 2 and 1 read an int32, int16 or char and widen it with its
 * sign, anything else reads an int64.  A pass-by-value type has a length of
 * 1, 2, 4 or 8 (CREATE TYPE and the bootstrap catalogs allow no other), and
 * for those one bit of attlen tells which: testing bits 3, 2 and 1 reads the
 * same value with one test-and-branch per case, where the switch over the
 * four lengths becomes a chain of compares (or LLVM's power-of-two lookup).
 */
#[inline(always)]
unsafe fn deform_fetch_byval(p: *const c_char, attlen: c_int) -> Datum {
    Assert!(attlen == 1 || attlen == 2 || attlen == 4 || attlen == 8);
    if attlen & 8 != 0 {
        Int64GetDatum(*(p as *const int64))
    } else if attlen & 4 != 0 {
        Int32GetDatum(*(p as *const int32))
    } else if attlen & 2 != 0 {
        Int16GetDatum(*(p as *const int16))
    } else {
        CharGetDatum(*p)
    }
}

/*
 * PERF: align_fetch_then_add (access/tupmacs.h) for slot_deform_heap_tuple,
 * with the varlena case first and its header byte read once.  19.0 tests
 * VARATT_IS_SHORT at 'off', aligns 'off' if it is not short, and then calls
 * VARSIZE_ANY at the (perhaps new) offset, which reads the same byte again
 * and tests it for VARATT_IS_1B_E and VARATT_IS_1B.  When the datum is short
 * 'off' does not move, so VARSIZE_ANY sees the byte already tested: it is
 * VARSIZE_EXTERNAL for a 1B_E header and VARSIZE_1B for any other 1B one,
 * which is what is computed here.  The other cases are the C's, as in
 * align_fetch_then_add.
 */
#[inline(always)]
unsafe fn deform_fetch_then_add(
    tupptr: *const c_char,
    off: *mut uint32,
    attbyval: bool,
    attlen: c_int,
    attalignby: uint8,
) -> Datum {
    if attlen == -1 {
        let p: *const c_char = tupptr.add(*off as usize);
        let size: Size;

        if VARATT_IS_SHORT(p) {
            size = if VARATT_IS_1B_E(p) {
                VARSIZE_EXTERNAL(p)
            } else {
                VARSIZE_1B(p) as Size
            };
            *off = (*off as usize).wrapping_add(size) as uint32;
            return PointerGetDatum(p);
        }
        *off = TYPEALIGN(attalignby as usize, *off as usize) as uint32;

        let p: *const c_char = tupptr.add(*off as usize);

        *off = (*off as usize).wrapping_add(VARSIZE_ANY(p)) as uint32;
        PointerGetDatum(p)
    } else if attlen > 0 {
        let offset_ptr: *const c_char;

        *off = TYPEALIGN(attalignby as usize, *off as usize) as uint32;
        offset_ptr = tupptr.add(*off as usize);
        *off = (*off).wrapping_add(attlen as uint32);
        if attbyval {
            return deform_fetch_byval(offset_ptr, attlen);
        }
        PointerGetDatum(offset_ptr)
    } else {
        Assert!(attlen == -2);
        *off = TYPEALIGN(attalignby as usize, *off as usize) as uint32;

        let p: *const c_char = tupptr.add(*off as usize);

        *off = (*off as usize).wrapping_add(strlen(p).wrapping_add(1)) as uint32;
        PointerGetDatum(p)
    }
}

#[unsafe(no_mangle)]
pub static TTSOpsVirtual: TupleTableSlotOps = TupleTableSlotOps {
    base_slot_size: size_of::<VirtualTupleTableSlot>(),
    init: Some(tts_virtual_init),
    release: Some(tts_virtual_release),
    clear: Some(tts_virtual_clear),
    getsomeattrs: Some(tts_virtual_getsomeattrs),
    getsysattr: Some(tts_virtual_getsysattr),
    materialize: Some(tts_virtual_materialize),
    is_current_xact_tuple: Some(tts_virtual_is_current_xact_tuple),
    copyslot: Some(tts_virtual_copyslot),

    /*
     * A virtual tuple table slot can not "own" a heap tuple or a minimal
     * tuple.
     */
    get_heap_tuple: None,
    get_minimal_tuple: None,
    copy_heap_tuple: Some(tts_virtual_copy_heap_tuple),
    copy_minimal_tuple: Some(tts_virtual_copy_minimal_tuple),
};

#[unsafe(no_mangle)]
pub static TTSOpsHeapTuple: TupleTableSlotOps = TupleTableSlotOps {
    base_slot_size: size_of::<HeapTupleTableSlot>(),
    init: Some(tts_heap_init),
    release: Some(tts_heap_release),
    clear: Some(tts_heap_clear),
    getsomeattrs: Some(tts_heap_getsomeattrs),
    getsysattr: Some(tts_heap_getsysattr),
    is_current_xact_tuple: Some(tts_heap_is_current_xact_tuple),
    materialize: Some(tts_heap_materialize),
    copyslot: Some(tts_heap_copyslot),
    get_heap_tuple: Some(tts_heap_get_heap_tuple),

    /* A heap tuple table slot can not "own" a minimal tuple. */
    get_minimal_tuple: None,
    copy_heap_tuple: Some(tts_heap_copy_heap_tuple),
    copy_minimal_tuple: Some(tts_heap_copy_minimal_tuple),
};

#[unsafe(no_mangle)]
pub static TTSOpsMinimalTuple: TupleTableSlotOps = TupleTableSlotOps {
    base_slot_size: size_of::<MinimalTupleTableSlot>(),
    init: Some(tts_minimal_init),
    release: Some(tts_minimal_release),
    clear: Some(tts_minimal_clear),
    getsomeattrs: Some(tts_minimal_getsomeattrs),
    getsysattr: Some(tts_minimal_getsysattr),
    is_current_xact_tuple: Some(tts_minimal_is_current_xact_tuple),
    materialize: Some(tts_minimal_materialize),
    copyslot: Some(tts_minimal_copyslot),

    /* A minimal tuple table slot can not "own" a heap tuple. */
    get_heap_tuple: None,
    get_minimal_tuple: Some(tts_minimal_get_minimal_tuple),
    copy_heap_tuple: Some(tts_minimal_copy_heap_tuple),
    copy_minimal_tuple: Some(tts_minimal_copy_minimal_tuple),
};

#[unsafe(no_mangle)]
pub static TTSOpsBufferHeapTuple: TupleTableSlotOps = TupleTableSlotOps {
    base_slot_size: size_of::<BufferHeapTupleTableSlot>(),
    init: Some(tts_buffer_heap_init),
    release: Some(tts_buffer_heap_release),
    clear: Some(tts_buffer_heap_clear),
    getsomeattrs: Some(tts_buffer_heap_getsomeattrs),
    getsysattr: Some(tts_buffer_heap_getsysattr),
    is_current_xact_tuple: Some(tts_buffer_is_current_xact_tuple),
    materialize: Some(tts_buffer_heap_materialize),
    copyslot: Some(tts_buffer_heap_copyslot),
    get_heap_tuple: Some(tts_buffer_heap_get_heap_tuple),

    /* A buffer heap tuple table slot can not "own" a minimal tuple. */
    get_minimal_tuple: None,
    copy_heap_tuple: Some(tts_buffer_heap_copy_heap_tuple),
    copy_minimal_tuple: Some(tts_buffer_heap_copy_minimal_tuple),
};

/*
 * executor/tuptable.h declares the four as `extern PGDLLIMPORT const
 * TupleTableSlotOps`.  The exports must have the type bindgen gives those
 * declarations.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const TupleTableSlotOps; 2] =
            [&raw const pg_sys::TTSOpsVirtual, &raw const TTSOpsVirtual];
        let _: [*const TupleTableSlotOps; 2] = [
            &raw const pg_sys::TTSOpsHeapTuple,
            &raw const TTSOpsHeapTuple,
        ];
        let _: [*const TupleTableSlotOps; 2] = [
            &raw const pg_sys::TTSOpsMinimalTuple,
            &raw const TTSOpsMinimalTuple,
        ];
        let _: [*const TupleTableSlotOps; 2] = [
            &raw const pg_sys::TTSOpsBufferHeapTuple,
            &raw const TTSOpsBufferHeapTuple,
        ];
    }
};

/* ----------------------------------------------------------------
 *				  tuple table create/delete functions
 * ----------------------------------------------------------------
 */

/* --------------------------------
 *		MakeTupleTableSlot
 *
 *		Basic routine to make an empty TupleTableSlot of given
 *		TupleTableSlotType. If tupleDesc is specified the slot's descriptor is
 *		fixed for its lifetime, gaining some efficiency. If that's
 *		undesirable, pass NULL.  'flags' allows any of non-TTS_FLAGS_TRANSIENT
 *		flags to be set in tts_flags.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MakeTupleTableSlot(
    tupleDesc: TupleDesc,
    tts_ops: *const TupleTableSlotOps,
    mut flags: uint16,
) -> *mut TupleTableSlot {
    let basesz: Size;
    let allocsz: Size;
    let slot: *mut TupleTableSlot;

    basesz = (*tts_ops).base_slot_size;

    /* Ensure callers don't have any way to set transient flags permanently */
    flags = (flags as c_int & !TTS_FLAGS_TRANSIENT) as uint16;

    /*
     * When a fixed descriptor is specified, we can reduce overhead by
     * allocating the entire slot in one go.
     *
     * We round the size of tts_isnull up to the next highest multiple of 8.
     * This is needed as populate_isnull_array() operates on 8 elements at a
     * time when converting a tuple's NULL bitmap into a boolean array.
     */
    if !tupleDesc.is_null() {
        /* int * size_t, computed in size_t */
        allocsz = MAXALIGN(basesz)
            .wrapping_add(MAXALIGN(
                ((*tupleDesc).natts as Size).wrapping_mul(size_of::<Datum>()),
            ))
            .wrapping_add(TYPEALIGN(
                8,
                ((*tupleDesc).natts as Size).wrapping_mul(size_of::<bool>()),
            ));
    } else {
        allocsz = basesz;
    }

    slot = palloc0(allocsz) as *mut TupleTableSlot;
    /* const for optimization purposes, OK to modify at allocation time */
    (*slot).tts_ops = tts_ops;
    (*slot).type_ = T_TupleTableSlot;
    (*slot).tts_flags = (TTS_FLAG_EMPTY | flags as c_int) as uint16;
    if !tupleDesc.is_null() {
        (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_FIXED) as uint16;
    }
    (*slot).tts_tupleDescriptor = tupleDesc;
    (*slot).tts_mcxt = CurrentMemoryContext;
    (*slot).tts_nvalid = 0;

    if !tupleDesc.is_null() {
        (*slot).tts_values = (slot as *mut c_char).wrapping_add(MAXALIGN(basesz)) as *mut Datum;

        (*slot).tts_isnull = (slot as *mut c_char)
            .wrapping_add(MAXALIGN(basesz))
            .wrapping_add(MAXALIGN(
                ((*tupleDesc).natts as Size).wrapping_mul(size_of::<Datum>()),
            )) as *mut bool;

        PinTupleDesc(tupleDesc);

        /*
         * Precalculate the maximum guaranteed attribute that has to exist in
         * every tuple which gets deformed into this slot.  When the
         * TTS_FLAG_OBEYS_NOT_NULL_CONSTRAINTS flag is enabled, we simply take
         * the pre-calculated value from the tupleDesc, otherwise the
         * optimization is disabled, and we set the value to 0.
         */
        if (flags as c_int & TTS_FLAG_OBEYS_NOT_NULL_CONSTRAINTS) != 0 {
            (*slot).tts_first_nonguaranteed = (*tupleDesc).firstNonGuaranteedAttr;
        } else {
            (*slot).tts_first_nonguaranteed = 0;
        }
    }

    /*
     * And allow slot type specific initialization.
     */
    (*(*slot).tts_ops).init.unwrap_unchecked()(slot);

    slot
}

/* --------------------------------
 *		ExecAllocTableSlot
 *
 *		Create a tuple table slot within a tuple table (which is just a List).
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAllocTableSlot(
    tupleTable: *mut *mut List,
    desc: TupleDesc,
    tts_ops: *const TupleTableSlotOps,
    flags: uint16,
) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot = MakeTupleTableSlot(desc, tts_ops, flags);

    *tupleTable = lappend(*tupleTable, slot as *mut c_void);

    slot
}

/* --------------------------------
 *		ExecResetTupleTable
 *
 *		This releases any resources (buffer pins, tupdesc refcounts)
 *		held by the tuple table, and optionally releases the memory
 *		occupied by the tuple table data structure.
 *		It is expected that this routine be called by ExecEndPlan().
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecResetTupleTable(
    tupleTable: *mut List, /* tuple table */
    shouldFree: bool,      /* true if we should free memory */
) {
    let mut lc: *mut ListCell;

    foreach!(lc, tupleTable, {
        let slot: *mut TupleTableSlot = lfirst_node::<TupleTableSlot>(T_TupleTableSlot, lc);

        /* Always release resources and reset the slot to empty */
        ExecClearTuple(slot);
        (*(*slot).tts_ops).release.unwrap_unchecked()(slot);
        if !(*slot).tts_tupleDescriptor.is_null() {
            ReleaseTupleDesc((*slot).tts_tupleDescriptor);
            (*slot).tts_tupleDescriptor = null_mut();
        }

        /* If shouldFree, release memory occupied by the slot itself */
        if shouldFree {
            if !TTS_FIXED(slot) {
                if !(*slot).tts_values.is_null() {
                    pfree((*slot).tts_values as *mut c_void);
                }
                if !(*slot).tts_isnull.is_null() {
                    pfree((*slot).tts_isnull as *mut c_void);
                }
            }
            pfree(slot as *mut c_void);
        }
    });

    /* If shouldFree, release the list structure */
    if shouldFree {
        list_free(tupleTable);
    }
}

/* --------------------------------
 *		MakeSingleTupleTableSlot
 *
 *		This is a convenience routine for operations that need a standalone
 *		TupleTableSlot not gotten from the main executor tuple table.  It makes
 *		a single slot of given TupleTableSlotType and initializes it to use the
 *		given tuple descriptor.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MakeSingleTupleTableSlot(
    tupdesc: TupleDesc,
    tts_ops: *const TupleTableSlotOps,
) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot = MakeTupleTableSlot(tupdesc, tts_ops, 0);

    slot
}

/* --------------------------------
 *		ExecDropSingleTupleTableSlot
 *
 *		Release a TupleTableSlot made with MakeSingleTupleTableSlot.
 *		DON'T use this on a slot that's part of a tuple table list!
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecDropSingleTupleTableSlot(slot: *mut TupleTableSlot) {
    /* This should match ExecResetTupleTable's processing of one slot */
    Assert!(IsA(slot, T_TupleTableSlot));
    ExecClearTuple(slot);
    (*(*slot).tts_ops).release.unwrap_unchecked()(slot);
    if !(*slot).tts_tupleDescriptor.is_null() {
        ReleaseTupleDesc((*slot).tts_tupleDescriptor);
    }
    if !TTS_FIXED(slot) {
        if !(*slot).tts_values.is_null() {
            pfree((*slot).tts_values as *mut c_void);
        }
        if !(*slot).tts_isnull.is_null() {
            pfree((*slot).tts_isnull as *mut c_void);
        }
    }
    pfree(slot as *mut c_void);
}

/* ----------------------------------------------------------------
 *				  tuple table slot accessor functions
 * ----------------------------------------------------------------
 */

/* --------------------------------
 *		ExecSetSlotDescriptor
 *
 *		This function is used to set the tuple descriptor associated
 *		with the slot's tuple.  The passed descriptor must have lifespan
 *		at least equal to the slot's.  If it is a reference-counted descriptor
 *		then the reference count is incremented for as long as the slot holds
 *		a reference.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSetSlotDescriptor(
    slot: *mut TupleTableSlot, /* slot to change */
    tupdesc: TupleDesc,        /* new tuple descriptor */
) {
    Assert!(!TTS_FIXED(slot));

    /* For safety, make sure slot is empty before changing it */
    ExecClearTuple(slot);

    /*
     * Release any old descriptor.  Also release old Datum/isnull arrays if
     * present (we don't bother to check if they could be re-used).
     */
    if !(*slot).tts_tupleDescriptor.is_null() {
        ReleaseTupleDesc((*slot).tts_tupleDescriptor);
    }

    if !(*slot).tts_values.is_null() {
        pfree((*slot).tts_values as *mut c_void);
    }
    if !(*slot).tts_isnull.is_null() {
        pfree((*slot).tts_isnull as *mut c_void);
    }

    /*
     * Install the new descriptor; if it's refcounted, bump its refcount.
     */
    (*slot).tts_tupleDescriptor = tupdesc;
    PinTupleDesc(tupdesc);

    /*
     * Allocate Datum/isnull arrays of the appropriate size.  These must have
     * the same lifetime as the slot, so allocate in the slot's own context.
     */
    (*slot).tts_values = MemoryContextAlloc(
        (*slot).tts_mcxt,
        ((*tupdesc).natts as Size).wrapping_mul(size_of::<Datum>()),
    ) as *mut Datum;

    /*
     * We round the size of tts_isnull up to the next highest multiple of 8.
     * This is needed as populate_isnull_array() operates on 8 elements at a
     * time when converting a tuple's NULL bitmap into a boolean array.
     */
    (*slot).tts_isnull = MemoryContextAlloc(
        (*slot).tts_mcxt,
        TYPEALIGN(
            8,
            ((*tupdesc).natts as Size).wrapping_mul(size_of::<bool>()),
        ),
    ) as *mut bool;
}

/* --------------------------------
 *		ExecStoreHeapTuple
 *
 *		This function is used to store an on-the-fly physical tuple into a specified
 *		slot in the tuple table.
 *
 *		tuple:	tuple to store
 *		slot:	TTSOpsHeapTuple type slot to store it in
 *		shouldFree: true if ExecClearTuple should pfree() the tuple
 *					when done with it
 *
 * shouldFree is normally set 'true' for tuples constructed on-the-fly.  But it
 * can be 'false' when the referenced tuple is held in a tuple table slot
 * belonging to a lower-level executor Proc node.  In this case the lower-level
 * slot retains ownership and responsibility for eventually releasing the
 * tuple.  When this method is used, we must be certain that the upper-level
 * Proc node will lose interest in the tuple sooner than the lower-level one
 * does!  If you're not certain, copy the lower-level tuple with heap_copytuple
 * and let the upper-level table slot assume ownership of the copy!
 *
 * Return value is just the passed-in slot pointer.
 *
 * If the target slot is not guaranteed to be TTSOpsHeapTuple type slot, use
 * the, more expensive, ExecForceStoreHeapTuple().
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecStoreHeapTuple(
    tuple: HeapTuple,
    slot: *mut TupleTableSlot,
    shouldFree: bool,
) -> *mut TupleTableSlot {
    pg_func!(ExecStoreHeapTuple);
    /*
     * sanity checks
     */
    Assert!(!tuple.is_null());
    Assert!(!slot.is_null());
    Assert!(!(*slot).tts_tupleDescriptor.is_null());

    if unlikely(!TTS_IS_HEAPTUPLE(slot)) {
        elog!(
            ERROR,
            "trying to store a heap tuple into wrong type of slot"
        );
    }
    tts_heap_store_tuple(slot, tuple, shouldFree);

    (*slot).tts_tableOid = (*tuple).t_tableOid;

    slot
}

/* --------------------------------
 *		ExecStoreBufferHeapTuple
 *
 *		This function is used to store an on-disk physical tuple from a buffer
 *		into a specified slot in the tuple table.
 *
 *		tuple:	tuple to store
 *		slot:	TTSOpsBufferHeapTuple type slot to store it in
 *		buffer: disk buffer if tuple is in a disk page, else InvalidBuffer
 *
 * The tuple table code acquires a pin on the buffer which is held until the
 * slot is cleared, so that the tuple won't go away on us.
 *
 * Return value is just the passed-in slot pointer.
 *
 * If the target slot is not guaranteed to be TTSOpsBufferHeapTuple type slot,
 * use the, more expensive, ExecForceStoreHeapTuple().
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecStoreBufferHeapTuple(
    tuple: HeapTuple,
    slot: *mut TupleTableSlot,
    buffer: Buffer,
) -> *mut TupleTableSlot {
    pg_func!(ExecStoreBufferHeapTuple);
    /*
     * sanity checks
     */
    Assert!(!tuple.is_null());
    Assert!(!slot.is_null());
    Assert!(!(*slot).tts_tupleDescriptor.is_null());
    Assert!(BufferIsValid(buffer));

    /*
     * PERF: the case of a scan returning the next tuple of the page the slot
     * already pins, which tts_buffer_heap_store_tuple() handles without a
     * call: a buffer slot, no tuple of the slot's own to free, and the same
     * buffer, so the pin is kept.  The stores are the ones it and 19.0 make
     * on that path.  Every other case, the error for a slot of another type
     * included, goes out of line to exec_store_buffer_heap_tuple_other(),
     * which is 19.0's code, so that this path needs no stack frame.
     */
    let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

    if likely(TTS_IS_BUFFERTUPLE(slot) && !TTS_SHOULDFREE(slot) && (*bslot).buffer == buffer) {
        (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_EMPTY) as uint16;
        (*slot).tts_nvalid = 0;
        (*bslot).base.tuple = tuple;
        (*bslot).base.off = 0;
        (*slot).tts_tid = (*tuple).t_self;
        (*slot).tts_tableOid = (*tuple).t_tableOid;

        return slot;
    }
    exec_store_buffer_heap_tuple_other(tuple, slot, buffer)
}

/* PERF: ExecStoreBufferHeapTuple's other cases, out of line; see there */
#[inline(never)]
unsafe extern "C" fn exec_store_buffer_heap_tuple_other(
    tuple: HeapTuple,
    slot: *mut TupleTableSlot,
    buffer: Buffer,
) -> *mut TupleTableSlot {
    pg_func!(ExecStoreBufferHeapTuple);

    if unlikely(!TTS_IS_BUFFERTUPLE(slot)) {
        elog!(
            ERROR,
            "trying to store an on-disk heap tuple into wrong type of slot"
        );
    }
    tts_buffer_heap_store_tuple(slot, tuple, buffer, false);

    (*slot).tts_tableOid = (*tuple).t_tableOid;

    slot
}

/*
 * Like ExecStoreBufferHeapTuple, but transfer an existing pin from the caller
 * to the slot, i.e. the caller doesn't need to, and may not, release the pin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecStorePinnedBufferHeapTuple(
    tuple: HeapTuple,
    slot: *mut TupleTableSlot,
    buffer: Buffer,
) -> *mut TupleTableSlot {
    pg_func!(ExecStorePinnedBufferHeapTuple);
    /*
     * sanity checks
     */
    Assert!(!tuple.is_null());
    Assert!(!slot.is_null());
    Assert!(!(*slot).tts_tupleDescriptor.is_null());
    Assert!(BufferIsValid(buffer));

    if unlikely(!TTS_IS_BUFFERTUPLE(slot)) {
        elog!(
            ERROR,
            "trying to store an on-disk heap tuple into wrong type of slot"
        );
    }
    tts_buffer_heap_store_tuple(slot, tuple, buffer, true);

    (*slot).tts_tableOid = (*tuple).t_tableOid;

    slot
}

/*
 * Store a minimal tuple into TTSOpsMinimalTuple type slot.
 *
 * If the target slot is not guaranteed to be TTSOpsMinimalTuple type slot,
 * use the, more expensive, ExecForceStoreMinimalTuple().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecStoreMinimalTuple(
    mtup: MinimalTuple,
    slot: *mut TupleTableSlot,
    shouldFree: bool,
) -> *mut TupleTableSlot {
    pg_func!(ExecStoreMinimalTuple);
    /*
     * sanity checks
     */
    Assert!(!mtup.is_null());
    Assert!(!slot.is_null());
    Assert!(!(*slot).tts_tupleDescriptor.is_null());

    if unlikely(!TTS_IS_MINIMALTUPLE(slot)) {
        elog!(
            ERROR,
            "trying to store a minimal tuple into wrong type of slot"
        );
    }
    tts_minimal_store_tuple(slot, mtup, shouldFree);

    slot
}

/*
 * Store a HeapTuple into any kind of slot, performing conversion if
 * necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecForceStoreHeapTuple(
    tuple: HeapTuple,
    slot: *mut TupleTableSlot,
    shouldFree: bool,
) {
    if TTS_IS_HEAPTUPLE(slot) {
        ExecStoreHeapTuple(tuple, slot, shouldFree);
    } else if TTS_IS_BUFFERTUPLE(slot) {
        let oldContext: MemoryContext;
        let bslot: *mut BufferHeapTupleTableSlot = slot as *mut BufferHeapTupleTableSlot;

        /*
         * Normally buffer slots don't need checking, because the data should
         * come from an on-disk relation, which always should be protected
         * against concurrent modifications. But in this path that's not
         * really guaranteed to be the case - so better be paranoid.
         */
        if HeapTupleHeaderIsVersionedDatum((*tuple).t_data) {
            heap_datum_check((*tuple).t_data, (*slot).tts_tupleDescriptor);
        }

        ExecClearTuple(slot);
        (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_EMPTY) as uint16;
        oldContext = MemoryContextSwitchTo((*slot).tts_mcxt);
        (*bslot).base.tuple = heap_copytuple(tuple);
        (*slot).tts_flags = ((*slot).tts_flags as c_int | TTS_FLAG_SHOULDFREE) as uint16;
        (*slot).tts_tid = (*tuple).t_self;
        MemoryContextSwitchTo(oldContext);

        if shouldFree {
            pfree(tuple as *mut c_void);
        }
    } else {
        ExecClearTuple(slot);
        heap_deform_tuple(
            tuple,
            (*slot).tts_tupleDescriptor,
            (*slot).tts_values,
            (*slot).tts_isnull,
        );
        ExecStoreVirtualTuple(slot);
        (*slot).tts_tid = (*tuple).t_self;

        if shouldFree {
            ExecMaterializeSlot(slot);
            pfree(tuple as *mut c_void);
        }
    }
}

/*
 * Store a MinimalTuple into any kind of slot, performing conversion if
 * necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecForceStoreMinimalTuple(
    mtup: MinimalTuple,
    slot: *mut TupleTableSlot,
    shouldFree: bool,
) {
    if TTS_IS_MINIMALTUPLE(slot) {
        tts_minimal_store_tuple(slot, mtup, shouldFree);
    } else {
        let mut htup: MaybeUninit<HeapTupleData> = MaybeUninit::uninit();

        ExecClearTuple(slot);

        /* uint32 + size_t, computed in size_t and truncated to the uint32 */
        (*htup.as_mut_ptr()).t_len =
            ((*mtup).t_len as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint32;
        (*htup.as_mut_ptr()).t_data =
            (mtup as *mut c_char).wrapping_sub(MINIMAL_TUPLE_OFFSET) as HeapTupleHeader;
        heap_deform_tuple(
            htup.as_mut_ptr(),
            (*slot).tts_tupleDescriptor,
            (*slot).tts_values,
            (*slot).tts_isnull,
        );
        ExecStoreVirtualTuple(slot);

        if shouldFree {
            ExecMaterializeSlot(slot);
            pfree(mtup as *mut c_void);
        }
    }
}

/* --------------------------------
 *		ExecStoreVirtualTuple
 *			Mark a slot as containing a virtual tuple.
 *
 * The protocol for loading a slot with virtual tuple data is:
 *		* Call ExecClearTuple to mark the slot empty.
 *		* Store data into the Datum/isnull arrays.
 *		* Call ExecStoreVirtualTuple to mark the slot valid.
 * This is a bit unclean but it avoids one round of data copying.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecStoreVirtualTuple(slot: *mut TupleTableSlot) -> *mut TupleTableSlot {
    /*
     * sanity checks
     */
    Assert!(!slot.is_null());
    Assert!(!(*slot).tts_tupleDescriptor.is_null());
    Assert!(TTS_EMPTY(slot));

    (*slot).tts_flags = ((*slot).tts_flags as c_int & !TTS_FLAG_EMPTY) as uint16;
    (*slot).tts_nvalid = (*(*slot).tts_tupleDescriptor).natts as AttrNumber;

    slot
}

/* --------------------------------
 *		ExecStoreAllNullTuple
 *			Set up the slot to contain a null in every column.
 *
 * At first glance this might sound just like ExecClearTuple, but it's
 * entirely different: the slot ends up full, not empty.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecStoreAllNullTuple(slot: *mut TupleTableSlot) -> *mut TupleTableSlot {
    /*
     * sanity checks
     */
    Assert!(!slot.is_null());
    Assert!(!(*slot).tts_tupleDescriptor.is_null());

    /* Clear any old contents */
    ExecClearTuple(slot);

    /*
     * Fill all the columns of the virtual tuple with nulls
     */
    MemSet(
        (*slot).tts_values,
        0,
        ((*(*slot).tts_tupleDescriptor).natts as Size).wrapping_mul(size_of::<Datum>()),
    );
    memset(
        (*slot).tts_isnull as *mut c_void,
        true as c_int,
        ((*(*slot).tts_tupleDescriptor).natts as Size).wrapping_mul(size_of::<bool>()),
    );

    ExecStoreVirtualTuple(slot)
}

/*
 * Store a HeapTuple in datum form, into a slot. That always requires
 * deforming it and storing it in virtual form.
 *
 * Until the slot is materialized, the contents of the slot depend on the
 * datum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecStoreHeapTupleDatum(data: Datum, slot: *mut TupleTableSlot) {
    let mut tuple: HeapTupleData = core::mem::zeroed(); /* = {0} */
    let td: HeapTupleHeader;
    let mut was_datum: bool = false; /* uninitialized in the C; set by the callee */

    td = DatumGetHeapTupleHeaderExt(data, &raw mut was_datum);

    /*
     * No known path (be it core or pgxn extensions) gets here with
     * pre-upgrade tuples, so it seems better to be paranoid and assert that
     * we are passed a versioned tuple.
     */
    Assert!(
        was_datum
            && (HeapTupleHeaderIsVersionedDatum(td)
                || HeapTupleHeaderGetTypeId(td) == RECORDOID as Oid)
    );

    tuple.t_len = HeapTupleHeaderGetDatumLength(td);
    tuple.t_data = td;

    ExecClearTuple(slot);

    /*
     * Datum tuples do not have valid ctids, so there's no point in copying
     * them. Historically there was some code that pretended to do so, but it
     * never actually did anything.  The only current user of this function is
     * ROW_MARK_COPY, which forms a wholerow attribute via
     * ExecEvalWholeRowVar(), which does not maintain ctid.
     */

    heap_deform_tuple(
        &raw mut tuple,
        (*slot).tts_tupleDescriptor,
        (*slot).tts_values,
        (*slot).tts_isnull,
    );
    ExecStoreVirtualTuple(slot);
}

/*
 * ExecFetchSlotHeapTuple - fetch HeapTuple representing the slot's content
 *
 * The returned HeapTuple represents the slot's content as closely as
 * possible.
 *
 * If materialize is true, the contents of the slots will be made independent
 * from the underlying storage (i.e. all buffer pins are released, memory is
 * allocated in the slot's context).
 *
 * If shouldFree is not-NULL it'll be set to true if the returned tuple has
 * been allocated in the calling memory context, and must be freed by the
 * caller (via explicit pfree() or a memory context reset).
 *
 * NB: If materialize is true, modifications of the returned tuple are
 * allowed. But it depends on the type of the slot whether such modifications
 * will also affect the slot's contents. While that is not the nicest
 * behaviour, all such modifications are in the process of being removed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecFetchSlotHeapTuple(
    slot: *mut TupleTableSlot,
    materialize: bool,
    shouldFree: *mut bool,
) -> HeapTuple {
    /*
     * sanity checks
     */
    Assert!(!slot.is_null());
    Assert!(!TTS_EMPTY(slot));

    /* Materialize the tuple so that the slot "owns" it, if requested. */
    if materialize {
        (*(*slot).tts_ops).materialize.unwrap_unchecked()(slot);
    }

    if (*(*slot).tts_ops).get_heap_tuple.is_none() {
        if !shouldFree.is_null() {
            *shouldFree = true;
        }
        (*(*slot).tts_ops).copy_heap_tuple.unwrap_unchecked()(slot)
    } else {
        if !shouldFree.is_null() {
            *shouldFree = false;
        }
        (*(*slot).tts_ops).get_heap_tuple.unwrap_unchecked()(slot)
    }
}

/* --------------------------------
 *		ExecFetchSlotMinimalTuple
 *			Fetch the slot's minimal physical tuple.
 *
 *		If the given tuple table slot can hold a minimal tuple, indicated by a
 *		non-NULL get_minimal_tuple callback, the function returns the minimal
 *		tuple returned by that callback. It assumes that the minimal tuple
 *		returned by the callback is "owned" by the slot i.e. the slot is
 *		responsible for freeing the memory consumed by the tuple. Hence it sets
 *		*shouldFree to false, indicating that the caller should not free the
 *		memory consumed by the minimal tuple. In this case the returned minimal
 *		tuple should be considered as read-only.
 *
 *		If that callback is not supported, it calls copy_minimal_tuple callback
 *		which is expected to return a copy of minimal tuple representing the
 *		contents of the slot. In this case *shouldFree is set to true,
 *		indicating the caller that it should free the memory consumed by the
 *		minimal tuple. In this case the returned minimal tuple may be written
 *		up.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecFetchSlotMinimalTuple(
    slot: *mut TupleTableSlot,
    shouldFree: *mut bool,
) -> MinimalTuple {
    /*
     * sanity checks
     */
    Assert!(!slot.is_null());
    Assert!(!TTS_EMPTY(slot));

    if (*(*slot).tts_ops).get_minimal_tuple.is_some() {
        if !shouldFree.is_null() {
            *shouldFree = false;
        }
        (*(*slot).tts_ops).get_minimal_tuple.unwrap_unchecked()(slot)
    } else {
        if !shouldFree.is_null() {
            *shouldFree = true;
        }
        (*(*slot).tts_ops).copy_minimal_tuple.unwrap_unchecked()(slot, 0)
    }
}

/* --------------------------------
 *		ExecFetchSlotHeapTupleDatum
 *			Fetch the slot's tuple as a composite-type Datum.
 *
 *		The result is always freshly palloc'd in the caller's memory context.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecFetchSlotHeapTupleDatum(slot: *mut TupleTableSlot) -> Datum {
    let tup: HeapTuple;
    let tupdesc: TupleDesc;
    let mut shouldFree: bool = false; /* uninitialized in the C; set by the callee */
    let ret: Datum;

    /* Fetch slot's contents in regular-physical-tuple form */
    tup = ExecFetchSlotHeapTuple(slot, false, &raw mut shouldFree);
    tupdesc = (*slot).tts_tupleDescriptor;

    /* Convert to Datum form */
    ret = heap_copy_tuple_as_datum(tup, tupdesc);

    if shouldFree {
        pfree(tup as *mut c_void);
    }

    ret
}

/* ----------------------------------------------------------------
 *				convenience initialization routines
 * ----------------------------------------------------------------
 */

/* ----------------
 *		ExecInitResultTypeTL
 *
 *		Initialize result type, using the plan node's targetlist.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitResultTypeTL(planstate: *mut PlanState) {
    let tupDesc: TupleDesc = ExecTypeFromTL((*(*planstate).plan).targetlist);

    (*planstate).ps_ResultTupleDesc = tupDesc;
}

/* --------------------------------
 *		ExecInit{Result,Scan,Extra}TupleSlot[TL]
 *
 *		These are convenience routines to initialize the specified slot
 *		in nodes inheriting the appropriate state.  ExecInitExtraTupleSlot
 *		is used for initializing special-purpose slots.
 * --------------------------------
 */

/* ----------------
 *		ExecInitResultTupleSlotTL
 *
 *		Initialize result tuple slot, using the tuple descriptor previously
 *		computed with ExecInitResultTypeTL().
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitResultSlot(
    planstate: *mut PlanState,
    tts_ops: *const TupleTableSlotOps,
) {
    let slot: *mut TupleTableSlot;

    slot = ExecAllocTableSlot(
        &raw mut (*(*planstate).state).es_tupleTable,
        (*planstate).ps_ResultTupleDesc,
        tts_ops,
        0,
    );
    (*planstate).ps_ResultTupleSlot = slot;

    (*planstate).resultopsfixed = !(*planstate).ps_ResultTupleDesc.is_null();
    (*planstate).resultops = tts_ops;
    (*planstate).resultopsset = true;
}

/* ----------------
 *		ExecInitResultTupleSlotTL
 *
 *		Initialize result tuple slot, using the plan node's targetlist.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitResultTupleSlotTL(
    planstate: *mut PlanState,
    tts_ops: *const TupleTableSlotOps,
) {
    ExecInitResultTypeTL(planstate);
    ExecInitResultSlot(planstate, tts_ops);
}

/* ----------------
 *		ExecInitScanTupleSlot
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitScanTupleSlot(
    estate: *mut EState,
    scanstate: *mut ScanState,
    tupledesc: TupleDesc,
    tts_ops: *const TupleTableSlotOps,
    flags: uint16,
) {
    (*scanstate).ss_ScanTupleSlot =
        ExecAllocTableSlot(&raw mut (*estate).es_tupleTable, tupledesc, tts_ops, flags);
    (*scanstate).ps.scandesc = tupledesc;
    (*scanstate).ps.scanopsfixed = !tupledesc.is_null();
    (*scanstate).ps.scanops = tts_ops;
    (*scanstate).ps.scanopsset = true;
}

/* ----------------
 *		ExecInitExtraTupleSlot
 *
 * Return a newly created slot. If tupledesc is non-NULL the slot will have
 * that as its fixed tupledesc. Otherwise the caller needs to use
 * ExecSetSlotDescriptor() to set the descriptor before use.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitExtraTupleSlot(
    estate: *mut EState,
    tupledesc: TupleDesc,
    tts_ops: *const TupleTableSlotOps,
) -> *mut TupleTableSlot {
    ExecAllocTableSlot(&raw mut (*estate).es_tupleTable, tupledesc, tts_ops, 0)
}

/* ----------------
 *		ExecInitNullTupleSlot
 *
 * Build a slot containing an all-nulls tuple of the given type.
 * This is used as a substitute for an input tuple when performing an
 * outer join.
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitNullTupleSlot(
    estate: *mut EState,
    tupType: TupleDesc,
    tts_ops: *const TupleTableSlotOps,
) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot = ExecInitExtraTupleSlot(estate, tupType, tts_ops);

    ExecStoreAllNullTuple(slot)
}

/* ---------------------------------------------------------------
 *      Routines for setting/accessing attributes in a slot.
 * ---------------------------------------------------------------
 */

/*
 * Fill in missing values for a TupleTableSlot.
 *
 * This is only exposed because it's needed for JIT compiled tuple
 * deforming. That exception aside, there should be no callers outside of this
 * file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slot_getmissingattrs(
    slot: *mut TupleTableSlot,
    startAttNum: c_int,
    lastAttNum: c_int,
) {
    pg_func!(slot_getmissingattrs);
    let mut attrmiss: *mut AttrMissing = null_mut();

    /* Check for invalid attnums */
    if unlikely(lastAttNum > (*(*slot).tts_tupleDescriptor).natts) {
        elog!(ERROR, "invalid attribute number %d", lastAttNum);
    }

    if !(*(*slot).tts_tupleDescriptor).constr.is_null() {
        attrmiss = (*(*(*slot).tts_tupleDescriptor).constr).missing;
    }

    if attrmiss.is_null() {
        /* no missing values array at all, so just fill everything in as NULL */
        let mut attnum: c_int = startAttNum;
        while attnum < lastAttNum {
            *(*slot).tts_values.offset(attnum as isize) = 0 as Datum;
            *(*slot).tts_isnull.offset(attnum as isize) = true;
            attnum += 1;
        }
    } else {
        /* use attrmiss to set the missing values */
        let mut attnum: c_int = startAttNum;
        while attnum < lastAttNum {
            *(*slot).tts_values.offset(attnum as isize) =
                (*attrmiss.offset(attnum as isize)).am_value;
            *(*slot).tts_isnull.offset(attnum as isize) =
                !(*attrmiss.offset(attnum as isize)).am_present;
            attnum += 1;
        }
    }
}

/*
 * slot_getsomeattrs_int
 *		external function to call getsomeattrs() for use in JIT
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slot_getsomeattrs_int(slot: *mut TupleTableSlot, attnum: c_int) {
    /* Check for caller errors */
    Assert!(((*slot).tts_nvalid as c_int) < attnum); /* checked in slot_getsomeattrs */
    Assert!(attnum > 0);

    /* Fetch as many attributes as possible from the underlying tuple. */
    (*(*slot).tts_ops).getsomeattrs.unwrap_unchecked()(slot, attnum);

    /*
     * Avoid putting new code here as that would prevent the compiler from
     * using the sibling call optimization for the above function.
     */
}

/* ----------------------------------------------------------------
 *		ExecTypeFromTL
 *
 *		Generate a tuple descriptor for the result tuple of a targetlist.
 *		(A parse/plan tlist must be passed, not an ExprState tlist.)
 *		Note that resjunk columns, if any, are included in the result.
 *
 *		Currently there are about 4 different places where we create
 *		TupleDescriptors.  They should all be merged, or perhaps
 *		be rewritten to call BuildDesc().
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTypeFromTL(targetList: *mut List) -> TupleDesc {
    ExecTypeFromTLInternal(targetList, false)
}

/* ----------------------------------------------------------------
 *		ExecCleanTypeFromTL
 *
 *		Same as above, but resjunk columns are omitted from the result.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCleanTypeFromTL(targetList: *mut List) -> TupleDesc {
    ExecTypeFromTLInternal(targetList, true)
}

unsafe fn ExecTypeFromTLInternal(targetList: *mut List, skipjunk: bool) -> TupleDesc {
    let typeInfo: TupleDesc;
    let mut l: *mut ListCell;
    let len: c_int;
    let mut cur_resno: c_int = 1;

    if skipjunk {
        len = ExecCleanTargetListLength(targetList);
    } else {
        len = ExecTargetListLength(targetList);
    }
    typeInfo = CreateTemplateTupleDesc(len);

    foreach!(l, targetList, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if skipjunk && (*tle).resjunk {
            continue;
        }
        TupleDescInitEntry(
            typeInfo,
            cur_resno as AttrNumber,
            (*tle).resname,
            exprType((*tle).expr as *const Node),
            exprTypmod((*tle).expr as *const Node),
            0,
        );
        TupleDescInitEntryCollation(
            typeInfo,
            cur_resno as AttrNumber,
            exprCollation((*tle).expr as *const Node),
        );
        cur_resno += 1;
    });

    TupleDescFinalize(typeInfo);

    typeInfo
}

/*
 * ExecTypeFromExprList - build a tuple descriptor from a list of Exprs
 *
 * This is roughly like ExecTypeFromTL, but we work from bare expressions
 * not TargetEntrys.  No names are attached to the tupledesc's columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTypeFromExprList(exprList: *mut List) -> TupleDesc {
    let typeInfo: TupleDesc;
    let mut lc: *mut ListCell;
    let mut cur_resno: c_int = 1;

    typeInfo = CreateTemplateTupleDesc(list_length(exprList));

    foreach!(lc, exprList, {
        let e: *mut Node = *lfirst(lc) as *mut Node;

        TupleDescInitEntry(
            typeInfo,
            cur_resno as AttrNumber,
            core::ptr::null(),
            exprType(e),
            exprTypmod(e),
            0,
        );
        TupleDescInitEntryCollation(typeInfo, cur_resno as AttrNumber, exprCollation(e));
        cur_resno += 1;
    });

    TupleDescFinalize(typeInfo);

    typeInfo
}

/*
 * ExecTypeSetColNames - set column names in a RECORD TupleDesc
 *
 * Column names must be provided as an alias list (list of String nodes).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTypeSetColNames(typeInfo: TupleDesc, namesList: *mut List) {
    let mut colno: c_int = 0;
    let mut lc: *mut ListCell;

    /* It's only OK to change col names in a not-yet-blessed RECORD type */
    Assert!((*typeInfo).tdtypeid == RECORDOID as Oid);
    Assert!((*typeInfo).tdtypmod < 0);

    foreach!(lc, namesList, {
        let cname: *mut c_char = strVal(*lfirst(lc));
        let attr: Form_pg_attribute;

        /* Guard against too-long names list (probably can't happen) */
        if colno >= (*typeInfo).natts {
            break;
        }
        attr = TupleDescAttr(typeInfo, colno);
        colno += 1;

        /*
         * Do nothing for empty aliases or dropped columns (these cases
         * probably can't arise in RECORD types, either)
         */
        if *cname.offset(0) == b'\0' as c_char || (*attr).attisdropped {
            continue;
        }

        /* OK, assign the column name */
        namestrcpy(&raw mut (*attr).attname, cname);
    });
}

/*
 * BlessTupleDesc - make a completed tuple descriptor useful for SRFs
 *
 * Rowtype Datums returned by a function must contain valid type information.
 * This happens "for free" if the tupdesc came from a relcache entry, but
 * not if we have manufactured a tupdesc for a transient RECORD datatype.
 * In that case we have to notify typcache.c of the existence of the type.
 *
 * TupleDescFinalize() must be called on the TupleDesc before calling this
 * function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BlessTupleDesc(tupdesc: TupleDesc) -> TupleDesc {
    /* Did someone forget to call TupleDescFinalize()? */
    Assert!((*tupdesc).firstNonCachedOffsetAttr >= 0);

    if (*tupdesc).tdtypeid == RECORDOID as Oid && (*tupdesc).tdtypmod < 0 {
        assign_record_type_typmod(tupdesc);
    }

    tupdesc /* just for notational convenience */
}

/*
 * TupleDescGetAttInMetadata - Build an AttInMetadata structure based on the
 * supplied TupleDesc. AttInMetadata can be used in conjunction with C strings
 * to produce a properly formed tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TupleDescGetAttInMetadata(tupdesc: TupleDesc) -> *mut AttInMetadata {
    let natts: c_int = (*tupdesc).natts;
    let mut i: c_int;
    let mut atttypeid: Oid;
    let mut attinfuncid: Oid = InvalidOid; /* uninitialized in the C; set by the callee */
    let attinfuncinfo: *mut FmgrInfo;
    let attioparams: *mut Oid;
    let atttypmods: *mut int32;
    let attinmeta: *mut AttInMetadata;

    attinmeta = palloc_object::<AttInMetadata>();

    /* "Bless" the tupledesc so that we can make rowtype datums with it */
    (*attinmeta).tupdesc = BlessTupleDesc(tupdesc);

    /*
     * Gather info needed later to call the "in" function for each attribute
     */
    /* int * size_t, computed in size_t */
    attinfuncinfo = palloc0((natts as Size).wrapping_mul(size_of::<FmgrInfo>())) as *mut FmgrInfo;
    attioparams = palloc0((natts as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    atttypmods = palloc0((natts as Size).wrapping_mul(size_of::<int32>())) as *mut int32;

    i = 0;
    while i < natts {
        let att: Form_pg_attribute = TupleDescAttr(tupdesc, i);

        /* Ignore dropped attributes */
        if !(*att).attisdropped {
            atttypeid = (*att).atttypid;
            getTypeInputInfo(
                atttypeid,
                &raw mut attinfuncid,
                attioparams.offset(i as isize),
            );
            fmgr_info(attinfuncid, attinfuncinfo.offset(i as isize));
            *atttypmods.offset(i as isize) = (*att).atttypmod;
        }
        i += 1;
    }
    (*attinmeta).attinfuncs = attinfuncinfo;
    (*attinmeta).attioparams = attioparams;
    (*attinmeta).atttypmods = atttypmods;

    attinmeta
}

/*
 * BuildTupleFromCStrings - build a HeapTuple given user data in C string form.
 * values is an array of C strings, one for each attribute of the return tuple.
 * A NULL string pointer indicates we want to create a NULL field.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool_assign)]
pub unsafe extern "C" fn BuildTupleFromCStrings(
    attinmeta: *mut AttInMetadata,
    values: *mut *mut c_char,
) -> HeapTuple {
    let tupdesc: TupleDesc = (*attinmeta).tupdesc;
    let natts: c_int = (*tupdesc).natts;
    let dvalues: *mut Datum;
    let nulls: *mut bool;
    let mut i: c_int;
    let tuple: HeapTuple;

    /* int * size_t, computed in size_t */
    dvalues = palloc((natts as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls = palloc((natts as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    /*
     * Call the "in" function for each non-dropped attribute, even for nulls,
     * to support domains.
     */
    i = 0;
    while i < natts {
        if !CompactAttribute::attisdropped_raw(TupleDescCompactAttr(tupdesc, i)) {
            /* Non-dropped attributes */
            *dvalues.offset(i as isize) = InputFunctionCall(
                (*attinmeta).attinfuncs.offset(i as isize),
                *values.offset(i as isize),
                *(*attinmeta).attioparams.offset(i as isize),
                *(*attinmeta).atttypmods.offset(i as isize),
            );
            if !(*values.offset(i as isize)).is_null() {
                *nulls.offset(i as isize) = false;
            } else {
                *nulls.offset(i as isize) = true;
            }
        } else {
            /* Handle dropped attributes by setting to NULL */
            *dvalues.offset(i as isize) = 0 as Datum;
            *nulls.offset(i as isize) = true;
        }
        i += 1;
    }

    /*
     * Form a tuple
     */
    tuple = heap_form_tuple(tupdesc, dvalues, nulls);

    /*
     * Release locally palloc'd space.  XXX would probably be good to pfree
     * values of pass-by-reference datums, as well.
     */
    pfree(dvalues as *mut c_void);
    pfree(nulls as *mut c_void);

    tuple
}

/*
 * HeapTupleHeaderGetDatum - convert a HeapTupleHeader pointer to a Datum.
 *
 * This must *not* get applied to an on-disk tuple; the tuple should be
 * freshly made by heap_form_tuple or some wrapper routine for it (such as
 * BuildTupleFromCStrings).  Be sure also that the tupledesc used to build
 * the tuple has a properly "blessed" rowtype.
 *
 * Formerly this was a macro equivalent to PointerGetDatum, relying on the
 * fact that heap_form_tuple fills in the appropriate tuple header fields
 * for a composite Datum.  However, we now require that composite Datums not
 * contain any external TOAST pointers.  We do not want heap_form_tuple itself
 * to enforce that; more specifically, the rule applies only to actual Datums
 * and not to HeapTuple structures.  Therefore, HeapTupleHeaderGetDatum is
 * now a function that detects whether there are externally-toasted fields
 * and constructs a new tuple with inlined fields if so.  We still need
 * heap_form_tuple to insert the Datum header fields, because otherwise this
 * code would have no way to obtain a tupledesc for the tuple.
 *
 * Note that if we do build a new tuple, it's palloc'd in the current
 * memory context.  Beware of code that changes context between the initial
 * heap_form_tuple/etc call and calling HeapTuple(Header)GetDatum.
 *
 * For performance-critical callers, it could be worthwhile to take extra
 * steps to ensure that there aren't TOAST pointers in the output of
 * heap_form_tuple to begin with.  It's likely however that the costs of the
 * typcache lookup and tuple disassembly/reassembly are swamped by TOAST
 * dereference costs, so that the benefits of such extra effort would be
 * minimal.
 *
 * XXX it would likely be better to create wrapper functions that produce
 * a composite Datum from the field values in one step.  However, there's
 * enough code using the existing APIs that we couldn't get rid of this
 * hack anytime soon.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HeapTupleHeaderGetDatum(tuple: HeapTupleHeader) -> Datum {
    let result: Datum;
    let tupDesc: TupleDesc;

    /* No work if there are no external TOAST pointers in the tuple */
    if !HeapTupleHeaderHasExternal(tuple) {
        return PointerGetDatum(tuple);
    }

    /* Use the type data saved by heap_form_tuple to look up the rowtype */
    tupDesc = lookup_rowtype_tupdesc(
        HeapTupleHeaderGetTypeId(tuple),
        HeapTupleHeaderGetTypMod(tuple),
    );

    /* And do the flattening */
    result = toast_flatten_tuple_to_datum(tuple, HeapTupleHeaderGetDatumLength(tuple), tupDesc);

    ReleaseTupleDesc(tupDesc);

    result
}

/*
 * Functions for sending tuples to the frontend (or other specified destination)
 * as though it is a SELECT result. These are used by utility commands that
 * need to project directly to the destination and don't need or want full
 * table function capability. Currently used by EXPLAIN and SHOW ALL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn begin_tup_output_tupdesc(
    dest: *mut DestReceiver,
    tupdesc: TupleDesc,
    tts_ops: *const TupleTableSlotOps,
) -> *mut TupOutputState {
    let tstate: *mut TupOutputState;

    tstate = palloc_object::<TupOutputState>();

    (*tstate).slot = MakeSingleTupleTableSlot(tupdesc, tts_ops);
    (*tstate).dest = dest;

    (*(*tstate).dest).rStartup.unwrap_unchecked()((*tstate).dest, CMD_SELECT as c_int, tupdesc);

    tstate
}

/*
 * write a single tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn do_tup_output(
    tstate: *mut TupOutputState,
    values: *const Datum,
    isnull: *const bool,
) {
    let slot: *mut TupleTableSlot = (*tstate).slot;
    let natts: c_int = (*(*slot).tts_tupleDescriptor).natts;

    /* make sure the slot is clear */
    ExecClearTuple(slot);

    /* insert data */
    memcpy(
        (*slot).tts_values as *mut c_void,
        values as *const c_void,
        (natts as Size).wrapping_mul(size_of::<Datum>()),
    );
    memcpy(
        (*slot).tts_isnull as *mut c_void,
        isnull as *const c_void,
        (natts as Size).wrapping_mul(size_of::<bool>()),
    );

    /* mark slot as containing a virtual tuple */
    ExecStoreVirtualTuple(slot);

    /* send the tuple to the receiver */
    let _ = (*(*tstate).dest).receiveSlot.unwrap_unchecked()(slot, (*tstate).dest);

    /* clean up */
    ExecClearTuple(slot);
}

/*
 * write a chunk of text, breaking at newline characters
 *
 * Should only be used with a single-TEXT-attribute tupdesc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn do_text_output_multiline(
    tstate: *mut TupOutputState,
    mut txt: *const c_char,
) {
    let mut values: [Datum; 1] = [0]; /* uninitialized in the C */
    let isnull: [bool; 1] = [false];

    while *txt != 0 {
        let mut eol: *const c_char;
        let len: c_int;

        eol = strchr(txt, b'\n' as c_int);
        if !eol.is_null() {
            /* ptrdiff_t converted to the int */
            len = eol.offset_from(txt) as c_int;
            eol = eol.add(1);
        } else {
            /* size_t converted to the int */
            len = strlen(txt) as c_int;
            eol = txt.offset(len as isize);
        }

        values[0] = PointerGetDatum(cstring_to_text_with_len(txt, len));
        do_tup_output(tstate, values.as_ptr(), isnull.as_ptr());
        pfree(DatumGetPointer(values[0]));
        txt = eol;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn end_tup_output(tstate: *mut TupOutputState) {
    (*(*tstate).dest).rShutdown.unwrap_unchecked()((*tstate).dest);
    /* note that destroying the dest is not ours to do */
    ExecDropSingleTupleTableSlot((*tstate).slot);
    pfree(tstate as *mut c_void);
}
