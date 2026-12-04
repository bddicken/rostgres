/*-------------------------------------------------------------------------
 *
 * nbtree.rs
 *	  Implementation of Lehman and Yao's btree management algorithm for
 *	  Postgres.
 *
 * NOTES
 *	  This file contains only the public interface routines.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/nbtree/nbtree.rs
 *
 * Ported from nbtree.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(bthandler(_));
pg_check_decl!(btbuildempty(_));
pg_check_decl!(btinsert(_, _, _, _, _, _, _, _));
pg_check_decl!(btgettuple(_, _));
pg_check_decl!(btgetbitmap(_, _));
pg_check_decl!(btbeginscan(_, _, _));
pg_check_decl!(btrescan(_, _, _, _, _));
pg_check_decl!(btendscan(_));
pg_check_decl!(btmarkpos(_));
pg_check_decl!(btrestrpos(_));
pg_check_decl!(btestimateparallelscan(_, _, _));
pg_check_decl!(btinitparallelscan(_));
pg_check_decl!(btparallelrescan(_));
pg_check_decl!(_bt_parallel_seize(_, _, _, _));
pg_check_decl!(_bt_parallel_release(_, _, _));
pg_check_decl!(_bt_parallel_done(_));
pg_check_decl!(_bt_parallel_primscan_schedule(_, _));
pg_check_decl!(btbulkdelete(_, _, _, _));
pg_check_decl!(btvacuumcleanup(_, _));
pg_check_decl!(btcanreturn(_, _));
pg_check_decl!(btgettreeheight(_));
pg_check_decl!(bttranslatestrategy(_, _));
pg_check_decl!(bttranslatecmptype(_, _));

/*
 * BTPARALLEL_NOT_INITIALIZED indicates that the scan has not started.
 *
 * BTPARALLEL_NEED_PRIMSCAN indicates that some process must now seize the
 * scan to advance it via another call to _bt_first.
 *
 * BTPARALLEL_ADVANCING indicates that some process is advancing the scan to
 * a new page; others must wait.
 *
 * BTPARALLEL_IDLE indicates that no backend is currently advancing the scan
 * to a new page; some process can start doing that.
 *
 * BTPARALLEL_DONE indicates that the scan is complete (including error exit).
 */
/* an enum with no negative values: unsigned int, as the C compiler gives it */
type BTPS_State = c_uint;
const BTPARALLEL_NOT_INITIALIZED: BTPS_State = 0;
const BTPARALLEL_NEED_PRIMSCAN: BTPS_State = 1;
const BTPARALLEL_ADVANCING: BTPS_State = 2;
const BTPARALLEL_IDLE: BTPS_State = 3;
const BTPARALLEL_DONE: BTPS_State = 4;

/*
 * BTParallelScanDescData contains btree specific shared information required
 * for parallel scan.
 */
#[repr(C)]
struct BTParallelScanDescData {
    btps_nextScanPage: BlockNumber, /* next page to be scanned */
    btps_lastCurrPage: BlockNumber, /* page whose sibling link was copied into
                                     * btps_nextScanPage */
    btps_pageStatus: BTPS_State, /* indicates whether next page is
                                  * available for scan. see above for
                                  * possible states of parallel scan. */
    btps_lock: LWLock,          /* protects shared parallel state */
    btps_cv: ConditionVariable, /* used to synchronize parallel scan */

    /*
     * btps_numArrayKeys is the number of arrays that the backend which last
     * serialized its array keys was working with.
     */
    btps_numArrayKeys: c_int,

    /*
     * btps_arrElems is used when scans need to schedule another primitive
     * index scan with one or more SAOP arrays.  Holds BTArrayKeyInfo.cur_elem
     * offsets for each = scan key associated with a ScalarArrayOp array.
     */
    /* int btps_arrElems[FLEXIBLE_ARRAY_MEMBER]; */
    btps_arrElems: [c_int; 0],
    /*
     * Additional space (at the end of the struct) is used when scans need to
     * schedule another primitive index scan with one or more skip arrays.
     * Holds a flattened datum representation for each = scan key associated
     * with a skip array.
     */
}

type BTParallelScanDesc = *mut BTParallelScanDescData;

/*
 * The layout of the struct, which lives in the DSM segment shared with the
 * other participants of a parallel scan (sizeof and offsetof from a C
 * program compiled against the oracle's headers).
 */
const _: () = {
    assert!(size_of::<BTPS_State>() == 4);
    assert!(size_of::<BTParallelScanDescData>() == 44);
    assert!(core::mem::align_of::<BTParallelScanDescData>() == 4);
    assert!(offset_of!(BTParallelScanDescData, btps_nextScanPage) == 0);
    assert!(offset_of!(BTParallelScanDescData, btps_lastCurrPage) == 4);
    assert!(offset_of!(BTParallelScanDescData, btps_pageStatus) == 8);
    assert!(offset_of!(BTParallelScanDescData, btps_lock) == 12);
    assert!(offset_of!(BTParallelScanDescData, btps_cv) == 28);
    assert!(offset_of!(BTParallelScanDescData, btps_numArrayKeys) == 40);
    assert!(offset_of!(BTParallelScanDescData, btps_arrElems) == 44);

    /* the public structs whose offsets this file computes */
    assert!(offset_of!(BTVacuumPostingData, deletetids) == 12);
    assert!(offset_of!(BTScanPosData, items) + size_of::<BTScanPosItem>() == 58);
};

/// `&btscan->btps_arrElems[i]`: addressed through a raw pointer, as the C
/// indexes the flexible array, with no bounds check.
#[inline(always)]
unsafe fn btps_arrElems(btscan: BTParallelScanDesc, i: c_int) -> *mut c_int {
    (&raw mut (*btscan).btps_arrElems as *mut c_int).offset(i as isize)
}

/* static const IndexAmRoutine amroutine in bthandler() */
static bthandler_amroutine: IndexAmRoutine = IndexAmRoutine {
    type_: T_IndexAmRoutine,
    amstrategies: BTMaxStrategyNumber as uint16,
    amsupport: BTNProcs as uint16,
    amoptsprocnum: BTOPTIONS_PROC as uint16,
    amcanorder: true,
    amcanorderbyop: false,
    amcanhash: false,
    amconsistentequality: true,
    amconsistentordering: true,
    amcanbackward: true,
    amcanunique: true,
    amcanmulticol: true,
    amoptionalkey: true,
    amsearcharray: true,
    amsearchnulls: true,
    amstorage: false,
    amclusterable: true,
    ampredlocks: true,
    amcanparallel: true,
    amcanbuildparallel: true,
    amcaninclude: true,
    amusemaintenanceworkmem: false,
    amsummarizing: false,
    amparallelvacuumoptions: (VACUUM_OPTION_PARALLEL_BULKDEL | VACUUM_OPTION_PARALLEL_COND_CLEANUP)
        as uint8,
    amkeytype: InvalidOid,

    ambuild: Some(btbuild),
    ambuildempty: Some(btbuildempty),
    aminsert: Some(btinsert),
    aminsertcleanup: None,
    ambulkdelete: Some(btbulkdelete),
    amvacuumcleanup: Some(btvacuumcleanup),
    amcanreturn: Some(btcanreturn),
    amcostestimate: Some(btcostestimate),
    amgettreeheight: Some(btgettreeheight),
    amoptions: Some(btoptions),
    amproperty: Some(btproperty),
    ambuildphasename: Some(btbuildphasename),
    amvalidate: Some(btvalidate),
    amadjustmembers: Some(btadjustmembers),
    ambeginscan: Some(btbeginscan),
    amrescan: Some(btrescan),
    amgettuple: Some(btgettuple),
    amgetbitmap: Some(btgetbitmap),
    amendscan: Some(btendscan),
    ammarkpos: Some(btmarkpos),
    amrestrpos: Some(btrestrpos),
    amestimateparallelscan: Some(btestimateparallelscan),
    aminitparallelscan: Some(btinitparallelscan),
    amparallelrescan: Some(btparallelrescan),
    amtranslatestrategy: Some(bttranslatestrategy),
    amtranslatecmptype: Some(bttranslatecmptype),
};

/*
 * Btree handler function: return IndexAmRoutine with access method parameters
 * and callbacks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bthandler(fcinfo: FunctionCallInfo) -> Datum {
    let _ = fcinfo;
    PointerGetDatum(&raw const bthandler_amroutine)
}

/*
 *	btbuildempty() -- build an empty btree index in the initialization fork
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btbuildempty(index: Relation) {
    let allequalimage: bool = _bt_allequalimage(index, false);
    let bulkstate: *mut BulkWriteState;
    let metabuf: BulkWriteBuffer;

    bulkstate = smgr_bulk_start_rel(index, INIT_FORKNUM);

    /* Construct metapage. */
    metabuf = smgr_bulk_get_buf(bulkstate);
    _bt_initmetapage(metabuf as Page, P_NONE as BlockNumber, 0, allequalimage);
    smgr_bulk_write(bulkstate, BTREE_METAPAGE as BlockNumber, metabuf, true);

    smgr_bulk_finish(bulkstate);
}

/*
 *	btinsert() -- insert an index tuple into a btree.
 *
 *		Descend the tree recursively, find the appropriate location for our
 *		new tuple, and put it there.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn btinsert(
    rel: Relation,
    values: *mut Datum,
    isnull: *mut bool,
    ht_ctid: ItemPointer,
    heapRel: Relation,
    checkUnique: IndexUniqueCheck,
    indexUnchanged: bool,
    indexInfo: *mut IndexInfo,
) -> bool {
    let _ = indexInfo;
    let result: bool;
    let itup: IndexTuple;

    /* generate an index tuple */
    itup = index_form_tuple(RelationGetDescr(rel), values, isnull);
    (*itup).t_tid = *ht_ctid;

    result = _bt_doinsert(rel, itup, checkUnique, indexUnchanged, heapRel);

    pfree(itup as *mut c_void);

    result
}

/*
 *	btgettuple() -- Get the next tuple in the scan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btgettuple(scan: IndexScanDesc, dir: ScanDirection) -> bool {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;
    let mut res: bool;

    Assert!(!(*scan).heapRelation.is_null());

    /* btree indexes are never lossy */
    (*scan).xs_recheck = false;

    /* Each loop iteration performs another primitive index scan */
    loop {
        /*
         * If we've already initialized this scan, we can just advance it in
         * the appropriate direction.  If we haven't done so yet, we call
         * _bt_first() to get the first item in the scan.
         */
        if !BTScanPosIsValid(&raw mut (*so).currPos) {
            res = _bt_first(scan, dir);
        } else {
            /*
             * Check to see if we should kill the previously-fetched tuple.
             */
            if (*scan).kill_prior_tuple {
                /*
                 * Yes, remember it for later. (We'll deal with all such
                 * tuples at once right before leaving the index page.)  The
                 * test for numKilled overrun is not just paranoia: if the
                 * caller reverses direction in the indexscan then the same
                 * item might get entered multiple times. It's not worth
                 * trying to optimize that, so we don't detect it, but instead
                 * just forget any excess entries.
                 */
                if (*so).killedItems.is_null() {
                    (*so).killedItems = palloc_array::<c_int>(MaxTIDsPerBTreePage as Size);
                }
                if (*so).numKilled < MaxTIDsPerBTreePage {
                    /* so->killedItems[so->numKilled++] = so->currPos.itemIndex; */
                    *(*so).killedItems.offset((*so).numKilled as isize) = (*so).currPos.itemIndex;
                    (*so).numKilled += 1;
                }
            }

            /*
             * Now continue the scan.
             */
            res = _bt_next(scan, dir);
        }

        /* If we have a tuple, return it ... */
        if res {
            break;
        }
        /* ... otherwise see if we need another primitive index scan */
        if !((*so).numArrayKeys != 0 && _bt_start_prim_scan(scan)) {
            break;
        }
    }

    res
}

/*
 * btgetbitmap() -- gets all matching tuples, and adds them to a bitmap
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btgetbitmap(scan: IndexScanDesc, tbm: *mut TIDBitmap) -> int64 {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;
    let mut ntids: int64 = 0;
    let mut heapTid: ItemPointer;

    Assert!((*scan).heapRelation.is_null());

    /* Each loop iteration performs another primitive index scan */
    loop {
        /* Fetch the first page & tuple */
        if _bt_first(scan, ForwardScanDirection) {
            /* Save tuple ID, and continue scanning */
            heapTid = &raw mut (*scan).xs_heaptid;
            tbm_add_tuples(tbm, heapTid, 1, false);
            ntids += 1;

            loop {
                /*
                 * Advance to next tuple within page.  This is the same as the
                 * easy case in _bt_next().
                 */
                (*so).currPos.itemIndex += 1;
                if (*so).currPos.itemIndex > (*so).currPos.lastItem {
                    /* let _bt_next do the heavy lifting */
                    if !_bt_next(scan, ForwardScanDirection) {
                        break;
                    }
                }

                /* Save tuple ID, and continue scanning */
                heapTid = &raw mut (*(&raw mut (*so).currPos.items as *mut BTScanPosItem)
                    .offset((*so).currPos.itemIndex as isize))
                .heapTid;
                tbm_add_tuples(tbm, heapTid, 1, false);
                ntids += 1;
            }
        }
        /* Now see if we need another primitive index scan */
        if !((*so).numArrayKeys != 0 && _bt_start_prim_scan(scan)) {
            break;
        }
    }

    ntids
}

/*
 *	btbeginscan() -- start a scan on a btree index
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btbeginscan(
    rel: Relation,
    nkeys: c_int,
    norderbys: c_int,
) -> IndexScanDesc {
    let scan: IndexScanDesc;
    let so: BTScanOpaque;

    /* no order by operators allowed */
    Assert!(norderbys == 0);

    /* get the scan */
    scan = RelationGetIndexScan(rel, nkeys, norderbys);

    /* allocate private workspace */
    so = palloc_object::<BTScanOpaqueData>();
    BTScanPosInvalidate(&raw mut (*so).currPos);
    BTScanPosInvalidate(&raw mut (*so).markPos);
    if (*scan).numberOfKeys > 0 {
        /* int * size_t: the count is converted to size_t */
        (*so).keyData =
            palloc(((*scan).numberOfKeys as Size).wrapping_mul(size_of::<ScanKeyData>()))
                as ScanKey;
    } else {
        (*so).keyData = null_mut();
    }

    (*so).skipScan = false;
    (*so).needPrimScan = false;
    (*so).scanBehind = false;
    (*so).oppositeDirCheck = false;
    (*so).arrayKeys = null_mut();
    (*so).orderProcs = null_mut();
    (*so).arrayContext = null_mut();

    (*so).killedItems = null_mut(); /* until needed */
    (*so).numKilled = 0;

    /*
     * We don't know yet whether the scan will be index-only, so we do not
     * allocate the tuple workspace arrays until btrescan.  However, we set up
     * scan->xs_itupdesc whether we'll need it or not, since that's so cheap.
     */
    /* so->currTuples = so->markTuples = NULL; */
    (*so).markTuples = null_mut();
    (*so).currTuples = (*so).markTuples;

    (*scan).xs_itupdesc = RelationGetDescr(rel);

    (*scan).opaque = so as *mut c_void;

    scan
}

/*
 *	btrescan() -- rescan an index relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btrescan(
    scan: IndexScanDesc,
    scankey: ScanKey,
    nscankeys: c_int,
    orderbys: ScanKey,
    norderbys: c_int,
) {
    let _ = (nscankeys, orderbys, norderbys);
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;

    /* we aren't holding any read locks, but gotta drop the pins */
    if BTScanPosIsValid(&raw mut (*so).currPos) {
        /* Before leaving current page, deal with any killed items */
        if (*so).numKilled > 0 {
            _bt_killitems(scan);
        }
        BTScanPosUnpinIfPinned(&raw mut (*so).currPos);
        BTScanPosInvalidate(&raw mut (*so).currPos);
    }

    /*
     * We prefer to eagerly drop leaf page pins before btgettuple returns.
     * This avoids making VACUUM wait to acquire a cleanup lock on the page.
     *
     * We cannot safely drop leaf page pins during index-only scans due to a
     * race condition involving VACUUM setting pages all-visible in the VM.
     * It's also unsafe for plain index scans that use a non-MVCC snapshot.
     *
     * Also opt out of dropping leaf page pins eagerly during bitmap scans.
     * Pins cannot be held for more than an instant during bitmap scans either
     * way, so we might as well avoid wasting cycles on acquiring page LSNs.
     *
     * See nbtree/README section on making concurrent TID recycling safe.
     *
     * Note: so->dropPin should never change across rescans.
     */
    (*so).dropPin = !(*scan).xs_want_itup
        && IsMVCCLikeSnapshot((*scan).xs_snapshot)
        && !(*scan).heapRelation.is_null();

    (*so).markItemIndex = -1;
    (*so).needPrimScan = false;
    (*so).scanBehind = false;
    (*so).oppositeDirCheck = false;
    BTScanPosUnpinIfPinned(&raw mut (*so).markPos);
    BTScanPosInvalidate(&raw mut (*so).markPos);

    /*
     * Allocate tuple workspace arrays, if needed for an index-only scan and
     * not already done in a previous rescan call.  To save on palloc
     * overhead, both workspaces are allocated as one palloc block; only this
     * function and btendscan know that.
     */
    if (*scan).xs_want_itup && (*so).currTuples.is_null() {
        /* BLCKSZ * 2: constants, computed in int */
        (*so).currTuples = palloc((BLCKSZ * 2) as Size) as *mut c_char;
        (*so).markTuples = (*so).currTuples.offset(BLCKSZ as isize);
    }

    /*
     * Reset the scan keys
     */
    if !scankey.is_null() && (*scan).numberOfKeys > 0 {
        memcpy(
            (*scan).keyData as *mut c_void,
            scankey as *const c_void,
            ((*scan).numberOfKeys as Size).wrapping_mul(size_of::<ScanKeyData>()),
        );
    }
    (*so).numberOfKeys = 0; /* until _bt_preprocess_keys sets it */
    (*so).numArrayKeys = 0; /* ditto */
}

/*
 *	btendscan() -- close down a scan
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btendscan(scan: IndexScanDesc) {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;

    /* we aren't holding any read locks, but gotta drop the pins */
    if BTScanPosIsValid(&raw mut (*so).currPos) {
        /* Before leaving current page, deal with any killed items */
        if (*so).numKilled > 0 {
            _bt_killitems(scan);
        }
        BTScanPosUnpinIfPinned(&raw mut (*so).currPos);
    }

    (*so).markItemIndex = -1;
    BTScanPosUnpinIfPinned(&raw mut (*so).markPos);

    /* No need to invalidate positions, the RAM is about to be freed. */

    /* Release storage */
    if !(*so).keyData.is_null() {
        pfree((*so).keyData as *mut c_void);
    }
    /* so->arrayKeys and so->orderProcs are in arrayContext */
    if !(*so).arrayContext.is_null() {
        MemoryContextDelete((*so).arrayContext);
    }
    if !(*so).killedItems.is_null() {
        pfree((*so).killedItems as *mut c_void);
    }
    if !(*so).currTuples.is_null() {
        pfree((*so).currTuples as *mut c_void);
    }
    /* so->markTuples should not be pfree'd, see btrescan */
    pfree(so as *mut c_void);
}

/*
 *	btmarkpos() -- save current scan position
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btmarkpos(scan: IndexScanDesc) {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;

    /* There may be an old mark with a pin (but no lock). */
    BTScanPosUnpinIfPinned(&raw mut (*so).markPos);

    /*
     * Just record the current itemIndex.  If we later step to next page
     * before releasing the marked position, _bt_steppage makes a full copy of
     * the currPos struct in markPos.  If (as often happens) the mark is moved
     * before we leave the page, we don't have to do that work.
     */
    if BTScanPosIsValid(&raw mut (*so).currPos) {
        (*so).markItemIndex = (*so).currPos.itemIndex;
    } else {
        BTScanPosInvalidate(&raw mut (*so).markPos);
        (*so).markItemIndex = -1;
    }
}

/*
 *	btrestrpos() -- restore scan to last saved position
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btrestrpos(scan: IndexScanDesc) {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;

    if (*so).markItemIndex >= 0 {
        /*
         * The scan has never moved to a new page since the last mark.  Just
         * restore the itemIndex.
         *
         * NB: In this case we can't count on anything in so->markPos to be
         * accurate.
         */
        (*so).currPos.itemIndex = (*so).markItemIndex;
    } else {
        /*
         * The scan moved to a new page after last mark or restore, and we are
         * now restoring to the marked page.  We aren't holding any read
         * locks, but if we're still holding the pin for the current position,
         * we must drop it.
         */
        if BTScanPosIsValid(&raw mut (*so).currPos) {
            /* Before leaving current page, deal with any killed items */
            if (*so).numKilled > 0 {
                _bt_killitems(scan);
            }
            BTScanPosUnpinIfPinned(&raw mut (*so).currPos);
        }

        if BTScanPosIsValid(&raw mut (*so).markPos) {
            /* bump pin on mark buffer for assignment to current buffer */
            if BTScanPosIsPinned(&raw mut (*so).markPos) {
                IncrBufferRefCount((*so).markPos.buf);
            }
            /*
             * offsetof(BTScanPosData, items[1]) +
             * so->markPos.lastItem * sizeof(BTScanPosItem): the int is
             * converted to size_t
             */
            memcpy(
                &raw mut (*so).currPos as *mut c_void,
                &raw const (*so).markPos as *const c_void,
                (offset_of!(BTScanPosData, items) + size_of::<BTScanPosItem>()).wrapping_add(
                    ((*so).markPos.lastItem as Size).wrapping_mul(size_of::<BTScanPosItem>()),
                ),
            );
            if !(*so).currTuples.is_null() {
                memcpy(
                    (*so).currTuples as *mut c_void,
                    (*so).markTuples as *const c_void,
                    (*so).markPos.nextTupleOffset as Size,
                );
            }
            /* Reset the scan's array keys (see _bt_steppage for why) */
            if (*so).numArrayKeys != 0 {
                _bt_start_array_keys(scan, (*so).currPos.dir);
                (*so).needPrimScan = false;
            }
        } else {
            BTScanPosInvalidate(&raw mut (*so).currPos);
        }
    }
}

/*
 * btestimateparallelscan -- estimate storage for BTParallelScanDescData
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btestimateparallelscan(
    rel: Relation,
    nkeys: c_int,
    norderbys: c_int,
) -> Size {
    let _ = norderbys;
    let nkeyatts: int16 = IndexRelationGetNumberOfKeyAttributes(rel);
    let mut estnbtreeshared: Size;
    let genericattrspace: Size;

    /*
     * Pessimistically assume that every input scan key will be output with
     * its own SAOP array
     */
    /* sizeof(int) * nkeys: the int is converted to size_t */
    estnbtreeshared = offset_of!(BTParallelScanDescData, btps_arrElems)
        .wrapping_add(size_of::<c_int>().wrapping_mul(nkeys as Size));

    /* Single column indexes cannot possibly use a skip array */
    if nkeyatts == 1 {
        return estnbtreeshared;
    }

    /*
     * Pessimistically assume that all attributes prior to the least
     * significant attribute require a skip array (and an associated key)
     */
    genericattrspace = datumEstimateSpace(0 as Datum, false, true, size_of::<Datum>() as c_int);
    let mut attnum: c_int = 1;
    while attnum < nkeyatts as c_int {
        let attr: *mut CompactAttribute;

        /*
         * We make the conservative assumption that every index column will
         * also require a skip array.
         *
         * Every skip array must have space to store its scan key's sk_flags.
         * We also need space for each skip array's unused btps_arrElems slot
         * (we need to be able to subscript btps_arrElems using a simple
         * so->arrayKeys[]-wise offset for any subsequent SAOP arrays).
         */
        estnbtreeshared = add_size(estnbtreeshared, size_of::<c_int>() * 2);

        /* Consider space required to store a datum of opclass input type */
        attr = TupleDescCompactAttr((*rel).rd_att, attnum - 1);
        if (*attr).attbyval {
            /* This index attribute stores pass-by-value datums */
            let estfixed: Size =
                datumEstimateSpace(0 as Datum, false, true, (*attr).attlen as c_int);

            estnbtreeshared = add_size(estnbtreeshared, estfixed);
            attnum += 1;
            continue;
        }

        /*
         * This index attribute stores pass-by-reference datums.
         *
         * Assume that serializing this array will use just as much space as a
         * pass-by-value datum, in addition to space for the largest possible
         * whole index tuple (this is not just a per-datum portion of the
         * largest possible tuple because that'd be almost as large anyway).
         *
         * This is quite conservative, but it's not clear how we could do much
         * better.  The executor requires an up-front storage request size
         * that reliably covers the scan's high watermark memory usage.  We
         * can't be sure of the real high watermark until the scan is over.
         */
        estnbtreeshared = add_size(estnbtreeshared, genericattrspace);
        estnbtreeshared = add_size(estnbtreeshared, BTMaxItemSize);
        attnum += 1;
    }

    estnbtreeshared
}

/*
 * _bt_start_prim_scan() -- start scheduled primitive index scan?
 *
 * Returns true if _bt_checkkeys scheduled another primitive index scan, just
 * as the last one ended.  Otherwise returns false, indicating that the array
 * keys are now fully exhausted.
 *
 * Only call here during scans with one or more equality type array scan keys,
 * after _bt_first or _bt_next return false.
 */
unsafe fn _bt_start_prim_scan(scan: IndexScanDesc) -> bool {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;

    Assert!((*so).numArrayKeys != 0);

    /* so->scanBehind = so->oppositeDirCheck = false; */
    (*so).oppositeDirCheck = false;
    (*so).scanBehind = (*so).oppositeDirCheck; /* reset */

    /*
     * Array keys are advanced within _bt_checkkeys when the scan reaches the
     * leaf level (more precisely, they're advanced when the scan reaches the
     * end of each distinct set of array elements).  This process avoids
     * repeat access to leaf pages (across multiple primitive index scans) by
     * advancing the scan's array keys when it allows the primitive index scan
     * to find nearby matching tuples (or when it eliminates ranges of array
     * key space that can't possibly be satisfied by any index tuple).
     *
     * _bt_checkkeys sets a simple flag variable to schedule another primitive
     * index scan.  The flag tells us what to do.
     *
     * We cannot rely on _bt_first always reaching _bt_checkkeys.  There are
     * various cases where that won't happen.  For example, if the index is
     * completely empty, then _bt_first won't call _bt_readpage/_bt_checkkeys.
     * We also don't expect a call to _bt_checkkeys during searches for a
     * non-existent value that happens to be lower/higher than any existing
     * value in the index.
     *
     * We don't require special handling for these cases -- we don't need to
     * be explicitly instructed to _not_ perform another primitive index scan.
     * It's up to code under the control of _bt_first to always set the flag
     * when another primitive index scan will be required.
     *
     * This works correctly, even with the tricky cases listed above, which
     * all involve access to leaf pages "near the boundaries of the key space"
     * (whether it's from a leftmost/rightmost page, or an imaginary empty
     * leaf root page).  If _bt_checkkeys cannot be reached by a primitive
     * index scan for one set of array keys, then it also won't be reached for
     * any later set ("later" in terms of the direction that we scan the index
     * and advance the arrays).  The array keys won't have advanced in these
     * cases, but that's the correct behavior (even _bt_advance_array_keys
     * won't always advance the arrays at the point they become "exhausted").
     */
    if (*so).needPrimScan {
        /*
         * Flag was set -- must call _bt_first again, which will reset the
         * scan's needPrimScan flag
         */
        return true;
    }

    /* The top-level index scan ran out of tuples in this scan direction */
    if !(*scan).parallel_scan.is_null() {
        _bt_parallel_done(scan);
    }

    false
}

/*
 * _bt_parallel_serialize_arrays() -- Serialize parallel array state.
 *
 * Caller must have exclusively locked btscan->btps_lock when called.
 */
unsafe fn _bt_parallel_serialize_arrays(
    rel: Relation,
    btscan: BTParallelScanDesc,
    so: BTScanOpaque,
) {
    let _ = rel;
    let mut datumshared: *mut c_char;

    (*btscan).btps_numArrayKeys = (*so).numArrayKeys;

    /* Space for serialized datums begins immediately after btps_arrElems[] */
    datumshared = btps_arrElems(btscan, (*so).numArrayKeys) as *mut c_char;
    let mut i: c_int = 0;
    while i < (*so).numArrayKeys {
        let array: *mut BTArrayKeyInfo = (*so).arrayKeys.offset(i as isize);
        let skey: ScanKey = (*so).keyData.offset((*array).scan_key as isize);

        if (*array).num_elems != -1 {
            /* Save SAOP array's cur_elem (no need to copy key/datum) */
            Assert!((*skey).sk_flags & SK_BT_SKIP == 0);
            *btps_arrElems(btscan, i) = (*array).cur_elem;
            i += 1;
            continue;
        }

        /* Save all mutable state associated with skip array's key */
        Assert!((*skey).sk_flags & SK_BT_SKIP != 0);
        memcpy(
            datumshared as *mut c_void,
            &raw const (*skey).sk_flags as *const c_void,
            size_of::<c_int>(),
        );
        datumshared = datumshared.wrapping_add(size_of::<c_int>());

        if (*skey).sk_flags & (SK_BT_MINVAL | SK_BT_MAXVAL) != 0 {
            /* No sk_argument datum to serialize */
            Assert!((*skey).sk_argument == 0);
            i += 1;
            continue;
        }

        datumSerialize(
            (*skey).sk_argument,
            ((*skey).sk_flags & SK_ISNULL) != 0,
            (*array).attbyval,
            (*array).attlen as c_int,
            &raw mut datumshared,
        );
        i += 1;
    }
}

/*
 * _bt_parallel_restore_arrays() -- Restore serialized parallel array state.
 *
 * Caller must have exclusively locked btscan->btps_lock when called.
 */
unsafe fn _bt_parallel_restore_arrays(rel: Relation, btscan: BTParallelScanDesc, so: BTScanOpaque) {
    pg_func!(_bt_parallel_restore_arrays);
    let mut datumshared: *mut c_char;

    /*
     * The backend that serialized these arrays should have ended up with the
     * same number of them as us, but it might not if a function used to
     * compute them was mislabeled as PARALLEL SAFE or STABLE.
     */
    if (*btscan).btps_numArrayKeys != (*so).numArrayKeys {
        elog!(
            ERROR,
            "parallel scan of index \"%s\" serialized %d array keys, expected %d",
            RelationGetRelationName(rel),
            (*btscan).btps_numArrayKeys,
            (*so).numArrayKeys
        );
    }

    /* Space for serialized datums begins immediately after btps_arrElems[] */
    datumshared = btps_arrElems(btscan, (*so).numArrayKeys) as *mut c_char;
    let mut i: c_int = 0;
    while i < (*so).numArrayKeys {
        let array: *mut BTArrayKeyInfo = (*so).arrayKeys.offset(i as isize);
        let skey: ScanKey = (*so).keyData.offset((*array).scan_key as isize);
        let mut isnull: bool = false;

        if (*array).num_elems != -1 {
            /* Restore SAOP array using its saved cur_elem */
            Assert!((*skey).sk_flags & SK_BT_SKIP == 0);

            /*
             * The saved value might not be in range for our array, since the
             * backend that saved it could have ended up with a different
             * array if a function used to compute it was mislabeled as
             * PARALLEL SAFE or STABLE.
             */
            if *btps_arrElems(btscan, i) < 0 || *btps_arrElems(btscan, i) >= (*array).num_elems {
                elog!(
                    ERROR,
                    "parallel scan of index \"%s\" serialized array element offset %d, but the array has %d elements",
                    RelationGetRelationName(rel),
                    *btps_arrElems(btscan, i),
                    (*array).num_elems
                );
            }

            (*array).cur_elem = *btps_arrElems(btscan, i);
            (*skey).sk_argument = *(*array).elem_values.offset((*array).cur_elem as isize);
            i += 1;
            continue;
        }

        /* Restore skip array by restoring its key directly */
        if !(*array).attbyval && (*skey).sk_argument != 0 {
            pfree(DatumGetPointer((*skey).sk_argument));
        }
        (*skey).sk_argument = 0 as Datum;
        memcpy(
            &raw mut (*skey).sk_flags as *mut c_void,
            datumshared as *const c_void,
            size_of::<c_int>(),
        );
        datumshared = datumshared.wrapping_add(size_of::<c_int>());

        Assert!((*skey).sk_flags & SK_BT_SKIP != 0);

        if (*skey).sk_flags & (SK_BT_MINVAL | SK_BT_MAXVAL) != 0 {
            /* No sk_argument datum to restore */
            i += 1;
            continue;
        }

        (*skey).sk_argument = datumRestore(&raw mut datumshared, &raw mut isnull);
        if isnull {
            Assert!((*skey).sk_argument == 0);
            Assert!((*skey).sk_flags & SK_SEARCHNULL != 0);
            Assert!((*skey).sk_flags & SK_ISNULL != 0);
        }
        i += 1;
    }
}

/*
 * btinitparallelscan -- initialize BTParallelScanDesc for parallel btree scan
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btinitparallelscan(target: *mut c_void) {
    let bt_target: BTParallelScanDesc = target as BTParallelScanDesc;

    LWLockInitialize(
        &raw mut (*bt_target).btps_lock,
        LWTRANCHE_PARALLEL_BTREE_SCAN as c_int,
    );
    (*bt_target).btps_nextScanPage = InvalidBlockNumber;
    (*bt_target).btps_lastCurrPage = InvalidBlockNumber;
    (*bt_target).btps_pageStatus = BTPARALLEL_NOT_INITIALIZED;
    ConditionVariableInit(&raw mut (*bt_target).btps_cv);
}

/*
 *	btparallelrescan() -- reset parallel scan
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btparallelrescan(scan: IndexScanDesc) {
    let btscan: BTParallelScanDesc;
    let parallel_scan: ParallelIndexScanDesc = (*scan).parallel_scan;

    Assert!(!parallel_scan.is_null());

    btscan = OffsetToPointer(parallel_scan, (*parallel_scan).ps_offset_am) as BTParallelScanDesc;

    /*
     * In theory, we don't need to acquire the LWLock here, because there
     * shouldn't be any other workers running at this point, but we do so for
     * consistency.
     */
    LWLockAcquire(&raw mut (*btscan).btps_lock, LW_EXCLUSIVE);
    (*btscan).btps_nextScanPage = InvalidBlockNumber;
    (*btscan).btps_lastCurrPage = InvalidBlockNumber;
    (*btscan).btps_pageStatus = BTPARALLEL_NOT_INITIALIZED;
    LWLockRelease(&raw mut (*btscan).btps_lock);
}

/*
 * _bt_parallel_seize() -- Begin the process of advancing the scan to a new
 *		page.  Other scans must wait until we call _bt_parallel_release()
 *		or _bt_parallel_done().
 *
 * The return value is true if we successfully seized the scan and false
 * if we did not.  The latter case occurs when no pages remain, or when
 * another primitive index scan is scheduled that caller's backend cannot
 * start just yet (only backends that call from _bt_first are capable of
 * starting primitive index scans, which they indicate by passing first=true).
 *
 * If the return value is true, *next_scan_page returns the next page of the
 * scan, and *last_curr_page returns the page that *next_scan_page came from.
 * An invalid *next_scan_page means the scan hasn't yet started, or that
 * caller needs to start the next primitive index scan (if it's the latter
 * case we'll set so.needPrimScan).
 *
 * Callers should ignore the value of *next_scan_page and *last_curr_page if
 * the return value is false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_parallel_seize(
    scan: IndexScanDesc,
    next_scan_page: *mut BlockNumber,
    last_curr_page: *mut BlockNumber,
    first: bool,
) -> bool {
    let rel: Relation = (*scan).indexRelation;
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;
    let mut exit_loop: bool = false;
    let mut status: bool = true;
    let mut endscan: bool = false;
    let parallel_scan: ParallelIndexScanDesc = (*scan).parallel_scan;
    let btscan: BTParallelScanDesc;

    *next_scan_page = InvalidBlockNumber;
    *last_curr_page = InvalidBlockNumber;

    /*
     * Reset so->currPos, and initialize moreLeft/moreRight such that the next
     * call to _bt_readnextpage treats this backend similarly to a serial
     * backend that steps from *last_curr_page to *next_scan_page (unless this
     * backend's so->currPos is initialized by _bt_readfirstpage before then).
     */
    BTScanPosInvalidate(&raw mut (*so).currPos);
    /* so->currPos.moreLeft = so->currPos.moreRight = true; */
    (*so).currPos.moreRight = true;
    (*so).currPos.moreLeft = (*so).currPos.moreRight;

    if first {
        /*
         * Initialize array related state when called from _bt_first, assuming
         * that this will be the first primitive index scan for the scan
         */
        (*so).needPrimScan = false;
        (*so).scanBehind = false;
        (*so).oppositeDirCheck = false;
    } else {
        /*
         * Don't attempt to seize the scan when it requires another primitive
         * index scan, since caller's backend cannot start it right now
         */
        if (*so).needPrimScan {
            return false;
        }
    }

    btscan = OffsetToPointer(parallel_scan, (*parallel_scan).ps_offset_am) as BTParallelScanDesc;

    loop {
        LWLockAcquire(&raw mut (*btscan).btps_lock, LW_EXCLUSIVE);

        if (*btscan).btps_pageStatus == BTPARALLEL_DONE {
            /* We're done with this parallel index scan */
            status = false;
        } else if (*btscan).btps_pageStatus == BTPARALLEL_IDLE
            && (*btscan).btps_nextScanPage == P_NONE as BlockNumber
        {
            /* End this parallel index scan */
            status = false;
            endscan = true;
        } else if (*btscan).btps_pageStatus == BTPARALLEL_NEED_PRIMSCAN {
            Assert!((*so).numArrayKeys != 0);

            if first {
                /* Can start scheduled primitive scan right away, so do so */
                (*btscan).btps_pageStatus = BTPARALLEL_ADVANCING;

                /* Restore scan's array keys from serialized values */
                _bt_parallel_restore_arrays(rel, btscan, so);
                exit_loop = true;
            } else {
                /*
                 * Don't attempt to seize the scan when it requires another
                 * primitive index scan, since caller's backend cannot start
                 * it right now
                 */
                status = false;
            }

            /*
             * Either way, update backend local state to indicate that a
             * pending primitive scan is required
             */
            (*so).needPrimScan = true;
            (*so).scanBehind = false;
            (*so).oppositeDirCheck = false;
        } else if (*btscan).btps_pageStatus != BTPARALLEL_ADVANCING {
            /*
             * We have successfully seized control of the scan for the purpose
             * of advancing it to a new page!
             */
            (*btscan).btps_pageStatus = BTPARALLEL_ADVANCING;
            Assert!((*btscan).btps_nextScanPage != P_NONE as BlockNumber);
            *next_scan_page = (*btscan).btps_nextScanPage;
            *last_curr_page = (*btscan).btps_lastCurrPage;
            exit_loop = true;
        }
        LWLockRelease(&raw mut (*btscan).btps_lock);
        if exit_loop || !status {
            break;
        }
        ConditionVariableSleep(&raw mut (*btscan).btps_cv, WAIT_EVENT_BTREE_PAGE as uint32);
    }
    ConditionVariableCancelSleep();

    /* When the scan has reached the rightmost (or leftmost) page, end it */
    if endscan {
        _bt_parallel_done(scan);
    }

    status
}

/*
 * _bt_parallel_release() -- Complete the process of advancing the scan to a
 *		new page.  We now have the new value btps_nextScanPage; another backend
 *		can now begin advancing the scan.
 *
 * Callers whose scan uses array keys must save their curr_page argument so
 * that it can be passed to _bt_parallel_primscan_schedule, should caller
 * determine that another primitive index scan is required.
 *
 * If caller's next_scan_page is P_NONE, the scan has reached the index's
 * rightmost/leftmost page.  This is treated as reaching the end of the scan
 * within _bt_parallel_seize.
 *
 * Note: unlike the serial case, parallel scans don't need to remember both
 * sibling links.  next_scan_page is whichever link is next given the scan's
 * direction.  That's all we'll ever need, since the direction of a parallel
 * scan can never change.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_parallel_release(
    scan: IndexScanDesc,
    next_scan_page: BlockNumber,
    curr_page: BlockNumber,
) {
    let parallel_scan: ParallelIndexScanDesc = (*scan).parallel_scan;
    let btscan: BTParallelScanDesc;

    Assert!(BlockNumberIsValid(next_scan_page));

    btscan = OffsetToPointer(parallel_scan, (*parallel_scan).ps_offset_am) as BTParallelScanDesc;

    LWLockAcquire(&raw mut (*btscan).btps_lock, LW_EXCLUSIVE);
    (*btscan).btps_nextScanPage = next_scan_page;
    (*btscan).btps_lastCurrPage = curr_page;
    (*btscan).btps_pageStatus = BTPARALLEL_IDLE;
    LWLockRelease(&raw mut (*btscan).btps_lock);
    ConditionVariableSignal(&raw mut (*btscan).btps_cv);
}

/*
 * _bt_parallel_done() -- Mark the parallel scan as complete.
 *
 * When there are no pages left to scan, this function should be called to
 * notify other workers.  Otherwise, they might wait forever for the scan to
 * advance to the next page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_parallel_done(scan: IndexScanDesc) {
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;
    let parallel_scan: ParallelIndexScanDesc = (*scan).parallel_scan;
    let btscan: BTParallelScanDesc;
    let mut status_changed: bool = false;

    Assert!(!BTScanPosIsValid(&raw mut (*so).currPos));

    /* Do nothing, for non-parallel scans */
    if parallel_scan.is_null() {
        return;
    }

    /*
     * Should not mark parallel scan done when there's still a pending
     * primitive index scan
     */
    if (*so).needPrimScan {
        return;
    }

    btscan = OffsetToPointer(parallel_scan, (*parallel_scan).ps_offset_am) as BTParallelScanDesc;

    /*
     * Mark the parallel scan as done, unless some other process did so
     * already
     */
    LWLockAcquire(&raw mut (*btscan).btps_lock, LW_EXCLUSIVE);
    Assert!((*btscan).btps_pageStatus != BTPARALLEL_NEED_PRIMSCAN);
    if (*btscan).btps_pageStatus != BTPARALLEL_DONE {
        (*btscan).btps_pageStatus = BTPARALLEL_DONE;
        status_changed = true;
    }
    LWLockRelease(&raw mut (*btscan).btps_lock);

    /* wake up all the workers associated with this parallel scan */
    if status_changed {
        ConditionVariableBroadcast(&raw mut (*btscan).btps_cv);
    }
}

/*
 * _bt_parallel_primscan_schedule() -- Schedule another primitive index scan.
 *
 * Caller passes the curr_page most recently passed to _bt_parallel_release
 * by its backend.  Caller successfully schedules the next primitive index scan
 * if the shared parallel state hasn't been seized since caller's backend last
 * advanced the scan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _bt_parallel_primscan_schedule(
    scan: IndexScanDesc,
    curr_page: BlockNumber,
) {
    let rel: Relation = (*scan).indexRelation;
    let so: BTScanOpaque = (*scan).opaque as BTScanOpaque;
    let parallel_scan: ParallelIndexScanDesc = (*scan).parallel_scan;
    let btscan: BTParallelScanDesc;

    Assert!((*so).numArrayKeys != 0);

    btscan = OffsetToPointer(parallel_scan, (*parallel_scan).ps_offset_am) as BTParallelScanDesc;

    LWLockAcquire(&raw mut (*btscan).btps_lock, LW_EXCLUSIVE);
    if (*btscan).btps_lastCurrPage == curr_page && (*btscan).btps_pageStatus == BTPARALLEL_IDLE {
        (*btscan).btps_nextScanPage = InvalidBlockNumber;
        (*btscan).btps_lastCurrPage = InvalidBlockNumber;
        (*btscan).btps_pageStatus = BTPARALLEL_NEED_PRIMSCAN;

        /* Serialize scan's current array keys */
        _bt_parallel_serialize_arrays(rel, btscan, so);
    }
    LWLockRelease(&raw mut (*btscan).btps_lock);
}

/*
 * Bulk deletion of all index entries pointing to a set of heap tuples.
 * The set of target tuples is specified via a callback routine that tells
 * whether any given heap tuple (identified by ItemPointer) is being deleted.
 *
 * Result: a palloc'd struct containing statistical info for VACUUM displays.
 */
#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* cycleid's initializer, required for the body */
pub unsafe extern "C" fn btbulkdelete(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) -> *mut IndexBulkDeleteResult {
    let rel: Relation = (*info).index;
    /* uninitialized in the C; first assigned in the ENSURE block's body */
    let mut cycleid: BTCycleId = 0;

    /* allocate stats if first time through, else re-use existing struct */
    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
    }

    /* Establish the vacuum cycle ID to use for this scan */
    /* The ENSURE stuff ensures we clean up shared memory on failure */
    /*
     * PG_ENSURE_ERROR_CLEANUP(_bt_end_vacuum_callback, PointerGetDatum(rel));
     * { ... }
     * PG_END_ENSURE_ERROR_CLEANUP(_bt_end_vacuum_callback, PointerGetDatum(rel));
     *
     * One call of the twin in storage/ipc.rs, the block as its closure.
     * The body writes cycleid, declared with an initializer above, and
     * passes it by value only; nothing reads it after the block.
     */
    PG_ENSURE_ERROR_CLEANUP(Some(_bt_end_vacuum_callback), PointerGetDatum(rel), || {
        cycleid = _bt_start_vacuum(rel);

        btvacuumscan(info, stats, callback, callback_state, cycleid);
    });
    _bt_end_vacuum(rel);

    stats
}

/*
 * Post-VACUUM cleanup.
 *
 * Result: a palloc'd struct containing statistical info for VACUUM displays.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btvacuumcleanup(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
) -> *mut IndexBulkDeleteResult {
    let num_delpages: BlockNumber;

    /* No-op in ANALYZE ONLY mode */
    if (*info).analyze_only {
        return stats;
    }

    /*
     * If btbulkdelete was called, we need not do anything (we just maintain
     * the information used within _bt_vacuum_needs_cleanup() by calling
     * _bt_set_cleanup_info() below).
     *
     * If btbulkdelete was _not_ called, then we have a choice to make: we
     * must decide whether or not a btvacuumscan() call is needed now (i.e.
     * whether the ongoing VACUUM operation can entirely avoid a physical scan
     * of the index).  A call to _bt_vacuum_needs_cleanup() decides it for us
     * now.
     */
    if stats.is_null() {
        /* Check if VACUUM operation can entirely avoid btvacuumscan() call */
        if !_bt_vacuum_needs_cleanup((*info).index) {
            return null_mut();
        }

        /*
         * Since we aren't going to actually delete any leaf items, there's no
         * need to go through all the vacuum-cycle-ID pushups here.
         *
         * Posting list tuples are a source of inaccuracy for cleanup-only
         * scans.  btvacuumscan() will assume that the number of index tuples
         * from each page can be used as num_index_tuples, even though
         * num_index_tuples is supposed to represent the number of TIDs in the
         * index.  This naive approach can underestimate the number of tuples
         * in the index significantly.
         *
         * We handle the problem by making num_index_tuples an estimate in
         * cleanup-only case.
         */
        stats = palloc0_object::<IndexBulkDeleteResult>();
        btvacuumscan(info, stats, None, null_mut(), 0);
        (*stats).estimated_count = true;
    }

    /*
     * Maintain num_delpages value in metapage for _bt_vacuum_needs_cleanup().
     *
     * num_delpages is the number of deleted pages now in the index that were
     * not safe to place in the FSM to be recycled just yet.  num_delpages is
     * greater than 0 only when _bt_pagedel() actually deleted pages during
     * our call to btvacuumscan().  Even then, _bt_pendingfsm_finalize() must
     * have failed to place any newly deleted pages in the FSM just moments
     * ago.  (Actually, there are edge cases where recycling of the current
     * VACUUM's newly deleted pages does not even become safe by the time the
     * next VACUUM comes around.  See nbtree/README.)
     */
    Assert!((*stats).pages_deleted >= (*stats).pages_free);
    num_delpages = (*stats).pages_deleted.wrapping_sub((*stats).pages_free);
    _bt_set_cleanup_info((*info).index, num_delpages);

    /*
     * It's quite possible for us to be fooled by concurrent page splits into
     * double-counting some index tuples, so disbelieve any total that exceeds
     * the underlying heap's count ... if we know that accurately.  Otherwise
     * this might just make matters worse.
     */
    if !(*info).estimated_count {
        if (*stats).num_index_tuples > (*info).num_heap_tuples {
            (*stats).num_index_tuples = (*info).num_heap_tuples;
        }
    }

    stats
}

/*
 * btvacuumscan --- scan the index for VACUUMing purposes
 *
 * This combines the functions of looking for leaf tuples that are deletable
 * according to the vacuum callback, looking for empty pages that can be
 * deleted, and looking for old deleted pages that can be recycled.  Both
 * btbulkdelete and btvacuumcleanup invoke this (the latter only if no
 * btbulkdelete call occurred and _bt_vacuum_needs_cleanup returned true).
 *
 * The caller is responsible for initially allocating/zeroing a stats struct
 * and for obtaining a vacuum cycle ID if necessary.
 */
#[allow(unused_assignments)] /* the C initializes stream */
unsafe fn btvacuumscan(
    info: *mut IndexVacuumInfo,
    stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
    cycleid: BTCycleId,
) {
    let rel: Relation = (*info).index;
    /* uninitialized in the C */
    let mut vstate: BTVacState = zeroed();
    let mut num_pages: BlockNumber;
    let needLock: bool;
    /* uninitialized in the C */
    let mut p: BlockRangeReadStreamPrivate = zeroed();
    let mut stream: *mut ReadStream = null_mut();

    /*
     * Reset fields that track information about the entire index now.  This
     * avoids double-counting in the case where a single VACUUM command
     * requires multiple scans of the index.
     *
     * Avoid resetting the tuples_removed and pages_newly_deleted fields here,
     * since they track information about the VACUUM command, and so must last
     * across each call to btvacuumscan().
     *
     * (Note that pages_free is treated as state about the whole index, not
     * the current VACUUM.  This is appropriate because RecordFreeIndexPage()
     * calls are idempotent, and get repeated for the same deleted pages in
     * some scenarios.  The point for us is to track the number of recyclable
     * pages in the index at the end of the VACUUM command.)
     */
    (*stats).num_pages = 0;
    (*stats).num_index_tuples = 0.0;
    (*stats).pages_deleted = 0;
    (*stats).pages_free = 0;

    /* Set up info to pass down to btvacuumpage */
    vstate.info = info;
    vstate.stats = stats;
    vstate.callback = callback;
    vstate.callback_state = callback_state;
    vstate.cycleid = cycleid;

    /* Create a temporary memory context to run _bt_pagedel in */
    vstate.pagedelcontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"_bt_pagedel",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /* Initialize vstate fields used by _bt_pendingfsm_finalize */
    vstate.bufsize = 0;
    vstate.maxbufsize = 0;
    vstate.pendingpages = null_mut();
    vstate.npendingpages = 0;
    /* Consider applying _bt_pendingfsm_finalize optimization */
    _bt_pendingfsm_init(rel, &raw mut vstate, callback.is_none());

    /*
     * The outer loop iterates over all index pages except the metapage, in
     * physical order (we hope the kernel will cooperate in providing
     * read-ahead for speed).  It is critical that we visit all leaf pages,
     * including ones added after we start the scan, else we might fail to
     * delete some deletable tuples.  Hence, we must repeatedly check the
     * relation length.  We must acquire the relation-extension lock while
     * doing so to avoid a race condition: if someone else is extending the
     * relation, there is a window where bufmgr/smgr have created a new
     * all-zero page but it hasn't yet been write-locked by _bt_getbuf(). If
     * we manage to scan such a page here, we'll improperly assume it can be
     * recycled.  Taking the lock synchronizes things enough to prevent a
     * problem: either num_pages won't include the new page, or _bt_getbuf
     * already has write lock on the buffer and it will be fully initialized
     * before we can examine it.  Also, we need not worry if a page is added
     * immediately after we look; the page splitting code already has
     * write-lock on the left page before it adds a right page, so we must
     * already have processed any tuples due to be moved into such a page.
     *
     * XXX: Now that new pages are locked with RBM_ZERO_AND_LOCK, I don't
     * think the use of the extension lock is still required.
     *
     * We can skip locking for new or temp relations, however, since no one
     * else could be accessing them.
     */
    needLock = !RELATION_IS_LOCAL(rel);

    p.current_blocknum = (BTREE_METAPAGE + 1) as BlockNumber;

    /*
     * It is safe to use batchmode as block_range_read_stream_cb takes no
     * locks.
     */
    stream = read_stream_begin_relation(
        READ_STREAM_MAINTENANCE | READ_STREAM_FULL | READ_STREAM_USE_BATCHING,
        (*info).strategy,
        rel,
        MAIN_FORKNUM,
        Some(block_range_read_stream_cb),
        (&raw mut p).cast::<c_void>(),
        0,
    );
    loop {
        /* Get the current relation length */
        if needLock {
            LockRelationForExtension(rel, ExclusiveLock as LOCKMODE);
        }
        num_pages = RelationGetNumberOfBlocks(rel);
        if needLock {
            UnlockRelationForExtension(rel, ExclusiveLock as LOCKMODE);
        }

        if (*info).report_progress {
            pgstat_progress_update_param(PROGRESS_SCAN_BLOCKS_TOTAL, num_pages as int64);
        }

        /* Quit if we've scanned the whole relation */
        if p.current_blocknum >= num_pages {
            break;
        }

        p.last_exclusive = num_pages;

        /* Iterate over pages, then loop back to recheck relation length */
        loop {
            let current_block: BlockNumber;
            let buf: Buffer;

            /* call vacuum_delay_point while not holding any buffer lock */
            vacuum_delay_point(false);

            buf = read_stream_next_buffer(stream, null_mut());

            if !BufferIsValid(buf) {
                break;
            }

            current_block = btvacuumpage(&raw mut vstate, buf);

            if (*info).report_progress {
                pgstat_progress_update_param(PROGRESS_SCAN_BLOCKS_DONE, current_block as int64);
            }
        }

        /*
         * We have to reset the read stream to use it again. After returning
         * InvalidBuffer, the read stream API won't invoke our callback again
         * until the stream has been reset.
         */
        read_stream_reset(stream);
    }

    read_stream_end(stream);

    /* Set statistics num_pages field to final size of index */
    (*stats).num_pages = num_pages;

    MemoryContextDelete(vstate.pagedelcontext);

    /*
     * If there were any calls to _bt_pagedel() during scan of the index then
     * see if any of the resulting pages can be placed in the FSM now.  When
     * it's not safe we'll have to leave it up to a future VACUUM operation.
     *
     * Finally, if we placed any pages in the FSM (either just now or during
     * the scan), forcibly update the upper-level FSM pages to ensure that
     * searchers can find them.
     */
    _bt_pendingfsm_finalize(rel, &raw mut vstate);
    if (*stats).pages_free > 0 {
        IndexFreeSpaceMapVacuum(rel);
    }
}

/*
 * btvacuumpage --- VACUUM one page
 *
 * This processes a single page for btvacuumscan().  In some cases we must
 * backtrack to re-examine and VACUUM pages that were on buf's page during
 * a previous call here.  This is how we handle page splits (that happened
 * after our cycleid was acquired) whose right half page happened to reuse
 * a block that we might have processed at some point before it was
 * recycled (i.e. before the page split).
 *
 * Returns BlockNumber of a scanned page (not backtracked).
 */
unsafe fn btvacuumpage(vstate: *mut BTVacState, mut buf: Buffer) -> BlockNumber {
    pg_func!(btvacuumpage);
    let info: *mut IndexVacuumInfo = (*vstate).info;
    let stats: *mut IndexBulkDeleteResult = (*vstate).stats;
    let callback: IndexBulkDeleteCallback = (*vstate).callback;
    let callback_state: *mut c_void = (*vstate).callback_state;
    let rel: Relation = (*info).index;
    let heaprel: Relation = (*info).heaprel;
    let mut attempt_pagedel: bool;
    let mut blkno: BlockNumber;
    let mut backtrack_to: BlockNumber;
    let scanblkno: BlockNumber = BufferGetBlockNumber(buf);
    let mut page: Page;
    let mut opaque: BTPageOpaque;

    blkno = scanblkno;

    /* backtrack: */
    'backtrack: loop {
        attempt_pagedel = false;
        backtrack_to = P_NONE as BlockNumber;

        _bt_lockbuf(rel, buf, BT_READ);
        page = BufferGetPage(buf);
        opaque = null_mut();
        if !PageIsNew(page) {
            _bt_checkpage(rel, buf);
            opaque = BTPageGetOpaque(page);
        }

        Assert!(blkno <= scanblkno);
        if blkno != scanblkno {
            /*
             * We're backtracking.
             *
             * We followed a right link to a sibling leaf page (a page that
             * happens to be from a block located before scanblkno).  The only
             * case we want to do anything with is a live leaf page having the
             * current vacuum cycle ID.
             *
             * The page had better be in a state that's consistent with what we
             * expect.  Check for conditions that imply corruption in passing.  It
             * can't be half-dead because only an interrupted VACUUM process can
             * leave pages in that state, so we'd definitely have dealt with it
             * back when the page was the scanblkno page (half-dead pages are
             * always marked fully deleted by _bt_pagedel(), barring corruption).
             */
            if opaque.is_null() || P_ISLEAF(opaque) == 0 || P_ISHALFDEAD(opaque) != 0 {
                Assert!(false);
                ereport!(
                    LOG,
                    errcode(ERRCODE_INDEX_CORRUPTED),
                    errmsg_internal!(
                        "right sibling %u of scanblkno %u unexpectedly in an inconsistent state in index \"%s\"",
                        blkno,
                        scanblkno,
                        RelationGetRelationName(rel)
                    )
                );
                _bt_relbuf(rel, buf);
                return scanblkno;
            }

            /*
             * We may have already processed the page in an earlier call, when the
             * page was scanblkno.  This happens when the leaf page split occurred
             * after the scan began, but before the right sibling page became the
             * scanblkno.
             *
             * Page may also have been deleted by current btvacuumpage() call,
             * since _bt_pagedel() sometimes deletes the right sibling page of
             * scanblkno in passing (it does so after we decided where to
             * backtrack to).  We don't need to process this page as a deleted
             * page a second time now (in fact, it would be wrong to count it as a
             * deleted page in the bulk delete statistics a second time).
             */
            if (*opaque).btpo_cycleid != (*vstate).cycleid || P_ISDELETED(opaque) != 0 {
                /* Done with current scanblkno (and all lower split pages) */
                _bt_relbuf(rel, buf);
                return scanblkno;
            }
        }

        if opaque.is_null() || BTPageIsRecyclable(page, heaprel) {
            /* Okay to recycle this page (which could be leaf or internal) */
            RecordFreeIndexPage(rel, blkno);
            (*stats).pages_deleted = (*stats).pages_deleted.wrapping_add(1);
            (*stats).pages_free = (*stats).pages_free.wrapping_add(1);
        } else if P_ISDELETED(opaque) != 0 {
            /*
             * Already deleted page (which could be leaf or internal).  Can't
             * recycle yet.
             */
            (*stats).pages_deleted = (*stats).pages_deleted.wrapping_add(1);
        } else if P_ISHALFDEAD(opaque) != 0 {
            /* Half-dead leaf page (from interrupted VACUUM) -- finish deleting */
            attempt_pagedel = true;

            /*
             * _bt_pagedel() will increment both pages_newly_deleted and
             * pages_deleted stats in all cases (barring corruption)
             */
        } else if P_ISLEAF(opaque) != 0 {
            let mut deletable: MaybeUninit<[OffsetNumber; MaxIndexTuplesPerPage as usize]> =
                MaybeUninit::uninit();
            let mut ndeletable: c_int;
            let mut updatable: MaybeUninit<[BTVacuumPosting; MaxIndexTuplesPerPage as usize]> =
                MaybeUninit::uninit();
            let mut nupdatable: c_int;
            let mut offnum: OffsetNumber;
            let minoff: OffsetNumber;
            let mut maxoff: OffsetNumber;
            let mut nhtidsdead: c_int;
            let mut nhtidslive: c_int;
            let deletable_p: *mut OffsetNumber = deletable.as_mut_ptr() as *mut OffsetNumber;
            let updatable_p: *mut BTVacuumPosting = updatable.as_mut_ptr() as *mut BTVacuumPosting;

            /*
             * Trade in the initial read lock for a full cleanup lock on this
             * page.  We must get such a lock on every leaf page over the course
             * of the vacuum scan, whether or not it actually contains any
             * deletable tuples --- see nbtree/README.
             */
            _bt_upgradelockbufcleanup(rel, buf);

            /*
             * Check whether we need to backtrack to earlier pages.  What we are
             * concerned about is a page split that happened since we started the
             * vacuum scan.  If the split moved tuples on the right half of the
             * split (i.e. the tuples that sort high) to a block that we already
             * passed over, then we might have missed the tuples.  We need to
             * backtrack now.  (Must do this before possibly clearing btpo_cycleid
             * or deleting scanblkno page below!)
             */
            if (*vstate).cycleid != 0
                && (*opaque).btpo_cycleid == (*vstate).cycleid
                && ((*opaque).btpo_flags as c_int & BTP_SPLIT_END) == 0
                && P_RIGHTMOST(opaque) == 0
                && (*opaque).btpo_next < scanblkno
            {
                backtrack_to = (*opaque).btpo_next;
            }

            ndeletable = 0;
            nupdatable = 0;
            minoff = P_FIRSTDATAKEY(opaque) as OffsetNumber;
            maxoff = PageGetMaxOffsetNumber(page);
            nhtidsdead = 0;
            nhtidslive = 0;
            if callback.is_some() {
                /* btbulkdelete callback tells us what to delete (or update) */
                offnum = minoff;
                while offnum <= maxoff {
                    let itup: IndexTuple;

                    itup = PageGetItem(page, PageGetItemId(page, offnum)) as IndexTuple;

                    Assert!(!BTreeTupleIsPivot(itup));
                    if !BTreeTupleIsPosting(itup) {
                        /* Regular tuple, standard table TID representation */
                        if callback.unwrap_unchecked()(&raw mut (*itup).t_tid, callback_state) {
                            /* deletable[ndeletable++] = offnum; */
                            *deletable_p.offset(ndeletable as isize) = offnum;
                            ndeletable += 1;
                            nhtidsdead += 1;
                        } else {
                            nhtidslive += 1;
                        }
                    } else {
                        let vacposting: BTVacuumPosting;
                        let mut nremaining: c_int = 0;

                        /* Posting list tuple */
                        vacposting = btreevacuumposting(vstate, itup, offnum, &raw mut nremaining);
                        if vacposting.is_null() {
                            /*
                             * All table TIDs from the posting tuple remain, so no
                             * delete or update required
                             */
                            Assert!(nremaining == BTreeTupleGetNPosting(itup) as c_int);
                        } else if nremaining > 0 {
                            /*
                             * Store metadata about posting list tuple in
                             * updatable array for entire page.  Existing tuple
                             * will be updated during the later call to
                             * _bt_delitems_vacuum().
                             */
                            Assert!(nremaining < BTreeTupleGetNPosting(itup) as c_int);
                            /* updatable[nupdatable++] = vacposting; */
                            *updatable_p.offset(nupdatable as isize) = vacposting;
                            nupdatable += 1;
                            nhtidsdead = nhtidsdead.wrapping_add(
                                (BTreeTupleGetNPosting(itup) as c_int).wrapping_sub(nremaining),
                            );
                        } else {
                            /*
                             * All table TIDs from the posting list must be
                             * deleted.  We'll delete the index tuple completely
                             * (no update required).
                             */
                            Assert!(nremaining == 0);
                            /* deletable[ndeletable++] = offnum; */
                            *deletable_p.offset(ndeletable as isize) = offnum;
                            ndeletable += 1;
                            nhtidsdead =
                                nhtidsdead.wrapping_add(BTreeTupleGetNPosting(itup) as c_int);
                            pfree(vacposting as *mut c_void);
                        }

                        nhtidslive = nhtidslive.wrapping_add(nremaining);
                    }
                    offnum = OffsetNumberNext(offnum);
                }
            }

            /*
             * Apply any needed deletes or updates.  We issue just one
             * _bt_delitems_vacuum() call per page, so as to minimize WAL traffic.
             */
            if ndeletable > 0 || nupdatable > 0 {
                Assert!(nhtidsdead >= ndeletable + nupdatable);
                _bt_delitems_vacuum(rel, buf, deletable_p, ndeletable, updatable_p, nupdatable);

                (*stats).tuples_removed += nhtidsdead as f64;
                /* must recompute maxoff */
                maxoff = PageGetMaxOffsetNumber(page);

                /* can't leak memory here */
                let mut i: c_int = 0;
                while i < nupdatable {
                    pfree(*updatable_p.offset(i as isize) as *mut c_void);
                    i += 1;
                }
            } else {
                /*
                 * If the leaf page has been split during this vacuum cycle, it
                 * seems worth expending a write to clear btpo_cycleid even if we
                 * don't have any deletions to do.  (If we do, _bt_delitems_vacuum
                 * takes care of this.)  This ensures we won't process the page
                 * again.
                 *
                 * We treat this like a hint-bit update because there's no need to
                 * WAL-log it.
                 */
                Assert!(nhtidsdead == 0);
                if (*vstate).cycleid != 0 && (*opaque).btpo_cycleid == (*vstate).cycleid {
                    (*opaque).btpo_cycleid = 0;
                    MarkBufferDirtyHint(buf, true);
                }
            }

            /*
             * If the leaf page is now empty, try to delete it; else count the
             * live tuples (live table TIDs in posting lists are counted as
             * separate live tuples).  We don't delete when backtracking, though,
             * since that would require teaching _bt_pagedel() about backtracking
             * (doesn't seem worth adding more complexity to deal with that).
             *
             * We don't count the number of live TIDs during cleanup-only calls to
             * btvacuumscan (i.e. when callback is not set).  We count the number
             * of index tuples directly instead.  This avoids the expense of
             * directly examining all of the tuples on each page.  VACUUM will
             * treat num_index_tuples as an estimate in cleanup-only case, so it
             * doesn't matter that this underestimates num_index_tuples
             * significantly in some cases.
             */
            if minoff > maxoff {
                attempt_pagedel = blkno == scanblkno;
            } else if callback.is_some() {
                (*stats).num_index_tuples += nhtidslive as f64;
            } else {
                /* two uint16 promoted to int, minoff <= maxoff */
                (*stats).num_index_tuples += (maxoff as c_int - minoff as c_int + 1) as f64;
            }

            Assert!(!attempt_pagedel || nhtidslive == 0);
        }

        if attempt_pagedel {
            let oldcontext: MemoryContext;

            /* Run pagedel in a temp context to avoid memory leakage */
            MemoryContextReset((*vstate).pagedelcontext);
            oldcontext = MemoryContextSwitchTo((*vstate).pagedelcontext);

            /*
             * _bt_pagedel maintains the bulk delete stats on our behalf;
             * pages_newly_deleted and pages_deleted are likely to be incremented
             * during call
             */
            Assert!(blkno == scanblkno);
            _bt_pagedel(rel, buf, vstate);

            MemoryContextSwitchTo(oldcontext);
            /* pagedel released buffer, so we shouldn't */
        } else {
            _bt_relbuf(rel, buf);
        }

        if backtrack_to != P_NONE as BlockNumber {
            blkno = backtrack_to;

            /* check for vacuum delay while not holding any buffer lock */
            vacuum_delay_point(false);

            /*
             * We can't use _bt_getbuf() here because it always applies
             * _bt_checkpage(), which will barf on an all-zero page. We want to
             * recycle all-zero pages, not fail.  Also, we want to use a
             * nondefault buffer access strategy.
             */
            buf = ReadBufferExtended(rel, MAIN_FORKNUM, blkno, RBM_NORMAL, (*info).strategy);
            continue 'backtrack; /* goto backtrack; */
        }

        break;
    }

    scanblkno
}

/*
 * btreevacuumposting --- determine TIDs still needed in posting list
 *
 * Returns metadata describing how to build replacement tuple without the TIDs
 * that VACUUM needs to delete.  Returned value is NULL in the common case
 * where no changes are needed to caller's posting list tuple (we avoid
 * allocating memory here as an optimization).
 *
 * The number of TIDs that should remain in the posting list tuple is set for
 * caller in *nremaining.
 */
unsafe fn btreevacuumposting(
    vstate: *mut BTVacState,
    posting: IndexTuple,
    updatedoffset: OffsetNumber,
    nremaining: *mut c_int,
) -> BTVacuumPosting {
    let mut live: c_int = 0;
    let nitem: c_int = BTreeTupleGetNPosting(posting) as c_int;
    let items: ItemPointer = BTreeTupleGetPosting(posting);
    let mut vacposting: BTVacuumPosting = null_mut();

    let mut i: c_int = 0;
    while i < nitem {
        if !(*vstate).callback.unwrap_unchecked()(
            items.offset(i as isize),
            (*vstate).callback_state,
        ) {
            /* Live table TID */
            live += 1;
        } else if vacposting.is_null() {
            /*
             * First dead table TID encountered.
             *
             * It's now clear that we need to delete one or more dead table
             * TIDs, so start maintaining metadata describing how to update
             * existing posting list tuple.
             */
            /* nitem * sizeof(uint16): the int is converted to size_t */
            vacposting = palloc(
                offset_of!(BTVacuumPostingData, deletetids)
                    .wrapping_add((nitem as Size).wrapping_mul(size_of::<uint16>())),
            ) as BTVacuumPosting;

            (*vacposting).itup = posting;
            (*vacposting).updatedoffset = updatedoffset;
            (*vacposting).ndeletedtids = 0;
            /* vacposting->deletetids[vacposting->ndeletedtids++] = i; */
            *(&raw mut (*vacposting).deletetids as *mut uint16)
                .offset((*vacposting).ndeletedtids as isize) = i as uint16;
            (*vacposting).ndeletedtids += 1;
        } else {
            /* Second or subsequent dead table TID */
            /* vacposting->deletetids[vacposting->ndeletedtids++] = i; */
            *(&raw mut (*vacposting).deletetids as *mut uint16)
                .offset((*vacposting).ndeletedtids as isize) = i as uint16;
            (*vacposting).ndeletedtids += 1;
        }
        i += 1;
    }

    *nremaining = live;
    vacposting
}

/*
 *	btcanreturn() -- Check whether btree indexes support index-only scans.
 *
 * btrees always do, so this is trivial.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btcanreturn(index: Relation, attno: c_int) -> bool {
    let _ = (index, attno);
    true
}

/*
 * btgettreeheight() -- Compute tree height for use by btcostestimate().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn btgettreeheight(rel: Relation) -> c_int {
    _bt_getrootheight(rel)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bttranslatestrategy(
    strategy: StrategyNumber,
    opfamily: Oid,
) -> CompareType {
    let _ = opfamily;
    match strategy as c_int {
        BTLessStrategyNumber => COMPARE_LT,
        BTLessEqualStrategyNumber => COMPARE_LE,
        BTEqualStrategyNumber => COMPARE_EQ,
        BTGreaterEqualStrategyNumber => COMPARE_GE,
        BTGreaterStrategyNumber => COMPARE_GT,
        _ => COMPARE_INVALID,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bttranslatecmptype(cmptype: CompareType, opfamily: Oid) -> StrategyNumber {
    let _ = opfamily;
    match cmptype {
        COMPARE_LT => BTLessStrategyNumber as StrategyNumber,
        COMPARE_LE => BTLessEqualStrategyNumber as StrategyNumber,
        COMPARE_EQ => BTEqualStrategyNumber as StrategyNumber,
        COMPARE_GE => BTGreaterEqualStrategyNumber as StrategyNumber,
        COMPARE_GT => BTGreaterStrategyNumber as StrategyNumber,
        _ => InvalidStrategy,
    }
}
