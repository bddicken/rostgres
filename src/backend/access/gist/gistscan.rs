/*-------------------------------------------------------------------------
 *
 * gistscan.rs
 *	  routines to manage scans on GiST index relations
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/gist/gistscan.rs
 *
 * Ported from gistscan.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(gistbeginscan(_, _, _));
pg_check_decl!(gistrescan(_, _, _, _, _));
pg_check_decl!(gistendscan(_));

/* &item->distances[i], through the flexible array member */
#[inline(always)]
unsafe fn distance_at(item: *const GISTSearchItem, i: c_int) -> *const IndexOrderByDistance {
    (&raw const (*item).distances)
        .cast::<IndexOrderByDistance>()
        .offset(i as isize)
}

/*
 * Pairing heap comparison function for the GISTSearchItem queue
 */
unsafe extern "C" fn pairingheap_GISTSearchItem_cmp(
    a: *const pairingheap_node,
    b: *const pairingheap_node,
    arg: *mut c_void,
) -> c_int {
    let sa: *const GISTSearchItem = a as *const GISTSearchItem;
    let sb: *const GISTSearchItem = b as *const GISTSearchItem;
    let scan: IndexScanDesc = arg as IndexScanDesc;
    let mut i: c_int;

    /* Order according to distance comparison */
    i = 0;
    while i < (*scan).numberOfOrderBys {
        if (*distance_at(sa, i)).isnull {
            if !(*distance_at(sb, i)).isnull {
                return -1;
            }
        } else if (*distance_at(sb, i)).isnull {
            return 1;
        } else {
            /* float8_cmp_internal returns -1, 0 or 1, so the negation cannot overflow */
            let cmp: c_int =
                -float8_cmp_internal((*distance_at(sa, i)).value, (*distance_at(sb, i)).value);

            if cmp != 0 {
                return cmp;
            }
        }
        i += 1;
    }

    /* Heap items go before inner pages, to ensure a depth-first search */
    if GISTSearchItemIsHeap(sa) && !GISTSearchItemIsHeap(sb) {
        return 1;
    }
    if !GISTSearchItemIsHeap(sa) && GISTSearchItemIsHeap(sb) {
        return -1;
    }

    0
}

/*
 * Index AM API functions for scanning GiST indexes
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistbeginscan(
    r: Relation,
    nkeys: c_int,
    norderbys: c_int,
) -> IndexScanDesc {
    let scan: IndexScanDesc;
    let giststate: *mut GISTSTATE;
    let so: GISTScanOpaque;
    let oldCxt: MemoryContext;

    scan = RelationGetIndexScan(r, nkeys, norderbys);

    /* First, set up a GISTSTATE with a scan-lifespan memory context */
    giststate = initGISTstate((*scan).indexRelation);

    /*
     * Everything made below is in the scanCxt, or is a child of the scanCxt,
     * so it'll all go away automatically in gistendscan.
     */
    oldCxt = MemoryContextSwitchTo((*giststate).scanCxt);

    /* initialize opaque data */
    so = palloc0_object::<GISTScanOpaqueData>();
    (*so).giststate = giststate;
    (*giststate).tempCxt = createTempGistContext();
    (*so).queue = null_mut();
    (*so).queueCxt = (*giststate).scanCxt; /* see gistrescan */

    /* workspaces with size dependent on numberOfOrderBys: */
    /* size_t * int: numberOfOrderBys is converted to size_t */
    (*so).distances =
        palloc(size_of::<IndexOrderByDistance>().wrapping_mul((*scan).numberOfOrderBys as Size))
            as *mut IndexOrderByDistance;
    (*so).qual_ok = true; /* in case there are zero keys */
    if (*scan).numberOfOrderBys > 0 {
        (*scan).xs_orderbyvals = palloc0_array::<Datum>((*scan).numberOfOrderBys as Size);
        (*scan).xs_orderbynulls = palloc_array::<bool>((*scan).numberOfOrderBys as Size);
        memset(
            (*scan).xs_orderbynulls as *mut c_void,
            true as c_int,
            size_of::<bool>().wrapping_mul((*scan).numberOfOrderBys as Size),
        );
    }

    (*so).killedItems = null_mut(); /* until needed */
    (*so).numKilled = 0;
    (*so).curBlkno = InvalidBlockNumber;
    (*so).curPageLSN = InvalidXLogRecPtr as XLogRecPtr;

    (*scan).opaque = so as *mut c_void;

    /*
     * All fields required for index-only scans are initialized in gistrescan,
     * as we don't know yet if we're doing an index-only scan or not.
     */

    MemoryContextSwitchTo(oldCxt);

    scan
}

#[unsafe(no_mangle)]
#[allow(unused_variables)] /* nkeys and norderbys, as in the C */
pub unsafe extern "C" fn gistrescan(
    scan: IndexScanDesc,
    key: ScanKey,
    nkeys: c_int,
    orderbys: ScanKey,
    norderbys: c_int,
) {
    pg_func!(gistrescan);
    /* nkeys and norderbys arguments are ignored */
    let so: GISTScanOpaque = (*scan).opaque as GISTScanOpaque;
    let first_time: bool;
    let mut i: c_int;
    let oldCxt: MemoryContext;

    /* invalidate any killed items still pending */
    (*so).numKilled = 0;

    /* rescan an existing indexscan --- reset state */
    (*so).curBlkno = InvalidBlockNumber;
    (*so).curPageLSN = InvalidXLogRecPtr as XLogRecPtr;

    /*
     * The first time through, we create the search queue in the scanCxt.
     * Subsequent times through, we create the queue in a separate queueCxt,
     * which is created on the second call and reset on later calls.  Thus, in
     * the common case where a scan is only rescan'd once, we just put the
     * queue in scanCxt and don't pay the overhead of making a second memory
     * context.  If we do rescan more than once, the first queue is just left
     * for dead until end of scan; this small wastage seems worth the savings
     * in the common case.
     */
    if (*so).queue.is_null() {
        /* first time through */
        Assert!((*so).queueCxt == (*(*so).giststate).scanCxt);
        first_time = true;
    } else if (*so).queueCxt == (*(*so).giststate).scanCxt {
        /* second time through */
        (*so).queueCxt = AllocSetContextCreate(
            (*(*so).giststate).scanCxt,
            c"GiST queue context",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        first_time = false;
    } else {
        /* third or later time through */
        MemoryContextReset((*so).queueCxt);
        first_time = false;
    }

    /*
     * If we're doing an index-only scan, on the first call, also initialize a
     * tuple descriptor to represent the returned index tuples and create a
     * memory context to hold them during the scan.
     */
    if (*scan).xs_want_itup && (*scan).xs_hitupdesc.is_null() {
        let natts: c_int;
        let nkeyatts: c_int;
        let mut attno: c_int;

        /*
         * The storage type of the index can be different from the original
         * datatype being indexed, so we cannot just grab the index's tuple
         * descriptor. Instead, construct a descriptor with the original data
         * types.
         */
        natts = RelationGetNumberOfAttributes((*scan).indexRelation) as c_int;
        nkeyatts = IndexRelationGetNumberOfKeyAttributes((*scan).indexRelation) as c_int;
        (*(*so).giststate).fetchTupdesc = CreateTemplateTupleDesc(natts);
        /* attno runs from 1 to the number of attributes */
        attno = 1;
        while attno <= nkeyatts {
            TupleDescInitEntry(
                (*(*so).giststate).fetchTupdesc,
                attno as AttrNumber,
                null_mut(),
                *(*(*scan).indexRelation)
                    .rd_opcintype
                    .offset((attno - 1) as isize),
                -1,
                0,
            );
            attno += 1;
        }

        while attno <= natts {
            /* taking opcintype from giststate->tupdesc */
            TupleDescInitEntry(
                (*(*so).giststate).fetchTupdesc,
                attno as AttrNumber,
                null_mut(),
                (*TupleDescAttr((*(*so).giststate).leafTupdesc, attno - 1)).atttypid,
                -1,
                0,
            );
            attno += 1;
        }
        TupleDescFinalize((*(*so).giststate).fetchTupdesc);
        (*scan).xs_hitupdesc = (*(*so).giststate).fetchTupdesc;

        /* Also create a memory context that will hold the returned tuples */
        (*so).pageDataCxt = AllocSetContextCreate(
            (*(*so).giststate).scanCxt,
            c"GiST page data context",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    /* create new, empty pairing heap for search queue */
    oldCxt = MemoryContextSwitchTo((*so).queueCxt);
    (*so).queue = pairingheap_allocate(Some(pairingheap_GISTSearchItem_cmp), scan as *mut c_void);
    MemoryContextSwitchTo(oldCxt);

    (*so).firstCall = true;

    /* Update scan key, if a new one is given */
    if !key.is_null() && (*scan).numberOfKeys > 0 {
        let mut fn_extras: *mut *mut c_void = null_mut();

        /*
         * If this isn't the first time through, preserve the fn_extra
         * pointers, so that if the consistentFns are using them to cache
         * data, that data is not leaked across a rescan.
         */
        if !first_time {
            /* int * size_t: numberOfKeys is converted to size_t */
            fn_extras =
                palloc(((*scan).numberOfKeys as Size).wrapping_mul(size_of::<*mut c_void>()))
                    as *mut *mut c_void;
            i = 0;
            while i < (*scan).numberOfKeys {
                *fn_extras.offset(i as isize) =
                    (*(*scan).keyData.offset(i as isize)).sk_func.fn_extra;
                i += 1;
            }
        }

        memcpy(
            (*scan).keyData as *mut c_void,
            key as *const c_void,
            ((*scan).numberOfKeys as Size).wrapping_mul(size_of::<ScanKeyData>()),
        );

        /*
         * Modify the scan key so that the Consistent method is called for all
         * comparisons. The original operator is passed to the Consistent
         * function in the form of its strategy number, which is available
         * from the sk_strategy field, and its subtype from the sk_subtype
         * field.
         *
         * Next, if any of keys is a NULL and that key is not marked with
         * SK_SEARCHNULL/SK_SEARCHNOTNULL then nothing can be found (ie, we
         * assume all indexable operators are strict).
         */
        (*so).qual_ok = true;

        i = 0;
        while i < (*scan).numberOfKeys {
            let skey: ScanKey = (*scan).keyData.offset(i as isize);

            /*
             * Copy consistent support function to ScanKey structure instead
             * of function implementing filtering operator.
             */
            fmgr_info_copy(
                &raw mut (*skey).sk_func,
                (&raw mut (*(*so).giststate).consistentFn)
                    .cast::<FmgrInfo>()
                    .offset(((*skey).sk_attno as c_int - 1) as isize),
                (*(*so).giststate).scanCxt,
            );

            /* Restore prior fn_extra pointers, if not first time */
            if !first_time {
                (*skey).sk_func.fn_extra = *fn_extras.offset(i as isize);
            }

            if (*skey).sk_flags & SK_ISNULL as c_int != 0 {
                if (*skey).sk_flags & (SK_SEARCHNULL | SK_SEARCHNOTNULL) as c_int == 0 {
                    (*so).qual_ok = false;
                }
            }
            i += 1;
        }

        if !first_time {
            pfree(fn_extras as *mut c_void);
        }
    }

    /* Update order-by key, if a new one is given */
    if !orderbys.is_null() && (*scan).numberOfOrderBys > 0 {
        let mut fn_extras: *mut *mut c_void = null_mut();

        /* As above, preserve fn_extra if not first time through */
        if !first_time {
            fn_extras =
                palloc(((*scan).numberOfOrderBys as Size).wrapping_mul(size_of::<*mut c_void>()))
                    as *mut *mut c_void;
            i = 0;
            while i < (*scan).numberOfOrderBys {
                *fn_extras.offset(i as isize) =
                    (*(*scan).orderByData.offset(i as isize)).sk_func.fn_extra;
                i += 1;
            }
        }

        memcpy(
            (*scan).orderByData as *mut c_void,
            orderbys as *const c_void,
            ((*scan).numberOfOrderBys as Size).wrapping_mul(size_of::<ScanKeyData>()),
        );

        (*so).orderByTypes =
            palloc(((*scan).numberOfOrderBys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;

        /*
         * Modify the order-by key so that the Distance method is called for
         * all comparisons. The original operator is passed to the Distance
         * function in the form of its strategy number, which is available
         * from the sk_strategy field, and its subtype from the sk_subtype
         * field.
         */
        i = 0;
        while i < (*scan).numberOfOrderBys {
            let skey: ScanKey = (*scan).orderByData.offset(i as isize);
            let finfo: *mut FmgrInfo = (&raw mut (*(*so).giststate).distanceFn)
                .cast::<FmgrInfo>()
                .offset(((*skey).sk_attno as c_int - 1) as isize);

            /* Check we actually have a distance function ... */
            if !OidIsValid((*finfo).fn_oid) {
                elog!(
                    ERROR,
                    "missing support function %d for attribute %d of index \"%s\"",
                    GIST_DISTANCE_PROC as c_int,
                    (*skey).sk_attno as c_int,
                    RelationGetRelationName((*scan).indexRelation)
                );
            }

            /*
             * Look up the datatype returned by the original ordering
             * operator. GiST always uses a float8 for the distance function,
             * but the ordering operator could be anything else.
             *
             * XXX: The distance function is only allowed to be lossy if the
             * ordering operator's result type is float4 or float8.  Otherwise
             * we don't know how to return the distance to the executor.  But
             * we cannot check that here, as we won't know if the distance
             * function is lossy until it returns *recheck = true for the
             * first time.
             */
            *(*so).orderByTypes.offset(i as isize) = get_func_rettype((*skey).sk_func.fn_oid);

            /*
             * Copy distance support function to ScanKey structure instead of
             * function implementing ordering operator.
             */
            fmgr_info_copy(&raw mut (*skey).sk_func, finfo, (*(*so).giststate).scanCxt);

            /* Restore prior fn_extra pointers, if not first time */
            if !first_time {
                (*skey).sk_func.fn_extra = *fn_extras.offset(i as isize);
            }
            i += 1;
        }

        if !first_time {
            pfree(fn_extras as *mut c_void);
        }
    }

    /* any previous xs_hitup will have been pfree'd in context resets above */
    (*scan).xs_hitup = null_mut();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistendscan(scan: IndexScanDesc) {
    let so: GISTScanOpaque = (*scan).opaque as GISTScanOpaque;

    /* invalidate any killed items still pending */
    (*so).numKilled = 0;

    /*
     * freeGISTstate is enough to clean up everything made by gistbeginscan,
     * as well as the queueCxt if there is a separate context for it.
     */
    freeGISTstate((*so).giststate);
}
