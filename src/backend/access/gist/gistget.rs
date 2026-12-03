/*-------------------------------------------------------------------------
 *
 * gistget.rs
 *	  fetch tuples from a GiST scan.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/gist/gistget.rs
 *
 * Ported from gistget.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(gistgettuple(_, _));
pg_check_decl!(gistgetbitmap(_, _));
pg_check_decl!(gistcanreturn(_, _));

/* &a[i] for an array member reached through a pointer */
#[inline(always)]
unsafe fn elem<T, const N: usize>(a: *mut [T; N], i: c_int) -> *mut T {
    a.cast::<T>().offset(i as isize)
}

/*
 * gistkillitems() -- set LP_DEAD state for items an indexscan caller has
 * told us were killed.
 *
 * We re-read page here, so it's important to check page LSN. If the page
 * has been modified since the last read (as determined by LSN), we cannot
 * flag any entries because it is possible that the old entry was vacuumed
 * away and the TID was re-used by a completely different heap tuple.
 */
unsafe fn gistkillitems(scan: IndexScanDesc) {
    let so: GISTScanOpaque = (*scan).opaque as GISTScanOpaque;
    let buffer: Buffer;
    let page: Page;
    let mut offnum: OffsetNumber;
    let mut iid: ItemId;
    let mut i: c_int;
    let mut killedsomething: bool = false;

    Assert!((*so).curBlkno != InvalidBlockNumber);
    Assert!(XLogRecPtrIsValid((*so).curPageLSN));
    Assert!(!(*so).killedItems.is_null());

    buffer = ReadBuffer((*scan).indexRelation, (*so).curBlkno);
    if !BufferIsValid(buffer) {
        return;
    }

    LockBuffer(buffer, GIST_SHARE);
    gistcheckpage((*scan).indexRelation, buffer);
    page = BufferGetPage(buffer);

    'unlock: {
        /*
         * If page LSN differs it means that the page was modified since the last
         * read. killedItems could be not valid so LP_DEAD hints applying is not
         * safe.
         */
        if BufferGetLSNAtomic(buffer) != (*so).curPageLSN {
            break 'unlock; /* goto unlock */
        }

        Assert!(GistPageIsLeaf(page) != 0);

        /*
         * Mark all killedItems as dead. We need no additional recheck, because,
         * if page was modified, curPageLSN must have changed.
         */
        i = 0;
        while i < (*so).numKilled {
            if !killedsomething {
                /*
                 * Use the hint bit infrastructure to check if we can update the
                 * page while just holding a share lock. If we are not allowed,
                 * there's no point continuing.
                 */
                if !BufferBeginSetHintBits(buffer) {
                    break 'unlock; /* goto unlock */
                }
            }

            offnum = *(*so).killedItems.offset(i as isize);
            iid = PageGetItemId(page, offnum);
            ItemIdMarkDead(iid);
            killedsomething = true;
            i += 1;
        }

        if killedsomething {
            GistMarkPageHasGarbage(page);
            BufferFinishSetHintBits(buffer, true, true);
        }
    }

    /* unlock: */
    UnlockReleaseBuffer(buffer);

    /*
     * Always reset the scan state, so we don't look for same items on other
     * pages.
     */
    (*so).numKilled = 0;
}

/*
 * gistindex_keytest() -- does this index tuple satisfy the scan key(s)?
 *
 * The index tuple might represent either a heap tuple or a lower index page,
 * depending on whether the containing page is a leaf page or not.
 *
 * On success return for a heap tuple, *recheck_p is set to indicate whether
 * the quals need to be rechecked.  We recheck if any of the consistent()
 * functions request it.  recheck is not interesting when examining a non-leaf
 * entry, since we must visit the lower index page if there's any doubt.
 * Similarly, *recheck_distances_p is set to indicate whether the distances
 * need to be rechecked, and it is also ignored for non-leaf entries.
 *
 * If we are doing an ordered scan, so->distances[] is filled with distance
 * data from the distance() functions before returning success.
 *
 * We must decompress the key in the IndexTuple before passing it to the
 * sk_funcs (which actually are the opclass Consistent or Distance methods).
 *
 * Note that this function is always invoked in a short-lived memory context,
 * so we don't need to worry about cleaning up allocated memory, either here
 * or in the implementation of any Consistent or Distance methods.
 */
unsafe fn gistindex_keytest(
    scan: IndexScanDesc,
    tuple: IndexTuple,
    page: Page,
    offset: OffsetNumber,
    recheck_p: *mut bool,
    recheck_distances_p: *mut bool,
) -> bool {
    pg_func!(gistindex_keytest);
    let so: GISTScanOpaque = (*scan).opaque as GISTScanOpaque;
    let giststate: *mut GISTSTATE = (*so).giststate;
    let mut key: ScanKey = (*scan).keyData;
    let mut keySize: c_int = (*scan).numberOfKeys;
    let mut distance_p: *mut IndexOrderByDistance;
    let r: Relation = (*scan).indexRelation;

    *recheck_p = false;
    *recheck_distances_p = false;

    /*
     * If it's a leftover invalid tuple from pre-9.1, treat it as a match with
     * minimum possible distances.  This means we'll always follow it to the
     * referenced page.
     */
    if GistTupleIsInvalid(tuple) {
        let mut i: c_int;

        if GistPageIsLeaf(page) != 0 {
            /* shouldn't happen */
            elog!(ERROR, "invalid GiST tuple found on leaf page");
        }
        i = 0;
        while i < (*scan).numberOfOrderBys {
            (*(*so).distances.offset(i as isize)).value = -get_float8_infinity();
            (*(*so).distances.offset(i as isize)).isnull = false;
            i += 1;
        }
        return true;
    }

    /* Check whether it matches according to the Consistent functions */
    while keySize > 0 {
        let datum: Datum;
        let mut isNull: bool = false; /* uninitialized in the C */

        datum = index_getattr(
            tuple,
            (*key).sk_attno as c_int,
            (*giststate).leafTupdesc,
            &raw mut isNull,
        );

        if ((*key).sk_flags & SK_ISNULL) != 0 {
            /*
             * On non-leaf page we can't conclude that child hasn't NULL
             * values because of assumption in GiST: union (VAL, NULL) is VAL.
             * But if on non-leaf page key IS NULL, then all children are
             * NULL.
             */
            if ((*key).sk_flags & SK_SEARCHNULL) != 0 {
                if GistPageIsLeaf(page) != 0 && !isNull {
                    return false;
                }
            } else {
                Assert!(((*key).sk_flags & SK_SEARCHNOTNULL) != 0);
                if isNull {
                    return false;
                }
            }
        } else if isNull {
            return false;
        } else {
            let test: Datum;
            let mut recheck: bool;
            let mut de: GISTENTRY = zeroed(); /* uninitialized in the C */

            gistdentryinit(
                giststate,
                (*key).sk_attno as c_int - 1,
                &raw mut de,
                datum,
                r,
                page,
                offset,
                false,
                isNull,
            );

            /*
             * Call the Consistent function to evaluate the test.  The
             * arguments are the index datum (as a GISTENTRY*), the comparison
             * datum, the comparison operator's strategy number and subtype
             * from pg_amop, and the recheck flag.
             *
             * (Presently there's no need to pass the subtype since it'll
             * always be zero, but might as well pass it for possible future
             * use.)
             *
             * We initialize the recheck flag to true (the safest assumption)
             * in case the Consistent function forgets to set it.
             */
            recheck = true;

            test = FunctionCall5Coll(
                &raw mut (*key).sk_func,
                (*key).sk_collation,
                PointerGetDatum(&raw mut de),
                (*key).sk_argument,
                UInt16GetDatum((*key).sk_strategy),
                ObjectIdGetDatum((*key).sk_subtype),
                PointerGetDatum(&raw mut recheck),
            );

            if !DatumGetBool(test) {
                return false;
            }
            *recheck_p |= recheck;
        }

        key = key.add(1);
        keySize -= 1;
    }

    /* OK, it passes --- now let's compute the distances */
    key = (*scan).orderByData;
    distance_p = (*so).distances;
    keySize = (*scan).numberOfOrderBys;
    while keySize > 0 {
        let datum: Datum;
        let mut isNull: bool = false; /* uninitialized in the C */

        datum = index_getattr(
            tuple,
            (*key).sk_attno as c_int,
            (*giststate).leafTupdesc,
            &raw mut isNull,
        );

        if ((*key).sk_flags & SK_ISNULL) != 0 || isNull {
            /* Assume distance computes as null */
            (*distance_p).value = 0.0;
            (*distance_p).isnull = true;
        } else {
            let dist: Datum;
            let mut recheck: bool;
            let mut de: GISTENTRY = zeroed(); /* uninitialized in the C */

            gistdentryinit(
                giststate,
                (*key).sk_attno as c_int - 1,
                &raw mut de,
                datum,
                r,
                page,
                offset,
                false,
                isNull,
            );

            /*
             * Call the Distance function to evaluate the distance.  The
             * arguments are the index datum (as a GISTENTRY*), the comparison
             * datum, the ordering operator's strategy number and subtype from
             * pg_amop, and the recheck flag.
             *
             * (Presently there's no need to pass the subtype since it'll
             * always be zero, but might as well pass it for possible future
             * use.)
             *
             * If the function sets the recheck flag, the returned distance is
             * a lower bound on the true distance and needs to be rechecked.
             * We initialize the flag to 'false'.  This flag was added in
             * version 9.5; distance functions written before that won't know
             * about the flag, but are expected to never be lossy.
             */
            recheck = false;
            dist = FunctionCall5Coll(
                &raw mut (*key).sk_func,
                (*key).sk_collation,
                PointerGetDatum(&raw mut de),
                (*key).sk_argument,
                UInt16GetDatum((*key).sk_strategy),
                ObjectIdGetDatum((*key).sk_subtype),
                PointerGetDatum(&raw mut recheck),
            );
            *recheck_distances_p |= recheck;
            (*distance_p).value = DatumGetFloat8(dist);
            (*distance_p).isnull = false;
        }

        key = key.add(1);
        distance_p = distance_p.add(1);
        keySize -= 1;
    }

    true
}

/*
 * Scan all items on the GiST index page identified by *pageItem, and insert
 * them into the queue (or directly to output areas)
 *
 * scan: index scan we are executing
 * pageItem: search queue item identifying an index page to scan
 * myDistances: distances array associated with pageItem, or NULL at the root
 * tbm: if not NULL, gistgetbitmap's output bitmap
 * ntids: if not NULL, gistgetbitmap's output tuple counter
 *
 * If tbm/ntids aren't NULL, we are doing an amgetbitmap scan, and heap
 * tuples should be reported directly into the bitmap.  If they are NULL,
 * we're doing a plain or ordered indexscan.  For a plain indexscan, heap
 * tuple TIDs are returned into so->pageData[].  For an ordered indexscan,
 * heap tuple TIDs are pushed into individual search queue items.  In an
 * index-only scan, reconstructed index tuples are returned along with the
 * TIDs.
 *
 * If we detect that the index page has split since we saw its downlink
 * in the parent, we push its new right sibling onto the queue so the
 * sibling will be processed next.
 */
unsafe fn gistScanPage(
    scan: IndexScanDesc,
    pageItem: *mut GISTSearchItem,
    myDistances: *mut IndexOrderByDistance,
    tbm: *mut TIDBitmap,
    ntids: *mut int64,
) {
    let so: GISTScanOpaque = (*scan).opaque as GISTScanOpaque;
    let giststate: *mut GISTSTATE = (*so).giststate;
    let r: Relation = (*scan).indexRelation;
    let buffer: Buffer;
    let page: Page;
    let opaque: GISTPageOpaque;
    let maxoff: OffsetNumber;
    let mut i: OffsetNumber;
    let mut oldcxt: MemoryContext;

    Assert!(!GISTSearchItemIsHeap(pageItem));

    buffer = ReadBuffer((*scan).indexRelation, (*pageItem).blkno);
    LockBuffer(buffer, GIST_SHARE);
    PredicateLockPage(r, BufferGetBlockNumber(buffer), (*scan).xs_snapshot);
    gistcheckpage((*scan).indexRelation, buffer);
    page = BufferGetPage(buffer);
    opaque = GistPageGetOpaque(page);

    /*
     * Check if we need to follow the rightlink. We need to follow it if the
     * page was concurrently split since we visited the parent (in which case
     * parentlsn < nsn), or if the system crashed after a page split but
     * before the downlink was inserted into the parent.
     */
    if XLogRecPtrIsValid((*pageItem).data.parentlsn)
        && (GistFollowRight(page) != 0 || (*pageItem).data.parentlsn < GistPageGetNSN(page))
        && (*opaque).rightlink != InvalidBlockNumber
    /* sanity check */
    {
        /* There was a page split, follow right link to add pages */
        let item: *mut GISTSearchItem;

        /* This can't happen when starting at the root */
        Assert!(!myDistances.is_null());

        oldcxt = MemoryContextSwitchTo((*so).queueCxt);

        /* Create new GISTSearchItem for the right sibling index page */
        item =
            palloc(SizeOfGISTSearchItem((*scan).numberOfOrderBys as usize)) as *mut GISTSearchItem;
        (*item).blkno = (*opaque).rightlink;
        (*item).data.parentlsn = (*pageItem).data.parentlsn;

        /* Insert it into the queue using same distances as for this page */
        memcpy(
            (*item).distances.as_mut_ptr().cast(),
            myDistances.cast(),
            size_of::<IndexOrderByDistance>().wrapping_mul((*scan).numberOfOrderBys as usize),
        );

        pairingheap_add((*so).queue, &raw mut (*item).phNode);

        MemoryContextSwitchTo(oldcxt);
    }

    /*
     * Check if the page was deleted after we saw the downlink. There's
     * nothing of interest on a deleted page. Note that we must do this after
     * checking the NSN for concurrent splits! It's possible that the page
     * originally contained some tuples that are visible to us, but was split
     * so that all the visible tuples were moved to another page, and then
     * this page was deleted.
     */
    if GistPageIsDeleted(page) != 0 {
        UnlockReleaseBuffer(buffer);
        return;
    }

    (*so).curPageData = 0;
    (*so).nPageData = (*so).curPageData;
    (*scan).xs_hitup = null_mut(); /* might point into pageDataCxt */
    if !(*so).pageDataCxt.is_null() {
        MemoryContextReset((*so).pageDataCxt);
    }

    /*
     * We save the LSN of the page as we read it, so that we know whether it
     * is safe to apply LP_DEAD hints to the page later. This allows us to
     * drop the pin for MVCC scans, which allows vacuum to avoid blocking.
     */
    (*so).curPageLSN = BufferGetLSNAtomic(buffer);

    /*
     * check all tuples on page
     */
    maxoff = PageGetMaxOffsetNumber(page);
    i = FirstOffsetNumber;
    while i <= maxoff {
        let iid: ItemId = PageGetItemId(page, i);
        let it: IndexTuple;
        let match_: bool;
        let mut recheck: bool = false; /* uninitialized in the C */
        let mut recheck_distances: bool = false; /* uninitialized in the C */

        /*
         * If the scan specifies not to return killed tuples, then we treat a
         * killed tuple as not passing the qual.
         */
        if (*scan).ignore_killed_tuples && ItemIdIsDead(iid) {
            Assert!(GistPageIsLeaf(page) != 0);
            i = OffsetNumberNext(i);
            continue;
        }

        it = PageGetItem(page, iid) as IndexTuple;

        /*
         * Must call gistindex_keytest in tempCxt, and clean up any leftover
         * junk afterward.
         */
        oldcxt = MemoryContextSwitchTo((*(*so).giststate).tempCxt);

        match_ = gistindex_keytest(
            scan,
            it,
            page,
            i,
            &raw mut recheck,
            &raw mut recheck_distances,
        );

        MemoryContextSwitchTo(oldcxt);
        MemoryContextReset((*(*so).giststate).tempCxt);

        /* Ignore tuple if it doesn't match */
        if !match_ {
            i = OffsetNumberNext(i);
            continue;
        }

        if !tbm.is_null() && GistPageIsLeaf(page) != 0 {
            /*
             * getbitmap scan, so just push heap tuple TIDs into the bitmap
             * without worrying about ordering
             */
            tbm_add_tuples(tbm, &raw mut (*it).t_tid, 1, recheck);
            *ntids = (*ntids).wrapping_add(1);
        } else if (*scan).numberOfOrderBys == 0 && GistPageIsLeaf(page) != 0 {
            /*
             * Non-ordered scan, so report tuples in so->pageData[]
             */
            (*elem(&raw mut (*so).pageData, (*so).nPageData as c_int)).heapPtr = (*it).t_tid;
            (*elem(&raw mut (*so).pageData, (*so).nPageData as c_int)).recheck = recheck;
            (*elem(&raw mut (*so).pageData, (*so).nPageData as c_int)).offnum = i;

            /*
             * In an index-only scan, also fetch the data from the tuple.  The
             * reconstructed tuples are stored in pageDataCxt.
             */
            if (*scan).xs_want_itup {
                oldcxt = MemoryContextSwitchTo((*so).pageDataCxt);
                (*elem(&raw mut (*so).pageData, (*so).nPageData as c_int)).recontup =
                    gistFetchTuple(giststate, r, it);
                MemoryContextSwitchTo(oldcxt);
            }
            (*so).nPageData += 1;
        } else {
            /*
             * Must push item into search queue.  We get here for any lower
             * index page, and also for heap tuples if doing an ordered
             * search.
             */
            let item: *mut GISTSearchItem;
            let nOrderBys: c_int = (*scan).numberOfOrderBys;

            oldcxt = MemoryContextSwitchTo((*so).queueCxt);

            /* Create new GISTSearchItem for this item */
            item = palloc(SizeOfGISTSearchItem((*scan).numberOfOrderBys as usize))
                as *mut GISTSearchItem;

            if GistPageIsLeaf(page) != 0 {
                /* Creating heap-tuple GISTSearchItem */
                (*item).blkno = InvalidBlockNumber;
                (*item).data.heap.heapPtr = (*it).t_tid;
                (*item).data.heap.recheck = recheck;
                (*item).data.heap.recheckDistances = recheck_distances;

                /*
                 * In an index-only scan, also fetch the data from the tuple.
                 */
                if (*scan).xs_want_itup {
                    (*item).data.heap.recontup = gistFetchTuple(giststate, r, it);
                }
            } else {
                /* Creating index-page GISTSearchItem */
                (*item).blkno = ItemPointerGetBlockNumber(&raw const (*it).t_tid);

                /*
                 * LSN of current page is lsn of parent page for child. We
                 * only have a shared lock, so we need to get the LSN
                 * atomically.
                 */
                (*item).data.parentlsn = BufferGetLSNAtomic(buffer);
            }

            /* Insert it into the queue using new distance data */
            memcpy(
                (*item).distances.as_mut_ptr().cast(),
                (*so).distances.cast(),
                size_of::<IndexOrderByDistance>().wrapping_mul(nOrderBys as usize),
            );

            pairingheap_add((*so).queue, &raw mut (*item).phNode);

            MemoryContextSwitchTo(oldcxt);
        }
        i = OffsetNumberNext(i);
    }

    UnlockReleaseBuffer(buffer);
}

/*
 * Extract next item (in order) from search queue
 *
 * Returns a GISTSearchItem or NULL.  Caller must pfree item when done with it.
 */
unsafe fn getNextGISTSearchItem(so: GISTScanOpaque) -> *mut GISTSearchItem {
    let item: *mut GISTSearchItem;

    if !pairingheap_is_empty((*so).queue) {
        item = pairingheap_remove_first((*so).queue) as *mut GISTSearchItem;
    } else {
        /* Done when both heaps are empty */
        item = null_mut();
    }

    /* Return item; caller is responsible to pfree it */
    item
}

/*
 * Fetch next heap tuple in an ordered search
 */
unsafe fn getNextNearest(scan: IndexScanDesc) -> bool {
    let so: GISTScanOpaque = (*scan).opaque as GISTScanOpaque;
    let mut res: bool = false;

    if !(*scan).xs_hitup.is_null() {
        /* free previously returned tuple */
        pfree((*scan).xs_hitup.cast());
        (*scan).xs_hitup = null_mut();
    }

    loop {
        let item: *mut GISTSearchItem = getNextGISTSearchItem(so);

        if item.is_null() {
            break;
        }

        if GISTSearchItemIsHeap(item) {
            /* found a heap item at currently minimal distance */
            (*scan).xs_heaptid = (*item).data.heap.heapPtr;
            (*scan).xs_recheck = (*item).data.heap.recheck;

            index_store_float8_orderby_distances(
                scan,
                (*so).orderByTypes,
                (*item).distances.as_mut_ptr(),
                (*item).data.heap.recheckDistances,
            );

            /* in an index-only scan, also return the reconstructed tuple. */
            if (*scan).xs_want_itup {
                (*scan).xs_hitup = (*item).data.heap.recontup;
            }
            res = true;
        } else {
            /* visit an index page, extract its items into queue */
            CHECK_FOR_INTERRUPTS();

            gistScanPage(
                scan,
                item,
                (*item).distances.as_mut_ptr(),
                null_mut(),
                null_mut(),
            );
        }

        pfree(item.cast());

        if res {
            break;
        }
    }

    res
}

/*
 * gistgettuple() -- Get the next tuple in the scan
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistgettuple(scan: IndexScanDesc, dir: ScanDirection) -> bool {
    pg_func!(gistgettuple);
    let so: GISTScanOpaque = (*scan).opaque as GISTScanOpaque;

    if dir != ForwardScanDirection {
        elog!(ERROR, "GiST only supports forward scan direction");
    }

    if !(*so).qual_ok {
        return false;
    }

    if (*so).firstCall {
        /* Begin the scan by processing the root page */
        let mut fakeItem: GISTSearchItem = zeroed(); /* uninitialized in the C */

        pgstat_count_index_scan((*scan).indexRelation);
        if !(*scan).instrument.is_null() {
            (*(*scan).instrument).nsearches = (*(*scan).instrument).nsearches.wrapping_add(1);
        }

        (*so).firstCall = false;
        (*so).nPageData = 0;
        (*so).curPageData = (*so).nPageData;
        (*scan).xs_hitup = null_mut();
        if !(*so).pageDataCxt.is_null() {
            MemoryContextReset((*so).pageDataCxt);
        }

        fakeItem.blkno = GIST_ROOT_BLKNO as BlockNumber;
        memset(
            (&raw mut fakeItem.data.parentlsn).cast(),
            0,
            size_of::<GistNSN>(),
        );
        gistScanPage(scan, &raw mut fakeItem, null_mut(), null_mut(), null_mut());
    }

    if (*scan).numberOfOrderBys > 0 {
        /* Must fetch tuples in strict distance order */
        getNextNearest(scan)
    } else {
        /* Fetch tuples index-page-at-a-time */
        loop {
            if (*so).curPageData < (*so).nPageData {
                if (*scan).kill_prior_tuple && (*so).curPageData > 0 {
                    if (*so).killedItems.is_null() {
                        let oldCxt: MemoryContext =
                            MemoryContextSwitchTo((*(*so).giststate).scanCxt);

                        (*so).killedItems = palloc(
                            (MaxIndexTuplesPerPage as usize)
                                .wrapping_mul(size_of::<OffsetNumber>()),
                        ) as *mut OffsetNumber;

                        MemoryContextSwitchTo(oldCxt);
                    }
                    if (*so).numKilled < MaxIndexTuplesPerPage {
                        *(*so).killedItems.offset((*so).numKilled as isize) =
                            (*elem(&raw mut (*so).pageData, (*so).curPageData as c_int - 1)).offnum;
                        (*so).numKilled += 1;
                    }
                }
                /* continuing to return tuples from a leaf page */
                (*scan).xs_heaptid =
                    (*elem(&raw mut (*so).pageData, (*so).curPageData as c_int)).heapPtr;
                (*scan).xs_recheck =
                    (*elem(&raw mut (*so).pageData, (*so).curPageData as c_int)).recheck;

                /* in an index-only scan, also return the reconstructed tuple */
                if (*scan).xs_want_itup {
                    (*scan).xs_hitup =
                        (*elem(&raw mut (*so).pageData, (*so).curPageData as c_int)).recontup;
                }

                (*so).curPageData += 1;

                return true;
            }

            /*
             * Check the last returned tuple and add it to killedItems if
             * necessary
             */
            if (*scan).kill_prior_tuple
                && (*so).curPageData > 0
                && (*so).curPageData == (*so).nPageData
            {
                if (*so).killedItems.is_null() {
                    let oldCxt: MemoryContext = MemoryContextSwitchTo((*(*so).giststate).scanCxt);

                    (*so).killedItems = palloc(
                        (MaxIndexTuplesPerPage as usize).wrapping_mul(size_of::<OffsetNumber>()),
                    ) as *mut OffsetNumber;

                    MemoryContextSwitchTo(oldCxt);
                }
                if (*so).numKilled < MaxIndexTuplesPerPage {
                    *(*so).killedItems.offset((*so).numKilled as isize) =
                        (*elem(&raw mut (*so).pageData, (*so).curPageData as c_int - 1)).offnum;
                    (*so).numKilled += 1;
                }
            }
            /* find and process the next index page */
            loop {
                let item: *mut GISTSearchItem;

                if (*so).curBlkno != InvalidBlockNumber && (*so).numKilled > 0 {
                    gistkillitems(scan);
                }

                item = getNextGISTSearchItem(so);

                if item.is_null() {
                    return false;
                }

                CHECK_FOR_INTERRUPTS();

                /* save current item BlockNumber for next gistkillitems() call */
                Assert!((*so).numKilled == 0);
                (*so).curBlkno = (*item).blkno;

                /*
                 * While scanning a leaf page, ItemPointers of matching heap
                 * tuples are stored in so->pageData.  If there are any on
                 * this page, we fall out of the inner "do" and loop around to
                 * return them.
                 */
                gistScanPage(
                    scan,
                    item,
                    (*item).distances.as_mut_ptr(),
                    null_mut(),
                    null_mut(),
                );

                pfree(item.cast());

                if (*so).nPageData != 0 {
                    break;
                }
            }
        }
    }
}

/*
 * gistgetbitmap() -- Get a bitmap of all heap tuple locations
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistgetbitmap(scan: IndexScanDesc, tbm: *mut TIDBitmap) -> int64 {
    let so: GISTScanOpaque = (*scan).opaque as GISTScanOpaque;
    let mut ntids: int64 = 0;
    let mut fakeItem: GISTSearchItem = zeroed(); /* uninitialized in the C */

    if !(*so).qual_ok {
        return 0;
    }

    pgstat_count_index_scan((*scan).indexRelation);
    if !(*scan).instrument.is_null() {
        (*(*scan).instrument).nsearches = (*(*scan).instrument).nsearches.wrapping_add(1);
    }

    /* Begin the scan by processing the root page */
    (*so).nPageData = 0;
    (*so).curPageData = (*so).nPageData;
    (*scan).xs_hitup = null_mut();
    if !(*so).pageDataCxt.is_null() {
        MemoryContextReset((*so).pageDataCxt);
    }

    fakeItem.blkno = GIST_ROOT_BLKNO as BlockNumber;
    memset(
        (&raw mut fakeItem.data.parentlsn).cast(),
        0,
        size_of::<GistNSN>(),
    );
    gistScanPage(scan, &raw mut fakeItem, null_mut(), tbm, &raw mut ntids);

    /*
     * While scanning a leaf page, ItemPointers of matching heap tuples will
     * be stored directly into tbm, so we don't need to deal with them here.
     */
    loop {
        let item: *mut GISTSearchItem = getNextGISTSearchItem(so);

        if item.is_null() {
            break;
        }

        CHECK_FOR_INTERRUPTS();

        gistScanPage(
            scan,
            item,
            (*item).distances.as_mut_ptr(),
            tbm,
            &raw mut ntids,
        );

        pfree(item.cast());
    }

    ntids
}

/*
 * Can we do index-only scans on the given index column?
 *
 * Opclasses that implement a fetch function support index-only scans.
 * Opclasses without compression functions also support index-only scans.
 * Included attributes always can be fetched for index-only scans.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C's if/else */
pub unsafe extern "C" fn gistcanreturn(index: Relation, attno: c_int) -> bool {
    if attno > IndexRelationGetNumberOfKeyAttributes(index) as c_int
        || OidIsValid(index_getprocid(
            index,
            attno as AttrNumber,
            GIST_FETCH_PROC as uint16,
        ))
        || !OidIsValid(index_getprocid(
            index,
            attno as AttrNumber,
            GIST_COMPRESS_PROC as uint16,
        ))
    {
        true
    } else {
        false
    }
}
