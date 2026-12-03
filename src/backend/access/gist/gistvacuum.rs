/*-------------------------------------------------------------------------
 *
 * gistvacuum.rs
 *	  vacuuming routines for the postgres GiST index access method.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/gist/gistvacuum.rs
 *
 * Ported from gistvacuum.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(gistbulkdelete(_, _, _, _));
pg_check_decl!(gistvacuumcleanup(_, _));

/* Working state needed by gistbulkdelete */
#[repr(C)]
struct GistVacState {
    info: *mut IndexVacuumInfo,
    stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
    startNSN: GistNSN,

    /*
     * These are used to memorize all internal and empty leaf pages.  They are
     * used for deleting all the empty pages.
     */
    internal_page_set: *mut IntegerSet,
    empty_leaf_set: *mut IntegerSet,
    page_set_context: MemoryContext,
}

/* Layout of the C's struct (sizeof and offsetof from the oracle's compiler, 64-bit) */
const _: () = assert!(size_of::<GistVacState>() == 64);
const _: () = assert!(offset_of!(GistVacState, info) == 0);
const _: () = assert!(offset_of!(GistVacState, stats) == 8);
const _: () = assert!(offset_of!(GistVacState, callback) == 16);
const _: () = assert!(offset_of!(GistVacState, callback_state) == 24);
const _: () = assert!(offset_of!(GistVacState, startNSN) == 32);
const _: () = assert!(offset_of!(GistVacState, internal_page_set) == 40);
const _: () = assert!(offset_of!(GistVacState, empty_leaf_set) == 48);
const _: () = assert!(offset_of!(GistVacState, page_set_context) == 56);

/* static void gistvacuumscan(IndexVacuumInfo *info, IndexBulkDeleteResult *stats, IndexBulkDeleteCallback callback, void *callback_state); */
/* static void gistvacuumpage(GistVacState *vstate, Buffer buffer); */
/* static void gistvacuum_delete_empty_pages(IndexVacuumInfo *info, GistVacState *vstate); */
/* static bool gistdeletepage(IndexVacuumInfo *info, IndexBulkDeleteResult *stats, Buffer parentBuffer, OffsetNumber downlink, Buffer leafBuffer); */

/*
 * VACUUM bulkdelete stage: remove index entries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistbulkdelete(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) -> *mut IndexBulkDeleteResult {
    /* allocate stats if first time through, else re-use existing struct */
    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
    }

    gistvacuumscan(info, stats, callback, callback_state);

    stats
}

/*
 * VACUUM cleanup stage: delete empty pages, and update index statistics.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistvacuumcleanup(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
) -> *mut IndexBulkDeleteResult {
    /* No-op in ANALYZE ONLY mode */
    if (*info).analyze_only {
        return stats;
    }

    /*
     * If gistbulkdelete was called, we need not do anything, just return the
     * stats from the latest gistbulkdelete call.  If it wasn't called, we
     * still need to do a pass over the index, to obtain index statistics.
     */
    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
        gistvacuumscan(info, stats, None, null_mut());
    }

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
 * gistvacuumscan --- scan the index for VACUUMing purposes
 *
 * This scans the index for leaf tuples that are deletable according to the
 * vacuum callback, and updates the stats.  Both btbulkdelete and
 * btvacuumcleanup invoke this (the latter only if no btbulkdelete call
 * occurred).
 *
 * This also makes note of any empty leaf pages, as well as all internal
 * pages while looping over all index pages.  After scanning all the pages, we
 * remove the empty pages so that they can be reused.  Any deleted pages are
 * added directly to the free space map.  (They should've been added there
 * when they were originally deleted, already, but it's possible that the FSM
 * was lost at a crash, for example.)
 *
 * The caller is responsible for initially allocating/zeroing a stats struct.
 */
#[allow(unused_assignments)] /* the C clears vstate's fields at the end */
unsafe fn gistvacuumscan(
    info: *mut IndexVacuumInfo,
    stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) {
    let rel: Relation = (*info).index;
    let mut vstate: GistVacState = core::mem::zeroed(); /* uninitialized in the C */
    let mut num_pages: BlockNumber;
    let needLock: bool;
    let oldctx: MemoryContext;
    let mut p: BlockRangeReadStreamPrivate = core::mem::zeroed(); /* uninitialized in the C */
    let stream: *mut ReadStream;

    /*
     * Reset fields that track information about the entire index now.  This
     * avoids double-counting in the case where a single VACUUM command
     * requires multiple scans of the index.
     *
     * Avoid resetting the tuples_removed and pages_newly_deleted fields here,
     * since they track information about the VACUUM command, and so must last
     * across each call to gistvacuumscan().
     *
     * (Note that pages_free is treated as state about the whole index, not
     * the current VACUUM.  This is appropriate because RecordFreeIndexPage()
     * calls are idempotent, and get repeated for the same deleted pages in
     * some scenarios.  The point for us is to track the number of recyclable
     * pages in the index at the end of the VACUUM command.)
     */
    (*stats).num_pages = 0;
    (*stats).estimated_count = false;
    (*stats).num_index_tuples = 0.0;
    (*stats).pages_deleted = 0;
    (*stats).pages_free = 0;

    /*
     * Create the integer sets to remember all the internal and the empty leaf
     * pages in page_set_context.  Internally, the integer set will remember
     * this context so that the subsequent allocations for these integer sets
     * will be done from the same context.
     *
     * XXX the allocation sizes used below pre-date generation context's block
     * growing code.  These values should likely be benchmarked and set to
     * more suitable values.
     */
    vstate.page_set_context = GenerationContextCreate(
        CurrentMemoryContext,
        c"GiST VACUUM page set context".as_ptr(),
        (16 * 1024) as Size,
        (16 * 1024) as Size,
        (16 * 1024) as Size,
    );
    oldctx = MemoryContextSwitchTo(vstate.page_set_context);
    vstate.internal_page_set = intset_create();
    vstate.empty_leaf_set = intset_create();
    MemoryContextSwitchTo(oldctx);

    /* Set up info to pass down to gistvacuumpage */
    vstate.info = info;
    vstate.stats = stats;
    vstate.callback = callback;
    vstate.callback_state = callback_state;
    if RelationNeedsWAL(rel) {
        vstate.startNSN = GetInsertRecPtr();
    } else {
        vstate.startNSN = XLogGetFakeLSN(rel);
    }

    /*
     * The outer loop iterates over all index pages, in physical order (we
     * hope the kernel will cooperate in providing read-ahead for speed).  It
     * is critical that we visit all leaf pages, including ones added after we
     * start the scan, else we might fail to delete some deletable tuples.
     * Hence, we must repeatedly check the relation length.  We must acquire
     * the relation-extension lock while doing so to avoid a race condition:
     * if someone else is extending the relation, there is a window where
     * bufmgr/smgr have created a new all-zero page but it hasn't yet been
     * write-locked by gistNewBuffer().  If we manage to scan such a page
     * here, we'll improperly assume it can be recycled.  Taking the lock
     * synchronizes things enough to prevent a problem: either num_pages won't
     * include the new page, or gistNewBuffer already has write lock on the
     * buffer and it will be fully initialized before we can examine it.  (See
     * also vacuumlazy.c, which has the same issue.)  Also, we need not worry
     * if a page is added immediately after we look; the page splitting code
     * already has write-lock on the left page before it adds a right page, so
     * we must already have processed any tuples due to be moved into such a
     * page.
     *
     * We can skip locking for new or temp relations, however, since no one
     * else could be accessing them.
     */
    needLock = !RELATION_IS_LOCAL(rel);

    p.current_blocknum = GIST_ROOT_BLKNO as BlockNumber;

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

        /* Quit if we've scanned the whole relation */
        if p.current_blocknum >= num_pages {
            break;
        }

        p.last_exclusive = num_pages;

        /* Iterate over pages, then loop back to recheck relation length */
        loop {
            let buf: Buffer;

            /* call vacuum_delay_point while not holding any buffer lock */
            vacuum_delay_point(false);

            buf = read_stream_next_buffer(stream, null_mut());

            if !BufferIsValid(buf) {
                break;
            }

            gistvacuumpage(&raw mut vstate, buf);
        }

        /*
         * We have to reset the read stream to use it again. After returning
         * InvalidBuffer, the read stream API won't invoke our callback again
         * until the stream has been reset.
         */
        read_stream_reset(stream);
    }

    read_stream_end(stream);

    /*
     * If we found any recyclable pages (and recorded them in the FSM), then
     * forcibly update the upper-level FSM pages to ensure that searchers can
     * find them.  It's possible that the pages were also found during
     * previous scans and so this is a waste of time, but it's cheap enough
     * relative to scanning the index that it shouldn't matter much, and
     * making sure that free pages are available sooner not later seems
     * worthwhile.
     *
     * Note that if no recyclable pages exist, we don't bother vacuuming the
     * FSM at all.
     */
    if (*stats).pages_free > 0 {
        IndexFreeSpaceMapVacuum(rel);
    }

    /* update statistics */
    (*stats).num_pages = num_pages;

    /*
     * If we saw any empty pages, try to unlink them from the tree so that
     * they can be reused.
     */
    gistvacuum_delete_empty_pages(info, &raw mut vstate);

    /* we don't need the internal and empty page sets anymore */
    MemoryContextDelete(vstate.page_set_context);
    vstate.page_set_context = null_mut();
    vstate.internal_page_set = null_mut();
    vstate.empty_leaf_set = null_mut();
}

/*
 * gistvacuumpage --- VACUUM one page
 *
 * This processes a single page for gistbulkdelete(). `buffer` contains the
 * page to process. In some cases we must go back and reexamine
 * previously-scanned pages; this routine recurses when necessary to handle
 * that case.
 */
unsafe fn gistvacuumpage(vstate: *mut GistVacState, mut buffer: Buffer) {
    pg_func!(gistvacuumpage);
    let info: *mut IndexVacuumInfo = (*vstate).info;
    let callback: IndexBulkDeleteCallback = (*vstate).callback;
    let callback_state: *mut c_void = (*vstate).callback_state;
    let rel: Relation = (*info).index;
    let orig_blkno: BlockNumber = BufferGetBlockNumber(buffer);
    let mut page: Page;
    let mut recurse_to: BlockNumber;

    /*
     * orig_blkno is the highest block number reached by the outer
     * gistvacuumscan() loop. This will be the same as blkno unless we are
     * recursing to reexamine a previous page.
     */
    let mut blkno: BlockNumber = orig_blkno;

    /* restart: (the C's goto, backwards) */
    'restart: loop {
        recurse_to = InvalidBlockNumber;

        /*
         * We are not going to stay here for a long time, aggressively grab an
         * exclusive lock.
         */
        LockBuffer(buffer, GIST_EXCLUSIVE);
        page = BufferGetPage(buffer);

        if gistPageRecyclable(page) {
            /* Okay to recycle this page */
            RecordFreeIndexPage(rel, blkno);
            (*(*vstate).stats).pages_deleted = (*(*vstate).stats).pages_deleted.wrapping_add(1);
            (*(*vstate).stats).pages_free = (*(*vstate).stats).pages_free.wrapping_add(1);
        } else if GistPageIsDeleted(page) != 0 {
            /* Already deleted, but can't recycle yet */
            (*(*vstate).stats).pages_deleted = (*(*vstate).stats).pages_deleted.wrapping_add(1);
        } else if GistPageIsLeaf(page) != 0 {
            let mut todelete: [OffsetNumber; MaxOffsetNumber as usize] =
                [0; MaxOffsetNumber as usize]; /* uninitialized in the C */
            let mut ntodelete: c_int = 0;
            let nremain: c_int;
            let opaque: GISTPageOpaque = GistPageGetOpaque(page);
            let mut maxoff: OffsetNumber = PageGetMaxOffsetNumber(page);

            /*
             * Check whether we need to recurse back to earlier pages.  What we
             * are concerned about is a page split that happened since we started
             * the vacuum scan.  If the split moved some tuples to a lower page
             * then we might have missed 'em.  If so, set up for tail recursion.
             *
             * This is similar to the checks we do during searches, when following
             * a downlink, but we don't need to jump to higher-numbered pages,
             * because we will process them later, anyway.
             */
            if (GistFollowRight(page) != 0 || (*vstate).startNSN < GistPageGetNSN(page))
                && ((*opaque).rightlink != InvalidBlockNumber)
                && ((*opaque).rightlink < orig_blkno)
            {
                recurse_to = (*opaque).rightlink;
            }

            /*
             * Scan over all items to see which ones need to be deleted according
             * to the callback function.
             */
            if callback.is_some() {
                let mut off: OffsetNumber;

                off = FirstOffsetNumber;
                while off <= maxoff {
                    let iid: ItemId = PageGetItemId(page, off);
                    let idxtuple: IndexTuple = PageGetItem(page, iid) as IndexTuple;

                    if callback.unwrap_unchecked()(&raw mut (*idxtuple).t_tid, callback_state) {
                        /* ntodelete < maxoff <= MaxOffsetNumber, as in the C */
                        *todelete.as_mut_ptr().offset(ntodelete as isize) = off;
                        ntodelete += 1;
                    }
                    off = OffsetNumberNext(off);
                }
            }

            /*
             * Apply any needed deletes.  We issue just one WAL record per page,
             * so as to minimize WAL traffic.
             */
            if ntodelete > 0 {
                START_CRIT_SECTION();

                MarkBufferDirty(buffer);

                PageIndexMultiDelete(page, todelete.as_mut_ptr(), ntodelete);

                if RelationNeedsWAL(rel) {
                    let recptr: XLogRecPtr;

                    recptr = gistXLogUpdate(
                        buffer,
                        todelete.as_mut_ptr(),
                        ntodelete,
                        null_mut(),
                        0,
                        InvalidBuffer as Buffer,
                    );
                    PageSetLSN(page, recptr);
                } else {
                    PageSetLSN(page, XLogGetFakeLSN(rel));
                }

                END_CRIT_SECTION();

                (*(*vstate).stats).tuples_removed += ntodelete as c_double;
                /* must recompute maxoff */
                maxoff = PageGetMaxOffsetNumber(page);
            }

            /* maxoff is at most MaxOffsetNumber: no overflow in int */
            nremain = maxoff as c_int - FirstOffsetNumber as c_int + 1;
            if nremain == 0 {
                /*
                 * The page is now completely empty.  Remember its block number,
                 * so that we will try to delete the page in the second stage.
                 *
                 * Skip this when recursing, because IntegerSet requires that the
                 * values are added in ascending order.  The next VACUUM will pick
                 * it up.
                 */
                if blkno == orig_blkno {
                    intset_add_member((*vstate).empty_leaf_set, blkno as uint64);
                }
            } else {
                (*(*vstate).stats).num_index_tuples += nremain as c_double;
            }
        } else {
            /*
             * On an internal page, check for "invalid tuples", left behind by an
             * incomplete page split on PostgreSQL 9.0 or below.  These are not
             * created by newer PostgreSQL versions, but unfortunately, there is
             * no version number anywhere in a GiST index, so we don't know
             * whether this index might still contain invalid tuples or not.
             */
            let maxoff: OffsetNumber = PageGetMaxOffsetNumber(page);
            let mut off: OffsetNumber;

            off = FirstOffsetNumber;
            while off <= maxoff {
                let iid: ItemId = PageGetItemId(page, off);
                let idxtuple: IndexTuple = PageGetItem(page, iid) as IndexTuple;

                if GistTupleIsInvalid(idxtuple) {
                    ereport!(
                        LOG,
                        errmsg!(
                            "index \"%s\" contains an inner tuple marked as invalid",
                            RelationGetRelationName(rel)
                        ),
                        errdetail!(
                            "This is caused by an incomplete page split at crash recovery before upgrading to PostgreSQL 9.1."
                        ),
                        errhint!("Please REINDEX it.")
                    );
                }
                off = OffsetNumberNext(off);
            }

            /*
             * Remember the block number of this page, so that we can revisit it
             * later in gistvacuum_delete_empty_pages(), when we search for
             * parents of empty leaf pages.
             */
            if blkno == orig_blkno {
                intset_add_member((*vstate).internal_page_set, blkno as uint64);
            }
        }

        UnlockReleaseBuffer(buffer);

        /*
         * This is really tail recursion, but if the compiler is too stupid to
         * optimize it as such, we'd eat an uncomfortably large amount of stack
         * space per recursion level (due to the deletable[] array).  A failure is
         * improbable since the number of levels isn't likely to be large ... but
         * just in case, let's hand-optimize into a loop.
         */
        if recurse_to != InvalidBlockNumber {
            blkno = recurse_to;

            /* check for vacuum delay while not holding any buffer lock */
            vacuum_delay_point(false);

            buffer = ReadBufferExtended(rel, MAIN_FORKNUM, blkno, RBM_NORMAL, (*info).strategy);
            continue 'restart;
        }
        break;
    }
}

/*
 * Scan all internal pages, and try to delete their empty child pages.
 */
unsafe fn gistvacuum_delete_empty_pages(info: *mut IndexVacuumInfo, vstate: *mut GistVacState) {
    let rel: Relation = (*info).index;
    let mut empty_pages_remaining: BlockNumber;
    let mut blkno: uint64 = 0; /* uninitialized in the C; set by intset_iterate_next */

    /*
     * Rescan all inner pages to find those that have empty child pages.
     */
    /* uint64 stored in a BlockNumber, truncated as in the C */
    empty_pages_remaining = intset_num_entries((*vstate).empty_leaf_set) as BlockNumber;
    intset_begin_iterate((*vstate).internal_page_set);
    while empty_pages_remaining > 0
        && intset_iterate_next((*vstate).internal_page_set, &raw mut blkno)
    {
        let buffer: Buffer;
        let page: Page;
        let mut off: OffsetNumber;
        let maxoff: OffsetNumber;
        let mut todelete: [OffsetNumber; MaxOffsetNumber as usize] = [0; MaxOffsetNumber as usize]; /* uninitialized in the C */
        let mut leafs_to_delete: [BlockNumber; MaxOffsetNumber as usize] =
            [0; MaxOffsetNumber as usize]; /* uninitialized in the C */
        let mut ntodelete: c_int;
        let mut deleted: c_int;

        buffer = ReadBufferExtended(
            rel,
            MAIN_FORKNUM,
            blkno as BlockNumber,
            RBM_NORMAL,
            (*info).strategy,
        );

        LockBuffer(buffer, GIST_SHARE);
        page = BufferGetPage(buffer);

        if PageIsNew(page) || GistPageIsDeleted(page) != 0 || GistPageIsLeaf(page) != 0 {
            /*
             * This page was an internal page earlier, but now it's something
             * else. Shouldn't happen...
             */
            Assert!(false);
            UnlockReleaseBuffer(buffer);
            continue;
        }

        /*
         * Scan all the downlinks, and see if any of them point to empty leaf
         * pages.
         */
        maxoff = PageGetMaxOffsetNumber(page);
        ntodelete = 0;
        off = FirstOffsetNumber;
        while off <= maxoff && ntodelete < maxoff as c_int - 1 {
            let iid: ItemId = PageGetItemId(page, off);
            let idxtuple: IndexTuple = PageGetItem(page, iid) as IndexTuple;
            let leafblk: BlockNumber;

            leafblk = ItemPointerGetBlockNumber(&raw const (*idxtuple).t_tid);
            if intset_is_member((*vstate).empty_leaf_set, leafblk as uint64) {
                /* ntodelete < maxoff - 1 < MaxOffsetNumber */
                *leafs_to_delete.as_mut_ptr().offset(ntodelete as isize) = leafblk;
                *todelete.as_mut_ptr().offset(ntodelete as isize) = off;
                ntodelete += 1;
            }
            off = OffsetNumberNext(off);
        }

        /*
         * In order to avoid deadlock, child page must be locked before
         * parent, so we must release the lock on the parent, lock the child,
         * and then re-acquire the lock the parent.  (And we wouldn't want to
         * do I/O, while holding a lock, anyway.)
         *
         * At the instant that we're not holding a lock on the parent, the
         * downlink might get moved by a concurrent insert, so we must
         * re-check that it still points to the same child page after we have
         * acquired both locks.  Also, another backend might have inserted a
         * tuple to the page, so that it is no longer empty.  gistdeletepage()
         * re-checks all these conditions.
         */
        LockBuffer(buffer, GIST_UNLOCK);

        deleted = 0;
        let mut i: c_int = 0;
        while i < ntodelete {
            let leafbuf: Buffer;

            /*
             * Don't remove the last downlink from the parent.  That would
             * confuse the insertion code.
             */
            if PageGetMaxOffsetNumber(page) == FirstOffsetNumber {
                break;
            }

            leafbuf = ReadBufferExtended(
                rel,
                MAIN_FORKNUM,
                *leafs_to_delete.as_ptr().offset(i as isize),
                RBM_NORMAL,
                (*info).strategy,
            );
            LockBuffer(leafbuf, GIST_EXCLUSIVE);
            gistcheckpage(rel, leafbuf);

            LockBuffer(buffer, GIST_EXCLUSIVE);
            /* OffsetNumber - int, computed in int and passed as an OffsetNumber */
            if gistdeletepage(
                info,
                (*vstate).stats,
                buffer,
                (*todelete.as_ptr().offset(i as isize) as c_int).wrapping_sub(deleted)
                    as OffsetNumber,
                leafbuf,
            ) {
                deleted += 1;
            }
            LockBuffer(buffer, GIST_UNLOCK);

            UnlockReleaseBuffer(leafbuf);
            i += 1;
        }

        ReleaseBuffer(buffer);

        /*
         * We can stop the scan as soon as we have seen the downlinks, even if
         * we were not able to remove them all.
         */
        /* BlockNumber -= int: computed in unsigned int */
        empty_pages_remaining = empty_pages_remaining.wrapping_sub(ntodelete as BlockNumber);
    }
}

/*
 * gistdeletepage takes a leaf page, and its parent, and tries to delete the
 * leaf.  Both pages must be locked.
 *
 * Even if the page was empty when we first saw it, a concurrent inserter might
 * have added a tuple to it since.  Similarly, the downlink might have moved.
 * We re-check all the conditions, to make sure the page is still deletable,
 * before modifying anything.
 *
 * Returns true, if the page was deleted, and false if a concurrent update
 * prevented it.
 */
unsafe fn gistdeletepage(
    info: *mut IndexVacuumInfo,
    stats: *mut IndexBulkDeleteResult,
    parentBuffer: Buffer,
    downlink: OffsetNumber,
    leafBuffer: Buffer,
) -> bool {
    let parentPage: Page = BufferGetPage(parentBuffer);
    let leafPage: Page = BufferGetPage(leafBuffer);
    let iid: ItemId;
    let idxtuple: IndexTuple;
    let recptr: XLogRecPtr;
    let txid: FullTransactionId;

    /*
     * Check that the leaf is still empty and deletable.
     */
    if GistPageIsLeaf(leafPage) == 0 {
        /* a leaf page should never become a non-leaf page */
        Assert!(false);
        return false;
    }

    if GistFollowRight(leafPage) != 0 {
        return false; /* don't mess with a concurrent page split */
    }

    if PageGetMaxOffsetNumber(leafPage) != InvalidOffsetNumber {
        return false; /* not empty anymore */
    }

    /*
     * Ok, the leaf is deletable.  Is the downlink in the parent page still
     * valid?  It might have been moved by a concurrent insert.  We could try
     * to re-find it by scanning the page again, possibly moving right if the
     * was split.  But for now, let's keep it simple and just give up.  The
     * next VACUUM will pick it up.
     */
    if PageIsNew(parentPage)
        || GistPageIsDeleted(parentPage) != 0
        || GistPageIsLeaf(parentPage) != 0
    {
        /* shouldn't happen, internal pages are never deleted */
        Assert!(false);
        return false;
    }

    if PageGetMaxOffsetNumber(parentPage) < downlink
        || PageGetMaxOffsetNumber(parentPage) <= FirstOffsetNumber
    {
        return false;
    }

    iid = PageGetItemId(parentPage, downlink);
    idxtuple = PageGetItem(parentPage, iid) as IndexTuple;
    if BufferGetBlockNumber(leafBuffer) != ItemPointerGetBlockNumber(&raw const (*idxtuple).t_tid) {
        return false;
    }

    /*
     * All good, proceed with the deletion.
     *
     * The page cannot be immediately recycled, because in-progress scans that
     * saw the downlink might still visit it.  Mark the page with the current
     * next-XID counter, so that we know when it can be recycled.  Once that
     * XID becomes older than GlobalXmin, we know that all scans that are
     * currently in progress must have ended.  (That's much more conservative
     * than needed, but let's keep it safe and simple.)
     */
    txid = ReadNextFullTransactionId();

    START_CRIT_SECTION();

    /* mark the page as deleted */
    MarkBufferDirty(leafBuffer);
    GistPageSetDeleted(leafPage, txid);
    (*stats).pages_newly_deleted = (*stats).pages_newly_deleted.wrapping_add(1);
    (*stats).pages_deleted = (*stats).pages_deleted.wrapping_add(1);

    /* remove the downlink from the parent */
    MarkBufferDirty(parentBuffer);
    PageIndexTupleDelete(parentPage, downlink);

    if RelationNeedsWAL((*info).index) {
        recptr = gistXLogPageDelete(leafBuffer, txid, parentBuffer, downlink);
    } else {
        recptr = XLogGetFakeLSN((*info).index);
    }
    PageSetLSN(parentPage, recptr);
    PageSetLSN(leafPage, recptr);

    END_CRIT_SECTION();

    true
}
