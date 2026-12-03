/*-------------------------------------------------------------------------
 *
 * spgvacuum.rs
 *	  vacuum for SP-GiST
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spgvacuum.rs
 *
 * Ported from spgvacuum.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uint, c_void};
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(spgbulkdelete(_, _, _, _));
pg_check_decl!(spgvacuumcleanup(_, _));

/* Entry in pending-list of TIDs we need to revisit */
#[repr(C)]
struct spgVacPendingItem {
    tid: ItemPointerData,         /* redirection target to visit */
    done: bool,                   /* have we dealt with this? */
    next: *mut spgVacPendingItem, /* list link */
}

/* layout of the C struct (sizeof/offsetof compiled against the 19.0 headers) */
const _: () = {
    assert!(size_of::<spgVacPendingItem>() == 16);
    assert!(offset_of!(spgVacPendingItem, tid) == 0);
    assert!(offset_of!(spgVacPendingItem, done) == 6);
    assert!(offset_of!(spgVacPendingItem, next) == 8);
};

/* Local state for vacuum operations */
#[repr(C)]
struct spgBulkDeleteState {
    /* Parameters passed in to spgvacuumscan */
    info: *mut IndexVacuumInfo,
    stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,

    /* Additional working state */
    spgstate: SpGistState, /* for SPGiST operations that need one */
    pendingList: *mut spgVacPendingItem, /* TIDs we need to (re)visit */
    myXmin: TransactionId, /* for detecting newly-added redirects */
    lastFilledBlock: BlockNumber, /* last non-deletable block */
}

/* layout of the C struct (sizeof/offsetof compiled against the 19.0 headers) */
const _: () = {
    assert!(size_of::<spgBulkDeleteState>() == 144);
    assert!(offset_of!(spgBulkDeleteState, info) == 0);
    assert!(offset_of!(spgBulkDeleteState, stats) == 8);
    assert!(offset_of!(spgBulkDeleteState, callback) == 16);
    assert!(offset_of!(spgBulkDeleteState, callback_state) == 24);
    assert!(offset_of!(spgBulkDeleteState, spgstate) == 32);
    assert!(offset_of!(spgBulkDeleteState, pendingList) == 128);
    assert!(offset_of!(spgBulkDeleteState, myXmin) == 136);
    assert!(offset_of!(spgBulkDeleteState, lastFilledBlock) == 140);
};

/*
 * Add TID to pendingList, but only if not already present.
 *
 * Note that new items are always appended at the end of the list; this
 * ensures that scans of the list don't miss items added during the scan.
 */
unsafe fn spgAddPendingTID(bds: *mut spgBulkDeleteState, tid: *const ItemPointerData) {
    let mut pitem: *mut spgVacPendingItem;
    let mut listLink: *mut *mut spgVacPendingItem;

    /* search the list for pre-existing entry */
    listLink = &raw mut (*bds).pendingList;
    while !(*listLink).is_null() {
        pitem = *listLink;
        if ItemPointerEquals(tid, &raw const (*pitem).tid) {
            return; /* already in list, do nothing */
        }
        listLink = &raw mut (*pitem).next;
    }
    /* not there, so append new entry */
    pitem = palloc_object::<spgVacPendingItem>();
    (*pitem).tid = *tid;
    (*pitem).done = false;
    (*pitem).next = null_mut();
    *listLink = pitem;
}

/*
 * Clear pendingList
 */
unsafe fn spgClearPendingList(bds: *mut spgBulkDeleteState) {
    let mut pitem: *mut spgVacPendingItem;
    let mut nitem: *mut spgVacPendingItem;

    pitem = (*bds).pendingList;
    while !pitem.is_null() {
        nitem = (*pitem).next;
        /* All items in list should have been dealt with */
        Assert!((*pitem).done);
        pfree(pitem as *mut c_void);
        pitem = nitem;
    }
    (*bds).pendingList = null_mut();
}

/*
 * Vacuum a regular (non-root) leaf page
 *
 * We must delete tuples that are targeted for deletion by the VACUUM,
 * but not move any tuples that are referenced by outside links; we assume
 * those are the ones that are heads of chains.
 *
 * If we find a REDIRECT that was made by a concurrently-running transaction,
 * we must add its target TID to pendingList.  (We don't try to visit the
 * target immediately, first because we don't want VACUUM locking more than
 * one buffer at a time, and second because the duplicate-filtering logic
 * in spgAddPendingTID is useful to ensure we can't get caught in an infinite
 * loop in the face of continuous concurrent insertions.)
 *
 * If forPending is true, we are examining the page as a consequence of
 * chasing a redirect link, not as part of the normal sequential scan.
 * We still vacuum the page normally, but we don't increment the stats
 * about live tuples; else we'd double-count those tuples, since the page
 * has been or will be visited in the sequential scan as well.
 */
unsafe fn vacuumLeafPage(
    bds: *mut spgBulkDeleteState,
    index: Relation,
    buffer: Buffer,
    forPending: bool,
) {
    pg_func!(vacuumLeafPage);
    let page: Page = BufferGetPage(buffer);
    /* uninitialized in the C */
    let mut xlrec: spgxlogVacuumLeaf = zeroed();
    /* uninitialized in the C */
    let mut toDead: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    /* uninitialized in the C */
    let mut toPlaceholder: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    /* uninitialized in the C */
    let mut moveSrc: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    /* uninitialized in the C */
    let mut moveDest: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    /* uninitialized in the C */
    let mut chainSrc: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    /* uninitialized in the C */
    let mut chainDest: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    /* uninitialized in the C (memset to zero below) */
    let mut predecessor: [OffsetNumber; MaxIndexTuplesPerPage as usize + 1] =
        [0; MaxIndexTuplesPerPage as usize + 1];
    /* uninitialized in the C (memset to zero below) */
    let mut deletable: [bool; MaxIndexTuplesPerPage as usize + 1] =
        [false; MaxIndexTuplesPerPage as usize + 1];
    let mut nDeletable: c_int;
    let mut i: OffsetNumber;
    let max: OffsetNumber = PageGetMaxOffsetNumber(page);

    /* The arrays are indexed by offsets read from the page, through raw pointers. */
    let toDead_p: *mut OffsetNumber = toDead.as_mut_ptr();
    let toPlaceholder_p: *mut OffsetNumber = toPlaceholder.as_mut_ptr();
    let moveSrc_p: *mut OffsetNumber = moveSrc.as_mut_ptr();
    let moveDest_p: *mut OffsetNumber = moveDest.as_mut_ptr();
    let chainSrc_p: *mut OffsetNumber = chainSrc.as_mut_ptr();
    let chainDest_p: *mut OffsetNumber = chainDest.as_mut_ptr();
    let predecessor_p: *mut OffsetNumber = predecessor.as_mut_ptr();
    let deletable_p: *mut bool = deletable.as_mut_ptr();

    memset(
        predecessor_p as *mut c_void,
        0,
        size_of::<[OffsetNumber; MaxIndexTuplesPerPage as usize + 1]>(),
    );
    memset(
        deletable_p as *mut c_void,
        0,
        size_of::<[bool; MaxIndexTuplesPerPage as usize + 1]>(),
    );
    nDeletable = 0;

    /* Scan page, identify tuples to delete, accumulate stats */
    i = FirstOffsetNumber;
    while i <= max {
        let lt: SpGistLeafTuple;

        lt = PageGetItem(page, PageGetItemId(page, i)) as SpGistLeafTuple;
        if SpGistLeafTupleData::tupstate_raw(lt) as c_int == SPGIST_LIVE {
            Assert!(ItemPointerIsValid(&raw const (*lt).heapPtr));

            if (*bds).callback.unwrap_unchecked()(&raw mut (*lt).heapPtr, (*bds).callback_state) {
                (*(*bds).stats).tuples_removed += 1.0;
                *deletable_p.add(i as usize) = true;
                nDeletable += 1;
            } else {
                if !forPending {
                    (*(*bds).stats).num_index_tuples += 1.0;
                }
            }

            /* Form predecessor map, too */
            if SGLT_GET_NEXTOFFSET(lt) != InvalidOffsetNumber as c_int {
                /* paranoia about corrupted chain links */
                if SGLT_GET_NEXTOFFSET(lt) < FirstOffsetNumber as c_int
                    || SGLT_GET_NEXTOFFSET(lt) > max as c_int
                    || *predecessor_p.add(SGLT_GET_NEXTOFFSET(lt) as usize) != InvalidOffsetNumber
                {
                    elog!(
                        ERROR,
                        "inconsistent tuple chain links in page %u of index \"%s\"",
                        BufferGetBlockNumber(buffer),
                        RelationGetRelationName(index)
                    );
                }
                *predecessor_p.add(SGLT_GET_NEXTOFFSET(lt) as usize) = i;
            }
        } else if SpGistLeafTupleData::tupstate_raw(lt) as c_int == SPGIST_REDIRECT {
            let dt: SpGistDeadTuple = lt as SpGistDeadTuple;

            Assert!(SGLT_GET_NEXTOFFSET(dt) == InvalidOffsetNumber as c_int);
            Assert!(ItemPointerIsValid(&raw const (*dt).pointer));

            /*
             * Add target TID to pending list if the redirection could have
             * happened since VACUUM started.  (If xid is invalid, assume it
             * must have happened before VACUUM started, since REINDEX
             * CONCURRENTLY locks out VACUUM.)
             *
             * Note: we could make a tighter test by seeing if the xid is
             * "running" according to the active snapshot; but snapmgr.c
             * doesn't currently export a suitable API, and it's not entirely
             * clear that a tighter test is worth the cycles anyway.
             */
            if TransactionIdFollowsOrEquals((*dt).xid, (*bds).myXmin) {
                spgAddPendingTID(bds, &raw const (*dt).pointer);
            }
        } else {
            Assert!(SGLT_GET_NEXTOFFSET(lt) == InvalidOffsetNumber as c_int);
        }
        i += 1;
    }

    if nDeletable == 0 {
        return; /* nothing more to do */
    }

    /*----------
     * Figure out exactly what we have to do.  We do this separately from
     * actually modifying the page, mainly so that we have a representation
     * that can be dumped into WAL and then the replay code can do exactly
     * the same thing.  The output of this step consists of six arrays
     * describing four kinds of operations, to be performed in this order:
     *
     * toDead[]: tuple numbers to be replaced with DEAD tuples
     * toPlaceholder[]: tuple numbers to be replaced with PLACEHOLDER tuples
     * moveSrc[]: tuple numbers that need to be relocated to another offset
     * (replacing the tuple there) and then replaced with PLACEHOLDER tuples
     * moveDest[]: new locations for moveSrc tuples
     * chainSrc[]: tuple numbers whose chain links (nextOffset) need updates
     * chainDest[]: new values of nextOffset for chainSrc members
     *
     * It's easiest to figure out what we have to do by processing tuple
     * chains, so we iterate over all the tuples (not just the deletable
     * ones!) to identify chain heads, then chase down each chain and make
     * work item entries for deletable tuples within the chain.
     *----------
     */
    xlrec.nChain = 0;
    xlrec.nMove = xlrec.nChain;
    xlrec.nPlaceholder = xlrec.nMove;
    xlrec.nDead = xlrec.nPlaceholder;

    i = FirstOffsetNumber;
    while i <= max {
        let head: SpGistLeafTuple;
        let mut interveningDeletable: bool;
        let mut prevLive: OffsetNumber;
        let mut j: OffsetNumber;

        head = PageGetItem(page, PageGetItemId(page, i)) as SpGistLeafTuple;
        if SpGistLeafTupleData::tupstate_raw(head) as c_int != SPGIST_LIVE {
            i += 1;
            continue; /* can't be a chain member */
        }
        if *predecessor_p.add(i as usize) != 0 {
            i += 1;
            continue; /* not a chain head */
        }

        /* initialize ... */
        interveningDeletable = false;
        prevLive = if *deletable_p.add(i as usize) {
            InvalidOffsetNumber
        } else {
            i
        };

        /* scan down the chain ... */
        j = SGLT_GET_NEXTOFFSET(head) as OffsetNumber;
        while j != InvalidOffsetNumber {
            let lt: SpGistLeafTuple;

            lt = PageGetItem(page, PageGetItemId(page, j)) as SpGistLeafTuple;
            if SpGistLeafTupleData::tupstate_raw(lt) as c_int != SPGIST_LIVE {
                /* all tuples in chain should be live */
                elog!(
                    ERROR,
                    "unexpected SPGiST tuple state: %d",
                    SpGistLeafTupleData::tupstate_raw(lt) as c_int
                );
            }

            if *deletable_p.add(j as usize) {
                /* This tuple should be replaced by a placeholder */
                *toPlaceholder_p.add(xlrec.nPlaceholder as usize) = j;
                xlrec.nPlaceholder += 1;
                /* previous live tuple's chain link will need an update */
                interveningDeletable = true;
            } else if prevLive == InvalidOffsetNumber {
                /*
                 * This is the first live tuple in the chain.  It has to move
                 * to the head position.
                 */
                *moveSrc_p.add(xlrec.nMove as usize) = j;
                *moveDest_p.add(xlrec.nMove as usize) = i;
                xlrec.nMove += 1;
                /* Chain updates will be applied after the move */
                prevLive = i;
                interveningDeletable = false;
            } else {
                /*
                 * Second or later live tuple.  Arrange to re-chain it to the
                 * previous live one, if there was a gap.
                 */
                if interveningDeletable {
                    *chainSrc_p.add(xlrec.nChain as usize) = prevLive;
                    *chainDest_p.add(xlrec.nChain as usize) = j;
                    xlrec.nChain += 1;
                }
                prevLive = j;
                interveningDeletable = false;
            }

            j = SGLT_GET_NEXTOFFSET(lt) as OffsetNumber;
        }

        if prevLive == InvalidOffsetNumber {
            /* The chain is entirely removable, so we need a DEAD tuple */
            *toDead_p.add(xlrec.nDead as usize) = i;
            xlrec.nDead += 1;
        } else if interveningDeletable {
            /* One or more deletions at end of chain, so close it off */
            *chainSrc_p.add(xlrec.nChain as usize) = prevLive;
            *chainDest_p.add(xlrec.nChain as usize) = InvalidOffsetNumber;
            xlrec.nChain += 1;
        }
        i += 1;
    }

    /* sanity check ... */
    if nDeletable != xlrec.nDead as c_int + xlrec.nPlaceholder as c_int + xlrec.nMove as c_int {
        elog!(ERROR, "inconsistent counts of deletable tuples");
    }

    /* Do the updates */
    START_CRIT_SECTION();

    spgPageIndexMultiDelete(
        &raw mut (*bds).spgstate,
        page,
        toDead_p,
        xlrec.nDead as c_int,
        SPGIST_DEAD,
        SPGIST_DEAD,
        InvalidBlockNumber,
        InvalidOffsetNumber,
    );

    spgPageIndexMultiDelete(
        &raw mut (*bds).spgstate,
        page,
        toPlaceholder_p,
        xlrec.nPlaceholder as c_int,
        SPGIST_PLACEHOLDER,
        SPGIST_PLACEHOLDER,
        InvalidBlockNumber,
        InvalidOffsetNumber,
    );

    /*
     * We implement the move step by swapping the line pointers of the source
     * and target tuples, then replacing the newly-source tuples with
     * placeholders.  This is perhaps unduly friendly with the page data
     * representation, but it's fast and doesn't risk page overflow when a
     * tuple to be relocated is large.
     */
    i = 0;
    while i < xlrec.nMove {
        let idSrc: ItemId = PageGetItemId(page, *moveSrc_p.add(i as usize));
        let idDest: ItemId = PageGetItemId(page, *moveDest_p.add(i as usize));
        let tmp: ItemIdData;

        tmp = *idSrc;
        *idSrc = *idDest;
        *idDest = tmp;
        i += 1;
    }

    spgPageIndexMultiDelete(
        &raw mut (*bds).spgstate,
        page,
        moveSrc_p,
        xlrec.nMove as c_int,
        SPGIST_PLACEHOLDER,
        SPGIST_PLACEHOLDER,
        InvalidBlockNumber,
        InvalidOffsetNumber,
    );

    i = 0;
    while i < xlrec.nChain {
        let lt: SpGistLeafTuple;

        lt = PageGetItem(page, PageGetItemId(page, *chainSrc_p.add(i as usize))) as SpGistLeafTuple;
        Assert!(SpGistLeafTupleData::tupstate_raw(lt) as c_int == SPGIST_LIVE);
        SGLT_SET_NEXTOFFSET(lt, *chainDest_p.add(i as usize) as c_int);
        i += 1;
    }

    MarkBufferDirty(buffer);

    if RelationNeedsWAL(index) {
        let recptr: XLogRecPtr;

        XLogBeginInsert();

        STORE_STATE(&raw const (*bds).spgstate, &raw mut xlrec.stateSrc);

        XLogRegisterData(
            (&raw const xlrec) as *const c_void,
            SizeOfSpgxlogVacuumLeaf as uint32,
        );
        /* sizeof(xlrec) should be a multiple of sizeof(OffsetNumber) */
        XLogRegisterData(
            toDead_p as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(xlrec.nDead as Size) as uint32,
        );
        XLogRegisterData(
            toPlaceholder_p as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(xlrec.nPlaceholder as Size) as uint32,
        );
        XLogRegisterData(
            moveSrc_p as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(xlrec.nMove as Size) as uint32,
        );
        XLogRegisterData(
            moveDest_p as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(xlrec.nMove as Size) as uint32,
        );
        XLogRegisterData(
            chainSrc_p as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(xlrec.nChain as Size) as uint32,
        );
        XLogRegisterData(
            chainDest_p as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(xlrec.nChain as Size) as uint32,
        );

        XLogRegisterBuffer(0, buffer, REGBUF_STANDARD as uint8);

        recptr = XLogInsert(RM_SPGIST_ID as RmgrId, XLOG_SPGIST_VACUUM_LEAF as uint8);

        PageSetLSN(page, recptr);
    }

    END_CRIT_SECTION();
}

/*
 * Vacuum a root page when it is also a leaf
 *
 * On the root, we just delete any dead leaf tuples; no fancy business
 */
unsafe fn vacuumLeafRoot(bds: *mut spgBulkDeleteState, index: Relation, buffer: Buffer) {
    pg_func!(vacuumLeafRoot);
    let page: Page = BufferGetPage(buffer);
    /* uninitialized in the C */
    let mut xlrec: spgxlogVacuumRoot = zeroed();
    /* uninitialized in the C */
    let mut toDelete: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    let toDelete_p: *mut OffsetNumber = toDelete.as_mut_ptr();
    let mut i: OffsetNumber;
    let max: OffsetNumber = PageGetMaxOffsetNumber(page);

    xlrec.nDelete = 0;

    /* Scan page, identify tuples to delete, accumulate stats */
    i = FirstOffsetNumber;
    while i <= max {
        let lt: SpGistLeafTuple;

        lt = PageGetItem(page, PageGetItemId(page, i)) as SpGistLeafTuple;
        if SpGistLeafTupleData::tupstate_raw(lt) as c_int == SPGIST_LIVE {
            Assert!(ItemPointerIsValid(&raw const (*lt).heapPtr));

            if (*bds).callback.unwrap_unchecked()(&raw mut (*lt).heapPtr, (*bds).callback_state) {
                (*(*bds).stats).tuples_removed += 1.0;
                *toDelete_p.add(xlrec.nDelete as usize) = i;
                xlrec.nDelete += 1;
            } else {
                (*(*bds).stats).num_index_tuples += 1.0;
            }
        } else {
            /* all tuples on root should be live */
            elog!(
                ERROR,
                "unexpected SPGiST tuple state: %d",
                SpGistLeafTupleData::tupstate_raw(lt) as c_int
            );
        }
        i += 1;
    }

    if xlrec.nDelete == 0 {
        return; /* nothing more to do */
    }

    /* Do the update */
    START_CRIT_SECTION();

    /* The tuple numbers are in order, so we can use PageIndexMultiDelete */
    PageIndexMultiDelete(page, toDelete_p, xlrec.nDelete as c_int);

    MarkBufferDirty(buffer);

    if RelationNeedsWAL(index) {
        let recptr: XLogRecPtr;

        XLogBeginInsert();

        /* Prepare WAL record */
        STORE_STATE(&raw const (*bds).spgstate, &raw mut xlrec.stateSrc);

        XLogRegisterData(
            (&raw const xlrec) as *const c_void,
            SizeOfSpgxlogVacuumRoot as uint32,
        );
        /* sizeof(xlrec) should be a multiple of sizeof(OffsetNumber) */
        XLogRegisterData(
            toDelete_p as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(xlrec.nDelete as Size) as uint32,
        );

        XLogRegisterBuffer(0, buffer, REGBUF_STANDARD as uint8);

        recptr = XLogInsert(RM_SPGIST_ID as RmgrId, XLOG_SPGIST_VACUUM_ROOT as uint8);

        PageSetLSN(page, recptr);
    }

    END_CRIT_SECTION();
}

/*
 * Clean up redirect and placeholder tuples on the given page
 *
 * Redirect tuples can be marked placeholder once they're old enough.
 * Placeholder tuples can be removed if it won't change the offsets of
 * non-placeholder ones.
 *
 * Unlike the routines above, this works on both leaf and inner pages.
 */
unsafe fn vacuumRedirectAndPlaceholder(index: Relation, heaprel: Relation, buffer: Buffer) {
    let page: Page = BufferGetPage(buffer);
    let opaque: SpGistPageOpaque = SpGistPageGetOpaque(page);
    let mut i: OffsetNumber;
    let max: OffsetNumber = PageGetMaxOffsetNumber(page);
    let mut firstPlaceholder: OffsetNumber = InvalidOffsetNumber;
    let mut hasNonPlaceholder: bool = false;
    let mut hasUpdate: bool = false;
    /* uninitialized in the C */
    let mut itemToPlaceholder: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    /* uninitialized in the C */
    let mut itemnos: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize];
    let itemToPlaceholder_p: *mut OffsetNumber = itemToPlaceholder.as_mut_ptr();
    let itemnos_p: *mut OffsetNumber = itemnos.as_mut_ptr();
    /* uninitialized in the C */
    let mut xlrec: spgxlogVacuumRedirect = zeroed();
    let vistest: *mut GlobalVisState;

    xlrec.isCatalogRel = RelationIsAccessibleInLogicalDecoding(heaprel);
    xlrec.nToPlaceholder = 0;
    xlrec.snapshotConflictHorizon = InvalidTransactionId;

    vistest = GlobalVisTestFor(heaprel);

    START_CRIT_SECTION();

    /*
     * Scan backwards to convert old redirection tuples to placeholder tuples,
     * and identify location of last non-placeholder tuple while at it.
     */
    i = max;
    while i >= FirstOffsetNumber && ((*opaque).nRedirection > 0 || !hasNonPlaceholder) {
        let dt: SpGistDeadTuple;

        dt = PageGetItem(page, PageGetItemId(page, i)) as SpGistDeadTuple;

        /*
         * We can convert a REDIRECT to a PLACEHOLDER if there could no longer
         * be any index scans "in flight" to it.  Such an index scan would
         * have to be in a transaction whose snapshot sees the REDIRECT's XID
         * as still running, so comparing the XID against global xmin is a
         * conservatively safe test.  If the XID is invalid, it must have been
         * inserted by REINDEX CONCURRENTLY, so we can zap it immediately.
         */
        if SpGistDeadTupleData::tupstate_raw(dt) as c_int == SPGIST_REDIRECT
            && (!TransactionIdIsValid((*dt).xid)
                || GlobalVisTestIsRemovableXid(vistest, (*dt).xid, true))
        {
            SpGistDeadTupleData::set_tupstate_raw(dt, SPGIST_PLACEHOLDER as c_uint);
            Assert!((*opaque).nRedirection > 0);
            (*opaque).nRedirection = (*opaque).nRedirection.wrapping_sub(1);
            (*opaque).nPlaceholder = (*opaque).nPlaceholder.wrapping_add(1);

            /* remember newest XID among the removed redirects */
            if !TransactionIdIsValid(xlrec.snapshotConflictHorizon)
                || TransactionIdPrecedes(xlrec.snapshotConflictHorizon, (*dt).xid)
            {
                xlrec.snapshotConflictHorizon = (*dt).xid;
            }

            ItemPointerSetInvalid(&raw mut (*dt).pointer);

            *itemToPlaceholder_p.add(xlrec.nToPlaceholder as usize) = i;
            xlrec.nToPlaceholder += 1;

            hasUpdate = true;
        }

        if SpGistDeadTupleData::tupstate_raw(dt) as c_int == SPGIST_PLACEHOLDER {
            if !hasNonPlaceholder {
                firstPlaceholder = i;
            }
        } else {
            hasNonPlaceholder = true;
        }
        i -= 1;
    }

    /*
     * Any placeholder tuples at the end of page can safely be removed.  We
     * can't remove ones before the last non-placeholder, though, because we
     * can't alter the offset numbers of non-placeholder tuples.
     */
    if firstPlaceholder != InvalidOffsetNumber {
        /*
         * We do not store this array to rdata because it's easy to recreate.
         */
        i = firstPlaceholder;
        while i <= max {
            *itemnos_p.add((i - firstPlaceholder) as usize) = i;
            i += 1;
        }

        i = (max as c_int - firstPlaceholder as c_int + 1) as OffsetNumber;
        Assert!((*opaque).nPlaceholder >= i);
        (*opaque).nPlaceholder = (*opaque).nPlaceholder.wrapping_sub(i);

        /* The array is surely sorted, so can use PageIndexMultiDelete */
        PageIndexMultiDelete(page, itemnos_p, i as c_int);

        hasUpdate = true;
    }

    xlrec.firstPlaceholder = firstPlaceholder;

    if hasUpdate {
        MarkBufferDirty(buffer);
    }

    if hasUpdate && RelationNeedsWAL(index) {
        let recptr: XLogRecPtr;

        XLogBeginInsert();

        XLogRegisterData(
            (&raw const xlrec) as *const c_void,
            SizeOfSpgxlogVacuumRedirect as uint32,
        );
        XLogRegisterData(
            itemToPlaceholder_p as *const c_void,
            size_of::<OffsetNumber>().wrapping_mul(xlrec.nToPlaceholder as Size) as uint32,
        );

        XLogRegisterBuffer(0, buffer, REGBUF_STANDARD as uint8);

        recptr = XLogInsert(RM_SPGIST_ID as RmgrId, XLOG_SPGIST_VACUUM_REDIRECT as uint8);

        PageSetLSN(page, recptr);
    }

    END_CRIT_SECTION();
}

/*
 * Process one page during a bulkdelete scan
 */
unsafe fn spgvacuumpage(bds: *mut spgBulkDeleteState, buffer: Buffer) {
    let index: Relation = (*(*bds).info).index;
    let blkno: BlockNumber = BufferGetBlockNumber(buffer);
    let page: Page;

    LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
    page = BufferGetPage(buffer);

    if PageIsNew(page) {
        /*
         * We found an all-zero page, which could happen if the database
         * crashed just after extending the file.  Recycle it.
         */
    } else if PageIsEmpty(page) {
        /* nothing to do */
    } else if SpGistPageIsLeaf(page) != 0 {
        if SpGistBlockIsRoot(blkno) {
            vacuumLeafRoot(bds, index, buffer);
            /* no need for vacuumRedirectAndPlaceholder */
        } else {
            vacuumLeafPage(bds, index, buffer, false);
            vacuumRedirectAndPlaceholder(index, (*(*bds).info).heaprel, buffer);
        }
    } else {
        /* inner page */
        vacuumRedirectAndPlaceholder(index, (*(*bds).info).heaprel, buffer);
    }

    /*
     * The root pages must never be deleted, nor marked as available in FSM,
     * because we don't want them ever returned by a search for a place to put
     * a new tuple.  Otherwise, check for empty page, and make sure the FSM
     * knows about it.
     */
    if !SpGistBlockIsRoot(blkno) {
        if PageIsNew(page) || PageIsEmpty(page) {
            RecordFreeIndexPage(index, blkno);
            (*(*bds).stats).pages_deleted = (*(*bds).stats).pages_deleted.wrapping_add(1);
        } else {
            SpGistSetLastUsedPage(index, buffer);
            (*bds).lastFilledBlock = blkno;
        }
    }

    UnlockReleaseBuffer(buffer);
}

/*
 * Process the pending-TID list between pages of the main scan
 */
unsafe fn spgprocesspending(bds: *mut spgBulkDeleteState) {
    pg_func!(spgprocesspending);
    let index: Relation = (*(*bds).info).index;
    let mut pitem: *mut spgVacPendingItem;
    let mut nitem: *mut spgVacPendingItem;
    let mut blkno: BlockNumber;
    let mut buffer: Buffer;
    let mut page: Page;

    pitem = (*bds).pendingList;
    while !pitem.is_null() {
        if (*pitem).done {
            pitem = (*pitem).next;
            continue; /* ignore already-done items */
        }

        /* call vacuum_delay_point while not holding any buffer lock */
        vacuum_delay_point(false);

        /* examine the referenced page */
        blkno = ItemPointerGetBlockNumber(&raw const (*pitem).tid);
        buffer = ReadBufferExtended(
            index,
            MAIN_FORKNUM,
            blkno,
            RBM_NORMAL,
            (*(*bds).info).strategy,
        );
        LockBuffer(buffer, BUFFER_LOCK_EXCLUSIVE);
        page = BufferGetPage(buffer);

        if PageIsNew(page) || SpGistPageIsDeleted(page) != 0 {
            /* Probably shouldn't happen, but ignore it */
        } else if SpGistPageIsLeaf(page) != 0 {
            if SpGistBlockIsRoot(blkno) {
                /* this should definitely not happen */
                elog!(
                    ERROR,
                    "redirection leads to root page of index \"%s\"",
                    RelationGetRelationName(index)
                );
            }

            /* deal with any deletable tuples */
            vacuumLeafPage(bds, index, buffer, true);
            /* might as well do this while we are here */
            vacuumRedirectAndPlaceholder(index, (*(*bds).info).heaprel, buffer);

            SpGistSetLastUsedPage(index, buffer);

            /*
             * We can mark as done not only this item, but any later ones
             * pointing at the same page, since we vacuumed the whole page.
             */
            (*pitem).done = true;
            nitem = (*pitem).next;
            while !nitem.is_null() {
                if ItemPointerGetBlockNumber(&raw const (*nitem).tid) == blkno {
                    (*nitem).done = true;
                }
                nitem = (*nitem).next;
            }
        } else {
            /*
             * On an inner page, visit the referenced inner tuple and add all
             * its downlinks to the pending list.  We might have pending items
             * for more than one inner tuple on the same page (in fact this is
             * pretty likely given the way space allocation works), so get
             * them all while we are here.
             */
            nitem = pitem;
            while !nitem.is_null() {
                if (*nitem).done {
                    nitem = (*nitem).next;
                    continue;
                }
                if ItemPointerGetBlockNumber(&raw const (*nitem).tid) == blkno {
                    let offset: OffsetNumber;
                    let innerTuple: SpGistInnerTuple;

                    offset = ItemPointerGetOffsetNumber(&raw const (*nitem).tid);
                    innerTuple = PageGetItem(page, PageGetItemId(page, offset)) as SpGistInnerTuple;
                    if SpGistInnerTupleData::tupstate_raw(innerTuple) as c_int == SPGIST_LIVE {
                        let mut node: SpGistNodeTuple;
                        let mut i: c_int;

                        /* SGITITERATE(innerTuple, i, node) */
                        i = 0;
                        node = SGITNODEPTR(innerTuple);
                        while i < SGITNNODES(innerTuple) {
                            if ItemPointerIsValid(&raw const (*node).t_tid) {
                                spgAddPendingTID(bds, &raw const (*node).t_tid);
                            }
                            i += 1;
                            node = SGITNEXTNODE(node);
                        }
                    } else if SpGistInnerTupleData::tupstate_raw(innerTuple) as c_int
                        == SPGIST_REDIRECT
                    {
                        /* transfer attention to redirect point */
                        spgAddPendingTID(
                            bds,
                            &raw const (*(innerTuple as SpGistDeadTuple)).pointer,
                        );
                    } else {
                        elog!(
                            ERROR,
                            "unexpected SPGiST tuple state: %d",
                            SpGistInnerTupleData::tupstate_raw(innerTuple) as c_int
                        );
                    }

                    (*nitem).done = true;
                }
                nitem = (*nitem).next;
            }
        }

        UnlockReleaseBuffer(buffer);
        pitem = (*pitem).next;
    }

    spgClearPendingList(bds);
}

/*
 * Perform a bulkdelete scan
 */
unsafe fn spgvacuumscan(bds: *mut spgBulkDeleteState) {
    let index: Relation = (*(*bds).info).index;
    let needLock: bool;
    let mut num_pages: BlockNumber;
    /* uninitialized in the C */
    let mut p: BlockRangeReadStreamPrivate = zeroed();
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut stream: *mut ReadStream = null_mut();

    /* Finish setting up spgBulkDeleteState */
    initSpGistState(&raw mut (*bds).spgstate, index);
    (*bds).pendingList = null_mut();
    (*bds).myXmin = (*GetActiveSnapshot()).xmin;
    (*bds).lastFilledBlock = SPGIST_LAST_FIXED_BLKNO as BlockNumber;

    /*
     * Reset counts that will be incremented during the scan; needed in case
     * of multiple scans during a single VACUUM command
     */
    (*(*bds).stats).estimated_count = false;
    (*(*bds).stats).num_index_tuples = 0.0;
    (*(*bds).stats).pages_deleted = 0;

    /* We can skip locking for new or temp relations */
    needLock = !RELATION_IS_LOCAL(index);
    p.current_blocknum = (SPGIST_METAPAGE_BLKNO + 1) as BlockNumber;

    /*
     * It is safe to use batchmode as block_range_read_stream_cb takes no
     * locks.
     */
    stream = read_stream_begin_relation(
        READ_STREAM_MAINTENANCE | READ_STREAM_FULL | READ_STREAM_USE_BATCHING,
        (*(*bds).info).strategy,
        index,
        MAIN_FORKNUM,
        Some(block_range_read_stream_cb),
        (&raw mut p) as *mut c_void,
        0,
    );

    /*
     * The outer loop iterates over all index pages except the metapage, in
     * physical order (we hope the kernel will cooperate in providing
     * read-ahead for speed).  It is critical that we visit all leaf pages,
     * including ones added after we start the scan, else we might fail to
     * delete some deletable tuples.  See more extensive comments about this
     * in btvacuumscan().
     */
    loop {
        /* Get the current relation length */
        if needLock {
            LockRelationForExtension(index, ExclusiveLock);
        }
        num_pages = RelationGetNumberOfBlocks(index);
        if needLock {
            UnlockRelationForExtension(index, ExclusiveLock);
        }

        /* Quit if we've scanned the whole relation */
        if p.current_blocknum >= num_pages {
            break;
        }

        p.last_exclusive = num_pages;

        /* Iterate over pages, then loop back to recheck length */
        loop {
            let buf: Buffer;

            /* call vacuum_delay_point while not holding any buffer lock */
            vacuum_delay_point(false);

            buf = read_stream_next_buffer(stream, null_mut());

            if !BufferIsValid(buf) {
                break;
            }

            spgvacuumpage(bds, buf);

            /* empty the pending-list after each page */
            if !(*bds).pendingList.is_null() {
                spgprocesspending(bds);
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

    /* Propagate local lastUsedPages cache to metablock */
    SpGistUpdateMetaPage(index);

    /*
     * If we found any empty pages (and recorded them in the FSM), then
     * forcibly update the upper-level FSM pages to ensure that searchers can
     * find them.  It's possible that the pages were also found during
     * previous scans and so this is a waste of time, but it's cheap enough
     * relative to scanning the index that it shouldn't matter much, and
     * making sure that free pages are available sooner not later seems
     * worthwhile.
     *
     * Note that if no empty pages exist, we don't bother vacuuming the FSM at
     * all.
     */
    if (*(*bds).stats).pages_deleted > 0 {
        IndexFreeSpaceMapVacuum(index);
    }

    /*
     * Truncate index if possible
     *
     * XXX disabled because it's unsafe due to possible concurrent inserts.
     * We'd have to rescan the pages to make sure they're still empty, and it
     * doesn't seem worth it.  Note that btree doesn't do this either.
     *
     * Another reason not to truncate is that it could invalidate the cached
     * pages-with-freespace pointers in the metapage and other backends'
     * relation caches, that is leave them pointing to nonexistent pages.
     * Adding RelationGetNumberOfBlocks calls to protect the places that use
     * those pointers would be unduly expensive.
     */
    /*
     * #ifdef NOT_USED
     *	if (num_pages > bds->lastFilledBlock + 1)
     *	{
     *		BlockNumber lastBlock = num_pages - 1;
     *
     *		num_pages = bds->lastFilledBlock + 1;
     *		RelationTruncate(index, num_pages);
     *		bds->stats->pages_removed += lastBlock - bds->lastFilledBlock;
     *		bds->stats->pages_deleted -= lastBlock - bds->lastFilledBlock;
     *	}
     * #endif
     *
     * (Quoted, not ported under cfg(NOT_USED): the C block does not compile
     * either, IndexBulkDeleteResult having no pages_removed field in 19.0.)
     */

    /* Report final stats */
    (*(*bds).stats).num_pages = num_pages;
    (*(*bds).stats).pages_newly_deleted = (*(*bds).stats).pages_deleted;
    (*(*bds).stats).pages_free = (*(*bds).stats).pages_deleted;
}

/*
 * Bulk deletion of all index entries pointing to a set of heap tuples.
 * The set of target tuples is specified via a callback routine that tells
 * whether any given heap tuple (identified by ItemPointer) is being deleted.
 *
 * Result: a palloc'd struct containing statistical info for VACUUM displays.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgbulkdelete(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) -> *mut IndexBulkDeleteResult {
    /* uninitialized in the C */
    let mut bds: spgBulkDeleteState = zeroed();

    /* allocate stats if first time through, else re-use existing struct */
    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
    }
    bds.info = info;
    bds.stats = stats;
    bds.callback = callback;
    bds.callback_state = callback_state;

    spgvacuumscan(&raw mut bds);

    stats
}

/* Dummy callback to delete no tuples during spgvacuumcleanup */
unsafe extern "C" fn dummy_callback(
    #[allow(unused_variables)] itemptr: ItemPointer,
    #[allow(unused_variables)] state: *mut c_void,
) -> bool {
    false
}

/*
 * Post-VACUUM cleanup.
 *
 * Result: a palloc'd struct containing statistical info for VACUUM displays.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgvacuumcleanup(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
) -> *mut IndexBulkDeleteResult {
    /* uninitialized in the C */
    let mut bds: spgBulkDeleteState = zeroed();

    /* No-op in ANALYZE ONLY mode */
    if (*info).analyze_only {
        return stats;
    }

    /*
     * We don't need to scan the index if there was a preceding bulkdelete
     * pass.  Otherwise, make a pass that won't delete any live tuples, but
     * might still accomplish useful stuff with redirect/placeholder cleanup
     * and/or FSM housekeeping, and in any case will provide stats.
     */
    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
        bds.info = info;
        bds.stats = stats;
        bds.callback = Some(dummy_callback);
        bds.callback_state = null_mut();

        spgvacuumscan(&raw mut bds);
    }

    /*
     * It's quite possible for us to be fooled by concurrent tuple moves into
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
