/*-------------------------------------------------------------------------
 *
 * spgscan.rs
 *	  routines for scanning SP-GiST indexes
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spgscan.rs
 *
 * Ported from spgscan.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{isnan, memcpy, memset};
use pg_sys::*;

pg_check_decl!(spgbeginscan(_, _, _));
pg_check_decl!(spgrescan(_, _, _, _, _));
pg_check_decl!(spgendscan(_));
pg_check_decl!(spggetbitmap(_, _));
pg_check_decl!(spggettuple(_, _));
pg_check_decl!(spgcanreturn(_, _));

type storeRes_func = unsafe extern "C" fn(
    so: SpGistScanOpaque,
    heapPtr: ItemPointer,
    leafValue: Datum,
    isNull: bool,
    leafTuple: SpGistLeafTuple,
    recheck: bool,
    recheckDistances: bool,
    distances: *mut f64,
);

/* sa->distances[i]: the flexible array member of SpGistSearchItem */
#[inline(always)]
unsafe fn item_distances(item: *const SpGistSearchItem) -> *mut f64 {
    (&raw const (*item).distances).cast::<f64>().cast_mut()
}

/*
 * Pairing heap comparison function for the SpGistSearchItem queue.
 * KNN-searches currently only support NULLS LAST.  So, preserve this logic
 * here.
 */
unsafe extern "C" fn pairingheap_SpGistSearchItem_cmp(
    a: *const pairingheap_node,
    b: *const pairingheap_node,
    arg: *mut c_void,
) -> c_int {
    let sa: *const SpGistSearchItem = a as *const SpGistSearchItem;
    let sb: *const SpGistSearchItem = b as *const SpGistSearchItem;
    let so: SpGistScanOpaque = arg as SpGistScanOpaque;
    let mut i: c_int;

    if (*sa).isNull {
        if !(*sb).isNull {
            return -1;
        }
    } else if (*sb).isNull {
        return 1;
    } else {
        /* Order according to distance comparison */
        i = 0;
        while i < (*so).numberOfNonNullOrderBys {
            let da: f64 = *item_distances(sa).add(i as usize);
            let db: f64 = *item_distances(sb).add(i as usize);

            if isnan(da) != 0 && isnan(db) != 0 {
                i += 1;
                continue; /* NaN == NaN */
            }
            if isnan(da) != 0 {
                return -1; /* NaN > number */
            }
            if isnan(db) != 0 {
                return 1; /* number < NaN */
            }
            if da != db {
                return if da < db { 1 } else { -1 };
            }
            i += 1;
        }
    }

    /* Leaf items go before inner pages, to ensure a depth-first search */
    if (*sa).isLeaf && !(*sb).isLeaf {
        return 1;
    }
    if !(*sa).isLeaf && (*sb).isLeaf {
        return -1;
    }

    0
}

unsafe fn spgFreeSearchItem(so: SpGistScanOpaque, item: *mut SpGistSearchItem) {
    /* value is of type attType if isLeaf, else of type attLeafType */
    /* (no, that is not backwards; yes, it's confusing) */
    if !(if (*item).isLeaf {
        (*so).state.attType.attbyval
    } else {
        (*so).state.attLeafType.attbyval
    }) && !DatumGetPointer((*item).value).is_null()
    {
        pfree(DatumGetPointer((*item).value));
    }

    if !(*item).leafTuple.is_null() {
        pfree((*item).leafTuple as *mut c_void);
    }

    if !(*item).traversalValue.is_null() {
        pfree((*item).traversalValue);
    }

    pfree(item as *mut c_void);
}

/*
 * Add SpGistSearchItem to queue
 *
 * Called in queue context
 */
unsafe fn spgAddSearchItemToQueue(so: SpGistScanOpaque, item: *mut SpGistSearchItem) {
    pairingheap_add((*so).scanQueue, &raw mut (*item).phNode);
}

unsafe fn spgAllocSearchItem(
    so: SpGistScanOpaque,
    isnull: bool,
    distances: *mut f64,
) -> *mut SpGistSearchItem {
    /* allocate distance array only for non-NULL items */
    let item: *mut SpGistSearchItem = palloc(SizeOfSpGistSearchItem(if isnull {
        0
    } else {
        (*so).numberOfNonNullOrderBys
    })) as *mut SpGistSearchItem;

    (*item).isNull = isnull;

    if !isnull && (*so).numberOfNonNullOrderBys > 0 {
        memcpy(
            item_distances(item) as *mut c_void,
            distances as *const c_void,
            size_of::<f64>().wrapping_mul((*so).numberOfNonNullOrderBys as Size),
        );
    }

    item
}

unsafe fn spgAddStartItem(so: SpGistScanOpaque, isnull: bool) {
    let startEntry: *mut SpGistSearchItem = spgAllocSearchItem(so, isnull, (*so).zeroDistances);

    ItemPointerSet(
        &raw mut (*startEntry).heapPtr,
        if isnull {
            SPGIST_NULL_BLKNO as BlockNumber
        } else {
            SPGIST_ROOT_BLKNO as BlockNumber
        },
        FirstOffsetNumber,
    );
    (*startEntry).isLeaf = false;
    (*startEntry).level = 0;
    (*startEntry).value = 0 as Datum;
    (*startEntry).leafTuple = null_mut();
    (*startEntry).traversalValue = null_mut();
    (*startEntry).recheck = false;
    (*startEntry).recheckDistances = false;

    spgAddSearchItemToQueue(so, startEntry);
}

/*
 * Initialize queue to search the root page, resetting
 * any previously active scan
 */
unsafe fn resetSpGistScanOpaque(so: SpGistScanOpaque) {
    let oldCtx: MemoryContext;

    MemoryContextReset((*so).traversalCxt);

    oldCtx = MemoryContextSwitchTo((*so).traversalCxt);

    /* initialize queue only for distance-ordered scans */
    (*so).scanQueue =
        pairingheap_allocate(Some(pairingheap_SpGistSearchItem_cmp), so as *mut c_void);

    if (*so).searchNulls {
        /* Add a work item to scan the null index entries */
        spgAddStartItem(so, true);
    }

    if (*so).searchNonNulls {
        /* Add a work item to scan the non-null index entries */
        spgAddStartItem(so, false);
    }

    MemoryContextSwitchTo(oldCtx);

    if (*so).numberOfOrderBys > 0 {
        /* Must pfree distances to avoid memory leak */
        let mut i: c_int;

        i = 0;
        while i < (*so).nPtrs {
            let d: *mut IndexOrderByDistance = *(&raw mut (*so).distances)
                .cast::<*mut IndexOrderByDistance>()
                .add(i as usize);

            if !d.is_null() {
                pfree(d as *mut c_void);
            }
            i += 1;
        }
    }

    if (*so).want_itup {
        /* Must pfree reconstructed tuples to avoid memory leak */
        let mut i: c_int;

        i = 0;
        while i < (*so).nPtrs {
            pfree(
                *(&raw mut (*so).reconTups)
                    .cast::<HeapTuple>()
                    .add(i as usize) as *mut c_void,
            );
            i += 1;
        }
    }
    (*so).nPtrs = 0;
    (*so).iPtr = 0;
}

/*
 * Prepare scan keys in SpGistScanOpaque from caller-given scan keys
 *
 * Sets searchNulls, searchNonNulls, numberOfKeys, keyData fields of *so.
 *
 * The point here is to eliminate null-related considerations from what the
 * opclass consistent functions need to deal with.  We assume all SPGiST-
 * indexable operators are strict, so any null RHS value makes the scan
 * condition unsatisfiable.  We also pull out any IS NULL/IS NOT NULL
 * conditions; their effect is reflected into searchNulls/searchNonNulls.
 */
unsafe fn spgPrepareScanKeys(scan: IndexScanDesc) {
    let so: SpGistScanOpaque = (*scan).opaque as SpGistScanOpaque;
    let mut qual_ok: bool;
    let mut haveIsNull: bool;
    let mut haveNotNull: bool;
    let mut nkeys: c_int;
    let mut i: c_int;

    (*so).numberOfOrderBys = (*scan).numberOfOrderBys;
    (*so).orderByData = (*scan).orderByData;

    if (*so).numberOfOrderBys <= 0 {
        (*so).numberOfNonNullOrderBys = 0;
    } else {
        let mut j: c_int = 0;

        /*
         * Remove all NULL keys, but remember their offsets in the original
         * array.
         */
        i = 0;
        while i < (*scan).numberOfOrderBys {
            let skey: ScanKey = (*so).orderByData.add(i as usize);

            if (*skey).sk_flags & SK_ISNULL != 0 {
                *(*so).nonNullOrderByOffsets.add(i as usize) = -1;
            } else {
                if i != j {
                    *(*so).orderByData.add(j as usize) = *skey;
                }

                *(*so).nonNullOrderByOffsets.add(i as usize) = j;
                j += 1;
            }
            i += 1;
        }

        (*so).numberOfNonNullOrderBys = j;
    }

    if (*scan).numberOfKeys <= 0 {
        /* If no quals, whole-index scan is required */
        (*so).searchNulls = true;
        (*so).searchNonNulls = true;
        (*so).numberOfKeys = 0;
        return;
    }

    /* Examine the given quals */
    qual_ok = true;
    haveNotNull = false;
    haveIsNull = haveNotNull;
    nkeys = 0;
    i = 0;
    while i < (*scan).numberOfKeys {
        let skey: ScanKey = (*scan).keyData.add(i as usize);

        if (*skey).sk_flags & SK_SEARCHNULL != 0 {
            haveIsNull = true;
        } else if (*skey).sk_flags & SK_SEARCHNOTNULL != 0 {
            haveNotNull = true;
        } else if (*skey).sk_flags & SK_ISNULL != 0 {
            /* ordinary qual with null argument - unsatisfiable */
            qual_ok = false;
            break;
        } else {
            /* ordinary qual, propagate into so->keyData */
            *(*so).keyData.add(nkeys as usize) = *skey;
            nkeys += 1;
            /* this effectively creates a not-null requirement */
            haveNotNull = true;
        }
        i += 1;
    }

    /* IS NULL in combination with something else is unsatisfiable */
    if haveIsNull && haveNotNull {
        qual_ok = false;
    }

    /* Emit results */
    if qual_ok {
        (*so).searchNulls = haveIsNull;
        (*so).searchNonNulls = haveNotNull;
        (*so).numberOfKeys = nkeys;
    } else {
        (*so).searchNulls = false;
        (*so).searchNonNulls = false;
        (*so).numberOfKeys = 0;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgbeginscan(
    rel: Relation,
    keysz: c_int,
    orderbysz: c_int,
) -> IndexScanDesc {
    let scan: IndexScanDesc;
    let so: SpGistScanOpaque;
    let mut i: c_int;

    scan = RelationGetIndexScan(rel, keysz, orderbysz);

    so = palloc0_object::<SpGistScanOpaqueData>();
    if keysz > 0 {
        (*so).keyData = palloc_array::<ScanKeyData>(keysz as Size);
    } else {
        (*so).keyData = null_mut();
    }
    initSpGistState(&raw mut (*so).state, (*scan).indexRelation);

    (*so).tempCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"SP-GiST search temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    (*so).traversalCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"SP-GiST traversal-value context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Set up reconTupDesc and xs_hitupdesc in case it's an index-only scan,
     * making sure that the key column is shown as being of type attType.
     * (It's rather annoying to do this work when it might be wasted, but for
     * most opclasses we can re-use the index reldesc instead of making one.)
     */
    (*scan).xs_hitupdesc = getSpGistTupleDesc(rel, &raw mut (*so).state.attType);
    (*so).reconTupDesc = (*scan).xs_hitupdesc;

    /* Allocate various arrays needed for order-by scans */
    if (*scan).numberOfOrderBys > 0 {
        /* This will be filled in spgrescan, but allocate the space here */
        (*so).orderByTypes = palloc_array::<Oid>((*scan).numberOfOrderBys as Size);
        (*so).nonNullOrderByOffsets = palloc_array::<c_int>((*scan).numberOfOrderBys as Size);

        /* These arrays have constant contents, so we can fill them now */
        (*so).zeroDistances = palloc_array::<f64>((*scan).numberOfOrderBys as Size);
        (*so).infDistances = palloc_array::<f64>((*scan).numberOfOrderBys as Size);

        i = 0;
        while i < (*scan).numberOfOrderBys {
            *(*so).zeroDistances.add(i as usize) = 0.0;
            *(*so).infDistances.add(i as usize) = get_float8_infinity();
            i += 1;
        }

        (*scan).xs_orderbyvals = palloc0_array::<Datum>((*scan).numberOfOrderBys as Size);
        (*scan).xs_orderbynulls = palloc_array::<bool>((*scan).numberOfOrderBys as Size);
        memset(
            (*scan).xs_orderbynulls as *mut c_void,
            true as c_int,
            size_of::<bool>().wrapping_mul((*scan).numberOfOrderBys as Size),
        );
    }

    fmgr_info_copy(
        &raw mut (*so).innerConsistentFn,
        index_getprocinfo(rel, 1, SPGIST_INNER_CONSISTENT_PROC as uint16),
        CurrentMemoryContext,
    );

    fmgr_info_copy(
        &raw mut (*so).leafConsistentFn,
        index_getprocinfo(rel, 1, SPGIST_LEAF_CONSISTENT_PROC as uint16),
        CurrentMemoryContext,
    );

    (*so).indexCollation = *(*rel).rd_indcollation;

    (*scan).opaque = so as *mut c_void;

    scan
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgrescan(
    scan: IndexScanDesc,
    scankey: ScanKey,
    #[allow(unused_variables)] nscankeys: c_int,
    orderbys: ScanKey,
    #[allow(unused_variables)] norderbys: c_int,
) {
    let so: SpGistScanOpaque = (*scan).opaque as SpGistScanOpaque;

    /* copy scankeys into local storage */
    if !scankey.is_null() && (*scan).numberOfKeys > 0 {
        memcpy(
            (*scan).keyData as *mut c_void,
            scankey as *const c_void,
            ((*scan).numberOfKeys as Size).wrapping_mul(size_of::<ScanKeyData>()),
        );
    }

    /* initialize order-by data if needed */
    if !orderbys.is_null() && (*scan).numberOfOrderBys > 0 {
        let mut i: c_int;

        memcpy(
            (*scan).orderByData as *mut c_void,
            orderbys as *const c_void,
            ((*scan).numberOfOrderBys as Size).wrapping_mul(size_of::<ScanKeyData>()),
        );

        i = 0;
        while i < (*scan).numberOfOrderBys {
            let skey: ScanKey = (*scan).orderByData.add(i as usize);

            /*
             * Look up the datatype returned by the original ordering
             * operator. SP-GiST always uses a float8 for the distance
             * function, but the ordering operator could be anything else.
             *
             * XXX: The distance function is only allowed to be lossy if the
             * ordering operator's result type is float4 or float8.  Otherwise
             * we don't know how to return the distance to the executor.  But
             * we cannot check that here, as we won't know if the distance
             * function is lossy until it returns *recheck = true for the
             * first time.
             */
            *(*so).orderByTypes.add(i as usize) = get_func_rettype((*skey).sk_func.fn_oid);
            i += 1;
        }
    }

    /* preprocess scankeys, set up the representation in *so */
    spgPrepareScanKeys(scan);

    /* set up starting queue entries */
    resetSpGistScanOpaque(so);

    /* count an indexscan for stats */
    pgstat_count_index_scan((*scan).indexRelation);
    if !(*scan).instrument.is_null() {
        (*(*scan).instrument).nsearches = (*(*scan).instrument).nsearches.wrapping_add(1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgendscan(scan: IndexScanDesc) {
    let so: SpGistScanOpaque = (*scan).opaque as SpGistScanOpaque;

    MemoryContextDelete((*so).tempCxt);
    MemoryContextDelete((*so).traversalCxt);

    if !(*so).keyData.is_null() {
        pfree((*so).keyData as *mut c_void);
    }

    if !(*so).state.leafTupDesc.is_null()
        && (*so).state.leafTupDesc != RelationGetDescr((*so).state.index)
    {
        FreeTupleDesc((*so).state.leafTupDesc);
    }

    if !(*so).state.deadTupleStorage.is_null() {
        pfree((*so).state.deadTupleStorage as *mut c_void);
    }

    if (*scan).numberOfOrderBys > 0 {
        pfree((*so).orderByTypes as *mut c_void);
        pfree((*so).nonNullOrderByOffsets as *mut c_void);
        pfree((*so).zeroDistances as *mut c_void);
        pfree((*so).infDistances as *mut c_void);
        pfree((*scan).xs_orderbyvals as *mut c_void);
        pfree((*scan).xs_orderbynulls as *mut c_void);
    }

    pfree(so as *mut c_void);
}

/*
 * Leaf SpGistSearchItem constructor, called in queue context
 */
#[allow(clippy::too_many_arguments)]
unsafe fn spgNewHeapItem(
    so: SpGistScanOpaque,
    level: c_int,
    leafTuple: SpGistLeafTuple,
    leafValue: Datum,
    recheck: bool,
    recheckDistances: bool,
    isnull: bool,
    distances: *mut f64,
) -> *mut SpGistSearchItem {
    let item: *mut SpGistSearchItem = spgAllocSearchItem(so, isnull, distances);

    (*item).level = level;
    (*item).heapPtr = (*leafTuple).heapPtr;

    /*
     * If we need the reconstructed value, copy it to queue cxt out of tmp
     * cxt.  Caution: the leaf_consistent method may not have supplied a value
     * if we didn't ask it to, and mildly-broken methods might supply one of
     * the wrong type.  The correct leafValue type is attType not leafType.
     */
    if (*so).want_itup {
        (*item).value = if isnull {
            0 as Datum
        } else {
            datumCopy(
                leafValue,
                (*so).state.attType.attbyval,
                (*so).state.attType.attlen as c_int,
            )
        };

        /*
         * If we're going to need to reconstruct INCLUDE attributes, store the
         * whole leaf tuple so we can get the INCLUDE attributes out of it.
         */
        if (*(*so).state.leafTupDesc).natts > 1 {
            (*item).leafTuple = palloc(SpGistLeafTupleData::size_raw(leafTuple) as c_int as Size)
                as SpGistLeafTuple;
            memcpy(
                (*item).leafTuple as *mut c_void,
                leafTuple as *const c_void,
                SpGistLeafTupleData::size_raw(leafTuple) as c_int as Size,
            );
        } else {
            (*item).leafTuple = null_mut();
        }
    } else {
        (*item).value = 0 as Datum;
        (*item).leafTuple = null_mut();
    }
    (*item).traversalValue = null_mut();
    (*item).isLeaf = true;
    (*item).recheck = recheck;
    (*item).recheckDistances = recheckDistances;

    item
}

/*
 * Test whether a leaf tuple satisfies all the scan keys
 *
 * *reportedSome is set to true if:
 *		the scan is not ordered AND the item satisfies the scankeys
 */
unsafe fn spgLeafTest(
    so: SpGistScanOpaque,
    item: *mut SpGistSearchItem,
    leafTuple: SpGistLeafTuple,
    isnull: bool,
    reportedSome: *mut bool,
    storeRes: storeRes_func,
) -> bool {
    let leafValue: Datum;
    let distances: *mut f64;
    let result: bool;
    let recheck: bool;
    let recheckDistances: bool;

    if isnull {
        /* Should not have arrived on a nulls page unless nulls are wanted */
        Assert!((*so).searchNulls);
        leafValue = 0 as Datum;
        distances = null_mut();
        recheck = false;
        recheckDistances = false;
        result = true;
    } else {
        /* uninitialized in the C */
        let mut in_: spgLeafConsistentIn = zeroed();
        /* uninitialized in the C */
        let mut out: spgLeafConsistentOut = zeroed();

        /* use temp context for calling leaf_consistent */
        let oldCxt: MemoryContext = MemoryContextSwitchTo((*so).tempCxt);

        in_.scankeys = (*so).keyData;
        in_.nkeys = (*so).numberOfKeys;
        in_.orderbys = (*so).orderByData;
        in_.norderbys = (*so).numberOfNonNullOrderBys;
        Assert!(!(*item).isLeaf); /* else reconstructedValue would be wrong type */
        in_.reconstructedValue = (*item).value;
        in_.traversalValue = (*item).traversalValue;
        in_.level = (*item).level;
        in_.returnData = (*so).want_itup;
        in_.leafDatum = SGLTDATUM(leafTuple, &raw const (*so).state);

        out.leafValue = 0 as Datum;
        out.recheck = false;
        out.distances = null_mut();
        out.recheckDistances = false;

        result = DatumGetBool(FunctionCall2Coll(
            &raw mut (*so).leafConsistentFn,
            (*so).indexCollation,
            PointerGetDatum(&raw mut in_),
            PointerGetDatum(&raw mut out),
        ));
        recheck = out.recheck;
        recheckDistances = out.recheckDistances;
        leafValue = out.leafValue;
        distances = out.distances;

        MemoryContextSwitchTo(oldCxt);
    }

    if result {
        /* item passes the scankeys */
        if (*so).numberOfNonNullOrderBys > 0 {
            /* the scan is ordered -> add the item to the queue */
            let oldCxt: MemoryContext = MemoryContextSwitchTo((*so).traversalCxt);
            let heapItem: *mut SpGistSearchItem = spgNewHeapItem(
                so,
                (*item).level,
                leafTuple,
                leafValue,
                recheck,
                recheckDistances,
                isnull,
                distances,
            );

            spgAddSearchItemToQueue(so, heapItem);

            MemoryContextSwitchTo(oldCxt);
        } else {
            /* non-ordered scan, so report the item right away */
            Assert!(!recheckDistances);
            storeRes(
                so,
                &raw mut (*leafTuple).heapPtr,
                leafValue,
                isnull,
                leafTuple,
                recheck,
                false,
                null_mut(),
            );
            *reportedSome = true;
        }
    }

    result
}

/* A bundle initializer for inner_consistent methods */
unsafe fn spgInitInnerConsistentIn(
    in_: *mut spgInnerConsistentIn,
    so: SpGistScanOpaque,
    item: *mut SpGistSearchItem,
    innerTuple: SpGistInnerTuple,
) {
    (*in_).scankeys = (*so).keyData;
    (*in_).orderbys = (*so).orderByData;
    (*in_).nkeys = (*so).numberOfKeys;
    (*in_).norderbys = (*so).numberOfNonNullOrderBys;
    Assert!(!(*item).isLeaf); /* else reconstructedValue would be wrong type */
    (*in_).reconstructedValue = (*item).value;
    (*in_).traversalMemoryContext = (*so).traversalCxt;
    (*in_).traversalValue = (*item).traversalValue;
    (*in_).level = (*item).level;
    (*in_).returnData = (*so).want_itup;
    (*in_).allTheSame = SpGistInnerTupleData::allTheSame_raw(innerTuple) != 0;
    (*in_).hasPrefix = SpGistInnerTupleData::prefixSize_raw(innerTuple) as c_int > 0;
    (*in_).prefixDatum = SGITDATUM(innerTuple, &raw const (*so).state);
    (*in_).nNodes = SGITNNODES(innerTuple);
    (*in_).nodeLabels = spgExtractNodeLabels(&raw mut (*so).state, innerTuple);
}

unsafe fn spgMakeInnerItem(
    so: SpGistScanOpaque,
    parentItem: *mut SpGistSearchItem,
    tuple: SpGistNodeTuple,
    out: *mut spgInnerConsistentOut,
    i: c_int,
    isnull: bool,
    distances: *mut f64,
) -> *mut SpGistSearchItem {
    let item: *mut SpGistSearchItem = spgAllocSearchItem(so, isnull, distances);

    (*item).heapPtr = (*tuple).t_tid;
    (*item).level = if !(*out).levelAdds.is_null() {
        (*parentItem)
            .level
            .wrapping_add(*(*out).levelAdds.add(i as usize))
    } else {
        (*parentItem).level
    };

    /* Must copy value out of temp context */
    /* (recall that reconstructed values are of type leafType) */
    (*item).value = if !(*out).reconstructedValues.is_null() {
        datumCopy(
            *(*out).reconstructedValues.add(i as usize),
            (*so).state.attLeafType.attbyval,
            (*so).state.attLeafType.attlen as c_int,
        )
    } else {
        0 as Datum
    };

    (*item).leafTuple = null_mut();

    /*
     * Elements of out.traversalValues should be allocated in
     * in.traversalMemoryContext, which is actually a long lived context of
     * index scan.
     */
    (*item).traversalValue = if !(*out).traversalValues.is_null() {
        *(*out).traversalValues.add(i as usize)
    } else {
        null_mut()
    };

    (*item).isLeaf = false;
    (*item).recheck = false;
    (*item).recheckDistances = false;

    item
}

unsafe fn spgInnerTest(
    so: SpGistScanOpaque,
    item: *mut SpGistSearchItem,
    innerTuple: SpGistInnerTuple,
    isnull: bool,
) {
    pg_func!(spgInnerTest);
    let oldCxt: MemoryContext = MemoryContextSwitchTo((*so).tempCxt);
    /* uninitialized in the C (memset to zero below) */
    let mut out: spgInnerConsistentOut = zeroed();
    let nNodes: c_int = SGITNNODES(innerTuple);
    let mut i: c_int;

    memset(
        (&raw mut out) as *mut c_void,
        0,
        size_of::<spgInnerConsistentOut>(),
    );

    if !isnull {
        /* uninitialized in the C */
        let mut in_: spgInnerConsistentIn = zeroed();

        spgInitInnerConsistentIn(&raw mut in_, so, item, innerTuple);

        /* use user-defined inner consistent method */
        FunctionCall2Coll(
            &raw mut (*so).innerConsistentFn,
            (*so).indexCollation,
            PointerGetDatum(&raw mut in_),
            PointerGetDatum(&raw mut out),
        );
    } else {
        /* force all children to be visited */
        out.nNodes = nNodes;
        out.nodeNumbers = palloc_array::<c_int>(nNodes as Size);
        i = 0;
        while i < nNodes {
            *out.nodeNumbers.add(i as usize) = i;
            i += 1;
        }
    }

    /* If allTheSame, they should all or none of them match */
    if SpGistInnerTupleData::allTheSame_raw(innerTuple) != 0
        && out.nNodes != 0
        && out.nNodes != nNodes
    {
        elog!(
            ERROR,
            "inconsistent inner_consistent results for allTheSame inner tuple"
        );
    }

    if out.nNodes != 0 {
        /* collect node pointers */
        let mut node: SpGistNodeTuple;
        let nodes: *mut SpGistNodeTuple = palloc_array::<SpGistNodeTuple>(nNodes as Size);

        /* SGITITERATE(innerTuple, i, node) */
        i = 0;
        node = SGITNODEPTR(innerTuple);
        while i < SGITNNODES(innerTuple) {
            *nodes.add(i as usize) = node;
            i += 1;
            node = SGITNEXTNODE(node);
        }

        MemoryContextSwitchTo((*so).traversalCxt);

        i = 0;
        while i < out.nNodes {
            let nodeN: c_int = *out.nodeNumbers.add(i as usize);
            let innerItem: *mut SpGistSearchItem;
            let distances: *mut f64;

            Assert!(nodeN >= 0 && nodeN < nNodes);

            node = *nodes.add(nodeN as usize);

            if !ItemPointerIsValid(&raw const (*node).t_tid) {
                i += 1;
                continue;
            }

            /*
             * Use infinity distances if innerConsistentFn() failed to return
             * them or if is a NULL item (their distances are really unused).
             */
            distances = if !out.distances.is_null() {
                *out.distances.add(i as usize)
            } else {
                (*so).infDistances
            };

            innerItem = spgMakeInnerItem(so, item, node, &raw mut out, i, isnull, distances);

            spgAddSearchItemToQueue(so, innerItem);
            i += 1;
        }
    }

    MemoryContextSwitchTo(oldCxt);
}

/* Returns a next item in an (ordered) scan or null if the index is exhausted */
unsafe fn spgGetNextQueueItem(so: SpGistScanOpaque) -> *mut SpGistSearchItem {
    if pairingheap_is_empty((*so).scanQueue) {
        return null_mut(); /* Done when both heaps are empty */
    }

    /* Return item; caller is responsible to pfree it */
    pairingheap_remove_first((*so).scanQueue) as *mut SpGistSearchItem
}

/*
 * enum SpGistSpecialOffsetNumbers
 * {
 *	SpGistBreakOffsetNumber = InvalidOffsetNumber,
 *	SpGistRedirectOffsetNumber = MaxOffsetNumber + 1,
 *	SpGistErrorOffsetNumber = MaxOffsetNumber + 2,
 * };
 *
 * The enumerators are ints.
 */
const SpGistBreakOffsetNumber: c_int = InvalidOffsetNumber as c_int;
const SpGistRedirectOffsetNumber: c_int = MaxOffsetNumber as c_int + 1;
const SpGistErrorOffsetNumber: c_int = MaxOffsetNumber as c_int + 2;

#[allow(clippy::too_many_arguments)]
unsafe fn spgTestLeafTuple(
    so: SpGistScanOpaque,
    item: *mut SpGistSearchItem,
    page: Page,
    offset: OffsetNumber,
    isnull: bool,
    isroot: bool,
    reportedSome: *mut bool,
    storeRes: storeRes_func,
) -> OffsetNumber {
    pg_func!(spgTestLeafTuple);
    let leafTuple: SpGistLeafTuple =
        PageGetItem(page, PageGetItemId(page, offset)) as SpGistLeafTuple;

    if SpGistLeafTupleData::tupstate_raw(leafTuple) as c_int != SPGIST_LIVE {
        if !isroot {
            /* all tuples on root should be live */
            if SpGistLeafTupleData::tupstate_raw(leafTuple) as c_int == SPGIST_REDIRECT {
                /* redirection tuple should be first in chain */
                Assert!(offset == ItemPointerGetOffsetNumber(&raw const (*item).heapPtr));
                /* transfer attention to redirect point */
                (*item).heapPtr = (*(leafTuple as SpGistDeadTuple)).pointer;
                Assert!(
                    ItemPointerGetBlockNumber(&raw const (*item).heapPtr)
                        != SPGIST_METAPAGE_BLKNO as BlockNumber
                );
                return SpGistRedirectOffsetNumber as OffsetNumber;
            }

            if SpGistLeafTupleData::tupstate_raw(leafTuple) as c_int == SPGIST_DEAD {
                /* dead tuple should be first in chain */
                Assert!(offset == ItemPointerGetOffsetNumber(&raw const (*item).heapPtr));
                /* No live entries on this page */
                Assert!(SGLT_GET_NEXTOFFSET(leafTuple) == InvalidOffsetNumber as c_int);
                return SpGistBreakOffsetNumber as OffsetNumber;
            }
        }

        /* We should not arrive at a placeholder */
        elog!(
            ERROR,
            "unexpected SPGiST tuple state: %d",
            SpGistLeafTupleData::tupstate_raw(leafTuple) as c_int
        );
        #[allow(unreachable_code)]
        return SpGistErrorOffsetNumber as OffsetNumber;
    }

    Assert!(ItemPointerIsValid(&raw const (*leafTuple).heapPtr));

    spgLeafTest(so, item, leafTuple, isnull, reportedSome, storeRes);

    SGLT_GET_NEXTOFFSET(leafTuple) as OffsetNumber
}

/*
 * Walk the tree and report all tuples passing the scan quals to the storeRes
 * subroutine.
 *
 * If scanWholeIndex is true, we'll do just that.  If not, we'll stop at the
 * next page boundary once we have reported at least one tuple.
 */
unsafe fn spgWalk(
    index: Relation,
    so: SpGistScanOpaque,
    scanWholeIndex: bool,
    storeRes: storeRes_func,
) {
    pg_func!(spgWalk);
    let mut buffer: Buffer = InvalidBuffer;
    let mut reportedSome: bool = false;

    while scanWholeIndex || !reportedSome {
        let item: *mut SpGistSearchItem = spgGetNextQueueItem(so);

        if item.is_null() {
            break; /* No more items in queue -> done */
        }

        'redirect: loop {
            /* Check for interrupts, just in case of infinite loop */
            CHECK_FOR_INTERRUPTS();

            if (*item).isLeaf {
                /* We store heap items in the queue only in case of ordered search */
                Assert!((*so).numberOfNonNullOrderBys > 0);
                storeRes(
                    so,
                    &raw mut (*item).heapPtr,
                    (*item).value,
                    (*item).isNull,
                    (*item).leafTuple,
                    (*item).recheck,
                    (*item).recheckDistances,
                    item_distances(item),
                );
                reportedSome = true;
            } else {
                let blkno: BlockNumber = ItemPointerGetBlockNumber(&raw const (*item).heapPtr);
                let mut offset: OffsetNumber =
                    ItemPointerGetOffsetNumber(&raw const (*item).heapPtr);
                let page: Page;
                let isnull: bool;

                if buffer == InvalidBuffer {
                    buffer = ReadBuffer(index, blkno);
                    LockBuffer(buffer, BUFFER_LOCK_SHARE);
                } else if blkno != BufferGetBlockNumber(buffer) {
                    UnlockReleaseBuffer(buffer);
                    buffer = ReadBuffer(index, blkno);
                    LockBuffer(buffer, BUFFER_LOCK_SHARE);
                }

                /* else new pointer points to the same page, no work needed */

                page = BufferGetPage(buffer);

                isnull = SpGistPageStoresNulls(page) != 0;

                if SpGistPageIsLeaf(page) != 0 {
                    /* Page is a leaf - that is, all its tuples are heap items */
                    let max: OffsetNumber = PageGetMaxOffsetNumber(page);

                    if SpGistBlockIsRoot(blkno) {
                        /* When root is a leaf, examine all its tuples */
                        offset = FirstOffsetNumber;
                        while offset <= max {
                            let _ = spgTestLeafTuple(
                                so,
                                item,
                                page,
                                offset,
                                isnull,
                                true,
                                &raw mut reportedSome,
                                storeRes,
                            );
                            offset += 1;
                        }
                    } else {
                        /* Normal case: just examine the chain we arrived at */
                        while offset != InvalidOffsetNumber {
                            Assert!(offset >= FirstOffsetNumber && offset <= max);
                            offset = spgTestLeafTuple(
                                so,
                                item,
                                page,
                                offset,
                                isnull,
                                false,
                                &raw mut reportedSome,
                                storeRes,
                            );
                            if offset as c_int == SpGistRedirectOffsetNumber {
                                continue 'redirect;
                            }
                        }
                    }
                } else {
                    /* page is inner */
                    let innerTuple: SpGistInnerTuple =
                        PageGetItem(page, PageGetItemId(page, offset)) as SpGistInnerTuple;

                    if SpGistInnerTupleData::tupstate_raw(innerTuple) as c_int != SPGIST_LIVE {
                        if SpGistInnerTupleData::tupstate_raw(innerTuple) as c_int
                            == SPGIST_REDIRECT
                        {
                            /* transfer attention to redirect point */
                            (*item).heapPtr = (*(innerTuple as SpGistDeadTuple)).pointer;
                            Assert!(
                                ItemPointerGetBlockNumber(&raw const (*item).heapPtr)
                                    != SPGIST_METAPAGE_BLKNO as BlockNumber
                            );
                            continue 'redirect;
                        }
                        elog!(
                            ERROR,
                            "unexpected SPGiST tuple state: %d",
                            SpGistInnerTupleData::tupstate_raw(innerTuple) as c_int
                        );
                    }

                    spgInnerTest(so, item, innerTuple, isnull);
                }
            }
            break 'redirect;
        }

        /* done with this scan item */
        spgFreeSearchItem(so, item);
        /* clear temp context before proceeding to the next one */
        MemoryContextReset((*so).tempCxt);
    }

    if buffer != InvalidBuffer {
        UnlockReleaseBuffer(buffer);
    }
}

/* storeRes subroutine for getbitmap case */
unsafe extern "C" fn storeBitmap(
    so: SpGistScanOpaque,
    heapPtr: ItemPointer,
    #[allow(unused_variables)] leafValue: Datum,
    #[allow(unused_variables)] isnull: bool,
    #[allow(unused_variables)] leafTuple: SpGistLeafTuple,
    recheck: bool,
    recheckDistances: bool,
    distances: *mut f64,
) {
    Assert!(!recheckDistances && distances.is_null());
    tbm_add_tuples((*so).tbm, heapPtr, 1, recheck);
    (*so).ntids = (*so).ntids.wrapping_add(1);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spggetbitmap(scan: IndexScanDesc, tbm: *mut TIDBitmap) -> int64 {
    let so: SpGistScanOpaque = (*scan).opaque as SpGistScanOpaque;

    /* Copy want_itup to *so so we don't need to pass it around separately */
    (*so).want_itup = false;

    (*so).tbm = tbm;
    (*so).ntids = 0;

    spgWalk((*scan).indexRelation, so, true, storeBitmap);

    (*so).ntids
}

/* storeRes subroutine for gettuple case */
unsafe extern "C" fn storeGettuple(
    so: SpGistScanOpaque,
    heapPtr: ItemPointer,
    leafValue: Datum,
    isnull: bool,
    leafTuple: SpGistLeafTuple,
    recheck: bool,
    recheckDistances: bool,
    nonNullDistances: *mut f64,
) {
    let nPtrs: usize = (*so).nPtrs as usize;

    Assert!((*so).nPtrs < MaxIndexTuplesPerPage);
    *(&raw mut (*so).heapPtrs)
        .cast::<ItemPointerData>()
        .add(nPtrs) = *heapPtr;
    *(&raw mut (*so).recheck).cast::<bool>().add(nPtrs) = recheck;
    *(&raw mut (*so).recheckDistances).cast::<bool>().add(nPtrs) = recheckDistances;

    if (*so).numberOfOrderBys > 0 {
        if isnull || (*so).numberOfNonNullOrderBys <= 0 {
            *(&raw mut (*so).distances)
                .cast::<*mut IndexOrderByDistance>()
                .add(nPtrs) = null_mut();
        } else {
            let distances: *mut IndexOrderByDistance =
                palloc_array::<IndexOrderByDistance>((*so).numberOfOrderBys as Size);
            let mut i: c_int;

            i = 0;
            while i < (*so).numberOfOrderBys {
                let offset: c_int = *(*so).nonNullOrderByOffsets.add(i as usize);

                if offset >= 0 {
                    /* Copy non-NULL distance value */
                    (*distances.add(i as usize)).value = *nonNullDistances.add(offset as usize);
                    (*distances.add(i as usize)).isnull = false;
                } else {
                    /* Set distance's NULL flag. */
                    (*distances.add(i as usize)).value = 0.0;
                    (*distances.add(i as usize)).isnull = true;
                }
                i += 1;
            }

            *(&raw mut (*so).distances)
                .cast::<*mut IndexOrderByDistance>()
                .add(nPtrs) = distances;
        }
    }

    if (*so).want_itup {
        /*
         * Reconstruct index data.  We have to copy the datum out of the temp
         * context anyway, so we may as well create the tuple here.
         */
        /* uninitialized in the C */
        let mut leafDatums: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
        /* uninitialized in the C */
        let mut leafIsnulls: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];

        /* We only need to deform the old tuple if it has INCLUDE attributes */
        if (*(*so).state.leafTupDesc).natts > 1 {
            spgDeformLeafTuple(
                leafTuple,
                (*so).state.leafTupDesc,
                leafDatums.as_mut_ptr(),
                leafIsnulls.as_mut_ptr(),
                isnull,
            );
        }

        leafDatums[spgKeyColumn as usize] = leafValue;
        leafIsnulls[spgKeyColumn as usize] = isnull;

        *(&raw mut (*so).reconTups).cast::<HeapTuple>().add(nPtrs) = heap_form_tuple(
            (*so).reconTupDesc,
            leafDatums.as_ptr(),
            leafIsnulls.as_ptr(),
        );
    }
    (*so).nPtrs += 1;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spggettuple(scan: IndexScanDesc, dir: ScanDirection) -> bool {
    pg_func!(spggettuple);
    let so: SpGistScanOpaque = (*scan).opaque as SpGistScanOpaque;

    if dir != ForwardScanDirection {
        elog!(ERROR, "SP-GiST only supports forward scan direction");
    }

    /* Copy want_itup to *so so we don't need to pass it around separately */
    (*so).want_itup = (*scan).xs_want_itup;

    loop {
        if (*so).iPtr < (*so).nPtrs {
            let iPtr: usize = (*so).iPtr as usize;

            /* continuing to return reported tuples */
            (*scan).xs_heaptid = *(&raw const (*so).heapPtrs)
                .cast::<ItemPointerData>()
                .add(iPtr);
            (*scan).xs_recheck = *(&raw const (*so).recheck).cast::<bool>().add(iPtr);
            (*scan).xs_hitup = *(&raw const (*so).reconTups).cast::<HeapTuple>().add(iPtr);

            if (*so).numberOfOrderBys > 0 {
                index_store_float8_orderby_distances(
                    scan,
                    (*so).orderByTypes,
                    *(&raw const (*so).distances)
                        .cast::<*mut IndexOrderByDistance>()
                        .add(iPtr),
                    *(&raw const (*so).recheckDistances).cast::<bool>().add(iPtr),
                );
            }
            (*so).iPtr += 1;
            return true;
        }

        if (*so).numberOfOrderBys > 0 {
            /* Must pfree distances to avoid memory leak */
            let mut i: c_int;

            i = 0;
            while i < (*so).nPtrs {
                let d: *mut IndexOrderByDistance = *(&raw mut (*so).distances)
                    .cast::<*mut IndexOrderByDistance>()
                    .add(i as usize);

                if !d.is_null() {
                    pfree(d as *mut c_void);
                }
                i += 1;
            }
        }

        if (*so).want_itup {
            /* Must pfree reconstructed tuples to avoid memory leak */
            let mut i: c_int;

            i = 0;
            while i < (*so).nPtrs {
                pfree(
                    *(&raw mut (*so).reconTups)
                        .cast::<HeapTuple>()
                        .add(i as usize) as *mut c_void,
                );
                i += 1;
            }
        }
        (*so).nPtrs = 0;
        (*so).iPtr = 0;

        spgWalk((*scan).indexRelation, so, false, storeGettuple);

        if (*so).nPtrs == 0 {
            break; /* must have completed scan */
        }
    }

    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgcanreturn(index: Relation, attno: c_int) -> bool {
    let cache: *mut SpGistCache;

    /* INCLUDE attributes can always be fetched for index-only scans */
    if attno > 1 {
        return true;
    }

    /* We can do it if the opclass config function says so */
    cache = spgGetCache(index);

    (*cache).config.canReturnData
}
