/*-------------------------------------------------------------------------
 *
 * indexing.rs
 *	  This file contains routines to support indexes defined on system
 *	  catalogs.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/indexing.rs
 *
 * Ported from indexing.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(CatalogOpenIndexes(_));
pg_check_decl!(CatalogCloseIndexes(_));
pg_check_decl!(CatalogTupleInsert(_, _));
pg_check_decl!(CatalogTupleInsertWithInfo(_, _, _));
pg_check_decl!(CatalogTuplesMultiInsertWithInfo(_, _, _, _));
pg_check_decl!(CatalogTupleUpdate(_, _, _));
pg_check_decl!(CatalogTupleUpdateWithInfo(_, _, _, _));
pg_check_decl!(CatalogTupleDelete(_, _));

/*
 * CatalogOpenIndexes - open the indexes on a system catalog.
 *
 * When inserting or updating tuples in a system catalog, call this
 * to prepare to update the indexes for the catalog.
 *
 * In the current implementation, we share code for opening/closing the
 * indexes with execUtils.c.  But we do not use ExecInsertIndexTuples,
 * because we don't want to create an EState.  This implies that we
 * do not support partial or expressional indexes on system catalogs,
 * nor can we support generalized exclusion constraints.
 * This could be fixed with localized changes here if we wanted to pay
 * the extra overhead of building an EState.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogOpenIndexes(heapRel: Relation) -> CatalogIndexState {
    let resultRelInfo: *mut ResultRelInfo;

    resultRelInfo = makeNode::<ResultRelInfo>(T_ResultRelInfo);
    (*resultRelInfo).ri_RangeTableIndex = 0; /* dummy */
    (*resultRelInfo).ri_RelationDesc = heapRel;
    (*resultRelInfo).ri_TrigDesc = null_mut(); /* we don't fire triggers */

    ExecOpenIndices(resultRelInfo, false);

    resultRelInfo
}

/*
 * CatalogCloseIndexes - clean up resources allocated by CatalogOpenIndexes
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogCloseIndexes(indstate: CatalogIndexState) {
    ExecCloseIndices(indstate);
    pfree(indstate as *mut c_void);
}

/*
 * CatalogIndexInsert - insert index entries for one catalog tuple
 *
 * This should be called for each inserted or updated catalog tuple.
 *
 * This is effectively a cut-down version of ExecInsertIndexTuples.
 */
unsafe fn CatalogIndexInsert(
    indstate: CatalogIndexState,
    heapTuple: HeapTuple,
    updateIndexes: TU_UpdateIndexes,
) {
    let mut i: c_int;
    let numIndexes: c_int;
    let relationDescs: RelationPtr;
    let heapRelation: Relation;
    let slot: *mut TupleTableSlot;
    let indexInfoArray: *mut *mut IndexInfo;
    let mut values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
    let onlySummarized: bool = updateIndexes == TU_Summarizing;

    /*
     * HOT update does not require index inserts. But with asserts enabled we
     * want to check that it'd be legal to currently insert into the
     * table/index.
     */
    /* #ifndef USE_ASSERT_CHECKING */
    if !ASSERT_CHECKING && HeapTupleIsHeapOnly(heapTuple) && !onlySummarized {
        return;
    }

    /* When only updating summarized indexes, the tuple has to be HOT. */
    Assert!((!onlySummarized) || HeapTupleIsHeapOnly(heapTuple));

    /*
     * Get information from the state structure.  Fall out if nothing to do.
     */
    numIndexes = (*indstate).ri_NumIndices;
    if numIndexes == 0 {
        return;
    }
    relationDescs = (*indstate).ri_IndexRelationDescs;
    indexInfoArray = (*indstate).ri_IndexRelationInfo;
    heapRelation = (*indstate).ri_RelationDesc;

    /* Need a slot to hold the tuple being examined */
    slot = MakeSingleTupleTableSlot(RelationGetDescr(heapRelation), &raw const TTSOpsHeapTuple);
    ExecStoreHeapTuple(heapTuple, slot, false);

    /*
     * for each index, form and insert the index tuple
     */
    i = 0;
    while i < numIndexes {
        let indexInfo: *mut IndexInfo;
        let index: Relation;

        indexInfo = *indexInfoArray.offset(i as isize);
        index = *relationDescs.offset(i as isize);

        /* If the index is marked as read-only, ignore it */
        if !(*indexInfo).ii_ReadyForInserts {
            i += 1;
            continue;
        }

        /*
         * Expressional and partial indexes on system catalogs are not
         * supported, nor exclusion constraints, nor deferred uniqueness
         */
        Assert!((*indexInfo).ii_Expressions.is_null());
        Assert!((*indexInfo).ii_Predicate.is_null());
        Assert!((*indexInfo).ii_ExclusionOps.is_null());
        Assert!((*(*index).rd_index).indimmediate);
        Assert!((*indexInfo).ii_NumIndexKeyAttrs != 0);

        /* see earlier check above */
        /* #ifdef USE_ASSERT_CHECKING */
        if ASSERT_CHECKING && HeapTupleIsHeapOnly(heapTuple) && !onlySummarized {
            Assert!(!ReindexIsProcessingIndex(RelationGetRelid(index)));
            i += 1;
            continue;
        }
        /* USE_ASSERT_CHECKING */

        /*
         * Skip insertions into non-summarizing indexes if we only need to
         * update summarizing indexes.
         */
        if onlySummarized && !(*indexInfo).ii_Summarizing {
            i += 1;
            continue;
        }

        /*
         * FormIndexDatum fills in its values and isnull parameters with the
         * appropriate values for the column(s) of the index.
         */
        FormIndexDatum(
            indexInfo,
            slot,
            null_mut(), /* no expression eval to do */
            values.as_mut_ptr(),
            isnull.as_mut_ptr(),
        );

        /*
         * The index AM does the rest.
         */
        index_insert(
            index,                        /* index relation */
            values.as_mut_ptr(),          /* array of index Datums */
            isnull.as_mut_ptr(),          /* is-null flags */
            &raw mut (*heapTuple).t_self, /* tid of heap tuple */
            heapRelation,
            if (*(*index).rd_index).indisunique {
                UNIQUE_CHECK_YES
            } else {
                UNIQUE_CHECK_NO
            },
            false,
            indexInfo,
        );
        i += 1;
    }

    ExecDropSingleTupleTableSlot(slot);
}

/*
 * Subroutine to verify that catalog constraints are honored.
 *
 * Tuples inserted via CatalogTupleInsert/CatalogTupleUpdate are generally
 * "hand made", so that it's possible that they fail to satisfy constraints
 * that would be checked if they were being inserted by the executor.  That's
 * a coding error, so we only bother to check for it in assert-enabled builds.
 */
#[cfg(USE_ASSERT_CHECKING)]
unsafe fn CatalogTupleCheckConstraints(heapRel: Relation, tup: HeapTuple) {
    /*
     * Currently, the only constraints implemented for system catalogs are
     * attnotnull constraints.
     */
    if HeapTupleHasNulls(tup) {
        let tupdesc: TupleDesc = RelationGetDescr(heapRel);
        let bp: *mut uint8 = (&raw mut (*(*tup).t_data).t_bits).cast::<uint8>();

        let mut attnum: c_int = 0;
        while attnum < (*tupdesc).natts {
            let thisatt: Form_pg_attribute = TupleDescAttr(tupdesc, attnum);

            Assert!(!((*thisatt).attnotnull && att_isnull(attnum, bp)));
            attnum += 1;
        }
    }
}
/* !USE_ASSERT_CHECKING */
/* #define CatalogTupleCheckConstraints(heapRel, tup)  ((void) 0) */
#[cfg(not(USE_ASSERT_CHECKING))]
#[inline(always)]
unsafe fn CatalogTupleCheckConstraints(_heapRel: Relation, _tup: HeapTuple) {}
/* USE_ASSERT_CHECKING */

/*
 * CatalogTupleInsert - do heap and indexing work for a new catalog tuple
 *
 * Insert the tuple data in "tup" into the specified catalog relation.
 *
 * This is a convenience routine for the common case of inserting a single
 * tuple in a system catalog; it inserts a new heap tuple, keeping indexes
 * current.  Avoid using it for multiple tuples, since opening the indexes
 * and building the index info structures is moderately expensive.
 * (Use CatalogTupleInsertWithInfo in such cases.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogTupleInsert(heapRel: Relation, tup: HeapTuple) {
    let indstate: CatalogIndexState;

    CatalogTupleCheckConstraints(heapRel, tup);

    indstate = CatalogOpenIndexes(heapRel);

    simple_heap_insert(heapRel, tup);

    CatalogIndexInsert(indstate, tup, TU_All);
    CatalogCloseIndexes(indstate);
}

/*
 * CatalogTupleInsertWithInfo - as above, but with caller-supplied index info
 *
 * This should be used when it's important to amortize CatalogOpenIndexes/
 * CatalogCloseIndexes work across multiple insertions.  At some point we
 * might cache the CatalogIndexState data somewhere (perhaps in the relcache)
 * so that callers needn't trouble over this ... but we don't do so today.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogTupleInsertWithInfo(
    heapRel: Relation,
    tup: HeapTuple,
    indstate: CatalogIndexState,
) {
    CatalogTupleCheckConstraints(heapRel, tup);

    simple_heap_insert(heapRel, tup);

    CatalogIndexInsert(indstate, tup, TU_All);
}

/*
 * CatalogTuplesMultiInsertWithInfo - as above, but for multiple tuples
 *
 * Insert multiple tuples into the given catalog relation at once, with an
 * amortized cost of CatalogOpenIndexes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogTuplesMultiInsertWithInfo(
    heapRel: Relation,
    slot: *mut *mut TupleTableSlot,
    ntuples: c_int,
    indstate: CatalogIndexState,
) {
    /* Nothing to do */
    if ntuples <= 0 {
        return;
    }

    heap_multi_insert(
        heapRel,
        slot,
        ntuples,
        GetCurrentCommandId(true),
        0,
        null_mut(),
    );

    /*
     * There is no equivalent to heap_multi_insert for the catalog indexes, so
     * we must loop over and insert individually.
     */
    let mut i: c_int = 0;
    while i < ntuples {
        let mut should_free: bool = false;
        let tuple: HeapTuple;

        tuple = ExecFetchSlotHeapTuple(*slot.offset(i as isize), true, &raw mut should_free);
        (*tuple).t_tableOid = (**slot.offset(i as isize)).tts_tableOid;
        CatalogIndexInsert(indstate, tuple, TU_All);

        if should_free {
            heap_freetuple(tuple);
        }
        i += 1;
    }
}

/*
 * CatalogTupleUpdate - do heap and indexing work for updating a catalog tuple
 *
 * Update the tuple identified by "otid", replacing it with the data in "tup".
 *
 * This is a convenience routine for the common case of updating a single
 * tuple in a system catalog; it updates one heap tuple, keeping indexes
 * current.  Avoid using it for multiple tuples, since opening the indexes
 * and building the index info structures is moderately expensive.
 * (Use CatalogTupleUpdateWithInfo in such cases.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogTupleUpdate(
    heapRel: Relation,
    otid: *const ItemPointerData,
    tup: HeapTuple,
) {
    let indstate: CatalogIndexState;
    let mut updateIndexes: TU_UpdateIndexes = TU_All;

    CatalogTupleCheckConstraints(heapRel, tup);

    indstate = CatalogOpenIndexes(heapRel);

    simple_heap_update(heapRel, otid, tup, &raw mut updateIndexes);

    CatalogIndexInsert(indstate, tup, updateIndexes);
    CatalogCloseIndexes(indstate);
}

/*
 * CatalogTupleUpdateWithInfo - as above, but with caller-supplied index info
 *
 * This should be used when it's important to amortize CatalogOpenIndexes/
 * CatalogCloseIndexes work across multiple updates.  At some point we
 * might cache the CatalogIndexState data somewhere (perhaps in the relcache)
 * so that callers needn't trouble over this ... but we don't do so today.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogTupleUpdateWithInfo(
    heapRel: Relation,
    otid: *const ItemPointerData,
    tup: HeapTuple,
    indstate: CatalogIndexState,
) {
    let mut updateIndexes: TU_UpdateIndexes = TU_All;

    CatalogTupleCheckConstraints(heapRel, tup);

    simple_heap_update(heapRel, otid, tup, &raw mut updateIndexes);

    CatalogIndexInsert(indstate, tup, updateIndexes);
}

/*
 * CatalogTupleDelete - do heap and indexing work for deleting a catalog tuple
 *
 * Delete the tuple identified by "tid" in the specified catalog.
 *
 * With Postgres heaps, there is no index work to do at deletion time;
 * cleanup will be done later by VACUUM.  However, callers of this function
 * shouldn't have to know that; we'd like a uniform abstraction for all
 * catalog tuple changes.  Hence, provide this currently-trivial wrapper.
 *
 * The abstraction is a bit leaky in that we don't provide an optimized
 * CatalogTupleDeleteWithInfo version, because there is currently nothing to
 * optimize.  If we ever need that, rather than touching a lot of call sites,
 * it might be better to do something about caching CatalogIndexState.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CatalogTupleDelete(heapRel: Relation, tid: *const ItemPointerData) {
    simple_heap_delete(heapRel, tid);
}
