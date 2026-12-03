/*-------------------------------------------------------------------------
 *
 * ginbtree.rs
 *	  page utilities routines for the postgres inverted index access method.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginbtree.rs
 *
 * Ported from ginbtree.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(ginTraverseLock(_, _));
pg_check_decl!(ginFindLeafPage(_, _, _));
pg_check_decl!(ginStepRight(_, _, _));
pg_check_decl!(freeGinBtreeStack(_));
pg_check_decl!(ginInsertValue(_, _, _, _));

/*
 * Lock buffer by needed method for search.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginTraverseLock(buffer: Buffer, searchMode: bool) -> c_int {
    let page: Page;
    let mut access: c_int = GIN_SHARE;

    LockBuffer(buffer, GIN_SHARE as BufferLockMode);
    page = BufferGetPage(buffer);
    #[allow(clippy::collapsible_if, clippy::bool_comparison)]
    if GinPageIsLeaf(page) {
        if searchMode == false {
            /* we should relock our page */
            LockBuffer(buffer, GIN_UNLOCK as BufferLockMode);
            LockBuffer(buffer, GIN_EXCLUSIVE as BufferLockMode);

            /* But root can become non-leaf during relock */
            if !GinPageIsLeaf(page) {
                /* restore old lock type (very rare) */
                LockBuffer(buffer, GIN_UNLOCK as BufferLockMode);
                LockBuffer(buffer, GIN_SHARE as BufferLockMode);
            } else {
                access = GIN_EXCLUSIVE;
            }
        }
    }

    access
}

/*
 * Descend the tree to the leaf page that contains or would contain the key
 * we're searching for. The key should already be filled in 'btree', in
 * tree-type specific manner. If btree->fullScan is true, descends to the
 * leftmost leaf page.
 *
 * If 'searchmode' is false, on return stack->buffer is exclusively locked,
 * and the stack represents the full path to the root. Otherwise stack->buffer
 * is share-locked, and stack->parent is NULL.
 *
 * If 'rootConflictCheck' is true, tree root is checked for serialization
 * conflict.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginFindLeafPage(
    btree: GinBtree,
    searchMode: bool,
    rootConflictCheck: bool,
) -> *mut GinBtreeStack {
    let mut stack: *mut GinBtreeStack;

    stack = palloc_object::<GinBtreeStack>();
    (*stack).blkno = (*btree).rootBlkno;
    (*stack).buffer = ReadBuffer((*btree).index, (*btree).rootBlkno);
    (*stack).parent = null_mut();
    (*stack).predictNumber = 1;

    if rootConflictCheck {
        CheckForSerializableConflictIn((*btree).index, null_mut(), (*btree).rootBlkno);
    }

    loop {
        let mut page: Page;
        let child: BlockNumber;
        let access: c_int;

        (*stack).off = InvalidOffsetNumber;

        page = BufferGetPage((*stack).buffer);

        access = ginTraverseLock((*stack).buffer, searchMode);

        /*
         * If we're going to modify the tree, finish any incomplete splits we
         * encounter on the way.
         */
        if !searchMode && GinPageIsIncompleteSplit(page) {
            ginFinishOldSplit(btree, stack, null_mut(), access);
        }

        /*
         * ok, page is correctly locked, we should check to move right ..,
         * root never has a right link, so small optimization
         */
        while !(*btree).fullScan
            && (*stack).blkno != (*btree).rootBlkno
            && (*btree).isMoveRight.unwrap_unchecked()(btree, page)
        {
            let rightlink: BlockNumber = (*GinPageGetOpaque(page)).rightlink;

            if rightlink == InvalidBlockNumber {
                /* rightmost page */
                break;
            }

            (*stack).buffer = ginStepRight((*stack).buffer, (*btree).index, access);
            (*stack).blkno = rightlink;
            page = BufferGetPage((*stack).buffer);

            if !searchMode && GinPageIsIncompleteSplit(page) {
                ginFinishOldSplit(btree, stack, null_mut(), access);
            }
        }

        if GinPageIsLeaf(page) {
            /* we found, return locked page */
            return stack;
        }

        /* now we have correct buffer, try to find child */
        child = (*btree).findChildPage.unwrap_unchecked()(btree, stack);

        LockBuffer((*stack).buffer, GIN_UNLOCK as BufferLockMode);
        Assert!(child != InvalidBlockNumber);
        Assert!((*stack).blkno != child);

        if searchMode {
            /* in search mode we may forget path to leaf */
            (*stack).blkno = child;
            (*stack).buffer = ReleaseAndReadBuffer((*stack).buffer, (*btree).index, (*stack).blkno);
        } else {
            let ptr: *mut GinBtreeStack = palloc_object::<GinBtreeStack>();

            (*ptr).parent = stack;
            stack = ptr;
            (*stack).blkno = child;
            (*stack).buffer = ReadBuffer((*btree).index, (*stack).blkno);
            (*stack).predictNumber = 1;
        }
    }
}

/*
 * Step right from current page.
 *
 * The next page is locked first, before releasing the current page. This is
 * crucial to prevent concurrent VACUUM from deleting a page that we are about
 * to step to. (The lock-coupling isn't strictly necessary when we are
 * traversing the tree to find an insert location, because page deletion grabs
 * a cleanup lock on the root to prevent any concurrent inserts. See Page
 * deletion section in the README. But there's no harm in doing it always.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginStepRight(buffer: Buffer, index: Relation, lockmode: c_int) -> Buffer {
    pg_func!(ginStepRight);
    let nextbuffer: Buffer;
    let mut page: Page = BufferGetPage(buffer);
    let isLeaf: bool = GinPageIsLeaf(page);
    let isData: bool = GinPageIsData(page);
    let blkno: BlockNumber = (*GinPageGetOpaque(page)).rightlink;

    nextbuffer = ReadBuffer(index, blkno);
    LockBuffer(nextbuffer, lockmode as BufferLockMode);
    UnlockReleaseBuffer(buffer);

    /* Sanity check that the page we stepped to is of similar kind. */
    page = BufferGetPage(nextbuffer);
    if isLeaf != GinPageIsLeaf(page) || isData != GinPageIsData(page) {
        elog!(ERROR, "right sibling of GIN page is of different type");
    }

    nextbuffer
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn freeGinBtreeStack(mut stack: *mut GinBtreeStack) {
    while !stack.is_null() {
        let tmp: *mut GinBtreeStack = (*stack).parent;

        if (*stack).buffer != InvalidBuffer {
            ReleaseBuffer((*stack).buffer);
        }

        pfree(stack as *mut c_void);
        stack = tmp;
    }
}

/*
 * Try to find parent for current stack position. Returns correct parent and
 * child's offset in stack->parent. The root page is never released, to
 * prevent conflict with vacuum process.
 */
unsafe fn ginFindParents(btree: GinBtree, stack: *mut GinBtreeStack) {
    pg_func!(ginFindParents);
    let mut page: Page;
    let mut buffer: Buffer;
    let mut blkno: BlockNumber;
    let mut leftmostBlkno: BlockNumber;
    let mut offset: OffsetNumber;
    let mut root: *mut GinBtreeStack;
    let ptr: *mut GinBtreeStack;

    /*
     * Unwind the stack all the way up to the root, leaving only the root
     * item.
     *
     * Be careful not to release the pin on the root page! The pin on root
     * page is required to lock out concurrent vacuums on the tree.
     */
    root = (*stack).parent;
    while !(*root).parent.is_null() {
        ReleaseBuffer((*root).buffer);
        root = (*root).parent;
    }

    Assert!((*root).blkno == (*btree).rootBlkno);
    Assert!(BufferGetBlockNumber((*root).buffer) == (*btree).rootBlkno);
    (*root).off = InvalidOffsetNumber;

    blkno = (*root).blkno;
    buffer = (*root).buffer;

    ptr = palloc_object::<GinBtreeStack>();

    loop {
        LockBuffer(buffer, GIN_EXCLUSIVE as BufferLockMode);
        page = BufferGetPage(buffer);
        if GinPageIsLeaf(page) {
            elog!(ERROR, "Lost path");
        }

        if GinPageIsIncompleteSplit(page) {
            Assert!(blkno != (*btree).rootBlkno);
            (*ptr).blkno = blkno;
            (*ptr).buffer = buffer;

            /*
             * parent may be wrong, but if so, the ginFinishSplit call will
             * recurse to call ginFindParents again to fix it.
             */
            (*ptr).parent = root;
            (*ptr).off = InvalidOffsetNumber;

            ginFinishOldSplit(btree, ptr, null_mut(), GIN_EXCLUSIVE);
        }

        leftmostBlkno = (*btree).getLeftMostChild.unwrap_unchecked()(btree, page);

        loop {
            offset = (*btree).findChildPtr.unwrap_unchecked()(
                btree,
                page,
                (*stack).blkno,
                InvalidOffsetNumber,
            );
            if offset != InvalidOffsetNumber {
                break;
            }
            blkno = (*GinPageGetOpaque(page)).rightlink;
            if blkno == InvalidBlockNumber {
                /* Link not present in this level */
                LockBuffer(buffer, GIN_UNLOCK as BufferLockMode);
                /* Do not release pin on the root buffer */
                if buffer != (*root).buffer {
                    ReleaseBuffer(buffer);
                }
                break;
            }
            buffer = ginStepRight(buffer, (*btree).index, GIN_EXCLUSIVE);
            page = BufferGetPage(buffer);

            /* finish any incomplete splits, as above */
            if GinPageIsIncompleteSplit(page) {
                Assert!(blkno != (*btree).rootBlkno);
                (*ptr).blkno = blkno;
                (*ptr).buffer = buffer;
                (*ptr).parent = root;
                (*ptr).off = InvalidOffsetNumber;

                ginFinishOldSplit(btree, ptr, null_mut(), GIN_EXCLUSIVE);
            }
        }

        if blkno != InvalidBlockNumber {
            (*ptr).blkno = blkno;
            (*ptr).buffer = buffer;
            (*ptr).parent = root; /* it may be wrong, but in next call we will
             * correct */
            (*ptr).off = offset;
            (*stack).parent = ptr;
            return;
        }

        /* Descend down to next level */
        blkno = leftmostBlkno;
        buffer = ReadBuffer((*btree).index, blkno);
    }
}

/*
 * Insert a new item to a page.
 *
 * Returns true if the insertion was finished. On false, the page was split and
 * the parent needs to be updated. (A root split returns true as it doesn't
 * need any further action by the caller to complete.)
 *
 * When inserting a downlink to an internal page, 'childbuf' contains the
 * child page that was split. Its GIN_INCOMPLETE_SPLIT flag will be cleared
 * atomically with the insert. Also, the existing item at offset stack->off
 * in the target page is updated to point to updateblkno.
 *
 * stack->buffer is locked on entry, and is kept locked.
 * Likewise for childbuf, if given.
 */
unsafe fn ginPlaceToPage(
    btree: GinBtree,
    stack: *mut GinBtreeStack,
    insertdata: *mut c_void,
    updateblkno: BlockNumber,
    childbuf: Buffer,
    buildStats: *mut GinStatsData,
) -> bool {
    pg_func!(ginPlaceToPage);
    let page: Page = BufferGetPage((*stack).buffer);
    let result: bool;
    let rc: GinPlaceToPageRC;
    let mut xlflags: uint16 = 0;
    let mut childpage: Page = null_mut();
    let mut newlpage: Page = null_mut();
    let mut newrpage: Page = null_mut();
    let mut ptp_workspace: *mut c_void = null_mut();
    let tmpCxt: MemoryContext;
    let oldCxt: MemoryContext;

    /*
     * We do all the work of this function and its subfunctions in a temporary
     * memory context.  This avoids leakages and simplifies APIs, since some
     * subfunctions allocate storage that has to survive until we've finished
     * the WAL insertion.
     */
    tmpCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"ginPlaceToPage temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldCxt = MemoryContextSwitchTo(tmpCxt);

    if GinPageIsData(page) {
        xlflags = (xlflags as c_int | GIN_INSERT_ISDATA) as uint16;
    }
    if GinPageIsLeaf(page) {
        xlflags = (xlflags as c_int | GIN_INSERT_ISLEAF) as uint16;
        Assert!(!BufferIsValid(childbuf));
        Assert!(updateblkno == InvalidBlockNumber);
    } else {
        Assert!(BufferIsValid(childbuf));
        Assert!(updateblkno != InvalidBlockNumber);
        childpage = BufferGetPage(childbuf);
    }

    /*
     * See if the incoming tuple will fit on the page.  beginPlaceToPage will
     * decide if the page needs to be split, and will compute the split
     * contents if so.  See comments for beginPlaceToPage and execPlaceToPage
     * functions for more details of the API here.
     */
    rc = (*btree).beginPlaceToPage.unwrap_unchecked()(
        btree,
        (*stack).buffer,
        stack,
        insertdata,
        updateblkno,
        &raw mut ptp_workspace,
        &raw mut newlpage,
        &raw mut newrpage,
    );

    if rc == GPTP_NO_WORK {
        /* Nothing to do */
        result = true;
    } else if rc == GPTP_INSERT {
        /* It will fit, perform the insertion */
        START_CRIT_SECTION();

        if RelationNeedsWAL((*btree).index) && !(*btree).isBuild {
            XLogBeginInsert();
        }

        /*
         * Perform the page update, dirty and register stack->buffer, and
         * register any extra WAL data.
         */
        (*btree).execPlaceToPage.unwrap_unchecked()(
            btree,
            (*stack).buffer,
            stack,
            insertdata,
            updateblkno,
            ptp_workspace,
        );

        /* An insert to an internal page finishes the split of the child. */
        if BufferIsValid(childbuf) {
            let o: GinPageOpaque = GinPageGetOpaque(childpage);

            (*o).flags = ((*o).flags as c_int & !GIN_INCOMPLETE_SPLIT) as uint16;
            MarkBufferDirty(childbuf);
            if RelationNeedsWAL((*btree).index) && !(*btree).isBuild {
                XLogRegisterBuffer(1, childbuf, REGBUF_STANDARD as uint8);
            }
        }

        if RelationNeedsWAL((*btree).index) && !(*btree).isBuild {
            let recptr: XLogRecPtr;
            let mut xlrec: MaybeUninit<ginxlogInsert> = MaybeUninit::uninit();
            let mut childblknos: MaybeUninit<[BlockIdData; 2]> = MaybeUninit::uninit();

            (*xlrec.as_mut_ptr()).flags = xlflags;

            XLogRegisterData(
                xlrec.as_ptr() as *const c_void,
                size_of::<ginxlogInsert>() as uint32,
            );

            /*
             * Log information about child if this was an insertion of a
             * downlink.
             */
            if BufferIsValid(childbuf) {
                BlockIdSet(
                    childblknos.as_mut_ptr().cast::<BlockIdData>(),
                    BufferGetBlockNumber(childbuf),
                );
                BlockIdSet(
                    childblknos.as_mut_ptr().cast::<BlockIdData>().add(1),
                    (*GinPageGetOpaque(childpage)).rightlink,
                );
                XLogRegisterData(
                    childblknos.as_ptr() as *const c_void,
                    (size_of::<BlockIdData>() * 2) as uint32,
                );
            }

            recptr = XLogInsert(RM_GIN_ID as RmgrId, XLOG_GIN_INSERT as uint8);
            PageSetLSN(page, recptr);
            if BufferIsValid(childbuf) {
                PageSetLSN(childpage, recptr);
            }
        }

        END_CRIT_SECTION();

        /* Insertion is complete. */
        result = true;
    } else if rc == GPTP_SPLIT {
        /*
         * Didn't fit, need to split.  The split has been computed in newlpage
         * and newrpage, which are pointers to palloc'd pages, not associated
         * with buffers.  stack->buffer is not touched yet.
         */
        let rbuffer: Buffer;
        let savedRightLink: BlockNumber;
        /*
         * uninitialized in the C: its padding bytes reach the WAL record.
         * Zeroed here so that they are deterministic.
         */
        let mut data: MaybeUninit<ginxlogSplit> = MaybeUninit::zeroed();
        let datap: *mut ginxlogSplit = data.as_mut_ptr();
        let mut lbuffer: Buffer = InvalidBuffer;
        let mut newrootpg: Page = null_mut();

        /* Get a new index page to become the right page */
        rbuffer = GinNewBuffer((*btree).index);

        /* During index build, count the new page */
        if !buildStats.is_null() {
            if (*btree).isData {
                (*buildStats).nDataPages = (*buildStats).nDataPages.wrapping_add(1);
            } else {
                (*buildStats).nEntryPages = (*buildStats).nEntryPages.wrapping_add(1);
            }
        }

        savedRightLink = (*GinPageGetOpaque(page)).rightlink;

        /* Begin setting up WAL record */
        (*datap).locator = (*(*btree).index).rd_locator;
        (*datap).flags = xlflags;
        if BufferIsValid(childbuf) {
            (*datap).leftChildBlkno = BufferGetBlockNumber(childbuf);
            (*datap).rightChildBlkno = (*GinPageGetOpaque(childpage)).rightlink;
        } else {
            /* data.leftChildBlkno = data.rightChildBlkno = InvalidBlockNumber; */
            (*datap).rightChildBlkno = InvalidBlockNumber;
            (*datap).leftChildBlkno = (*datap).rightChildBlkno;
        }

        if (*stack).parent.is_null() {
            /*
             * splitting the root, so we need to allocate new left page and
             * place pointers to left and right page on root page.
             */
            lbuffer = GinNewBuffer((*btree).index);

            /* During index build, count the new left page */
            if !buildStats.is_null() {
                if (*btree).isData {
                    (*buildStats).nDataPages = (*buildStats).nDataPages.wrapping_add(1);
                } else {
                    (*buildStats).nEntryPages = (*buildStats).nEntryPages.wrapping_add(1);
                }
            }

            (*datap).rrlink = InvalidBlockNumber;
            (*datap).flags = ((*datap).flags as c_int | GIN_SPLIT_ROOT) as uint16;

            (*GinPageGetOpaque(newrpage)).rightlink = InvalidBlockNumber;
            (*GinPageGetOpaque(newlpage)).rightlink = BufferGetBlockNumber(rbuffer);

            /*
             * Construct a new root page containing downlinks to the new left
             * and right pages.  (Do this in a temporary copy rather than
             * overwriting the original page directly, since we're not in the
             * critical section yet.)
             */
            newrootpg = PageGetTempPage(newrpage);
            GinInitPage(
                newrootpg,
                ((*GinPageGetOpaque(newlpage)).flags as c_int & !(GIN_LEAF | GIN_COMPRESSED))
                    as uint32,
                BLCKSZ as Size,
            );

            (*btree).fillRoot.unwrap_unchecked()(
                btree,
                newrootpg,
                BufferGetBlockNumber(lbuffer),
                newlpage,
                BufferGetBlockNumber(rbuffer),
                newrpage,
            );

            if GinPageIsLeaf(BufferGetPage((*stack).buffer)) {
                PredicateLockPageSplit(
                    (*btree).index,
                    BufferGetBlockNumber((*stack).buffer),
                    BufferGetBlockNumber(lbuffer),
                );

                PredicateLockPageSplit(
                    (*btree).index,
                    BufferGetBlockNumber((*stack).buffer),
                    BufferGetBlockNumber(rbuffer),
                );
            }
        } else {
            /* splitting a non-root page */
            (*datap).rrlink = savedRightLink;

            (*GinPageGetOpaque(newrpage)).rightlink = savedRightLink;
            {
                let o: GinPageOpaque = GinPageGetOpaque(newlpage);

                (*o).flags = ((*o).flags as c_int | GIN_INCOMPLETE_SPLIT) as uint16;
            }
            (*GinPageGetOpaque(newlpage)).rightlink = BufferGetBlockNumber(rbuffer);

            if GinPageIsLeaf(BufferGetPage((*stack).buffer)) {
                PredicateLockPageSplit(
                    (*btree).index,
                    BufferGetBlockNumber((*stack).buffer),
                    BufferGetBlockNumber(rbuffer),
                );
            }
        }

        /*
         * OK, we have the new contents of the left page in a temporary copy
         * now (newlpage), and likewise for the new contents of the
         * newly-allocated right block. The original page is still unchanged.
         *
         * If this is a root split, we also have a temporary page containing
         * the new contents of the root.
         */

        START_CRIT_SECTION();

        MarkBufferDirty(rbuffer);
        MarkBufferDirty((*stack).buffer);

        /*
         * Restore the temporary copies over the real buffers.
         */
        if (*stack).parent.is_null() {
            /* Splitting the root, three pages to update */
            MarkBufferDirty(lbuffer);
            memcpy(
                page as *mut c_void,
                newrootpg as *const c_void,
                BLCKSZ as usize,
            );
            memcpy(
                BufferGetPage(lbuffer) as *mut c_void,
                newlpage as *const c_void,
                BLCKSZ as usize,
            );
            memcpy(
                BufferGetPage(rbuffer) as *mut c_void,
                newrpage as *const c_void,
                BLCKSZ as usize,
            );
        } else {
            /* Normal split, only two pages to update */
            memcpy(
                page as *mut c_void,
                newlpage as *const c_void,
                BLCKSZ as usize,
            );
            memcpy(
                BufferGetPage(rbuffer) as *mut c_void,
                newrpage as *const c_void,
                BLCKSZ as usize,
            );
        }

        /* We also clear childbuf's INCOMPLETE_SPLIT flag, if passed */
        if BufferIsValid(childbuf) {
            let o: GinPageOpaque = GinPageGetOpaque(childpage);

            (*o).flags = ((*o).flags as c_int & !GIN_INCOMPLETE_SPLIT) as uint16;
            MarkBufferDirty(childbuf);
        }

        /* write WAL record */
        if RelationNeedsWAL((*btree).index) && !(*btree).isBuild {
            let recptr: XLogRecPtr;

            XLogBeginInsert();

            /*
             * We just take full page images of all the split pages. Splits
             * are uncommon enough that it's not worth complicating the code
             * to be more efficient.
             */
            if (*stack).parent.is_null() {
                XLogRegisterBuffer(0, lbuffer, (REGBUF_FORCE_IMAGE | REGBUF_STANDARD) as uint8);
                XLogRegisterBuffer(1, rbuffer, (REGBUF_FORCE_IMAGE | REGBUF_STANDARD) as uint8);
                XLogRegisterBuffer(
                    2,
                    (*stack).buffer,
                    (REGBUF_FORCE_IMAGE | REGBUF_STANDARD) as uint8,
                );
            } else {
                XLogRegisterBuffer(
                    0,
                    (*stack).buffer,
                    (REGBUF_FORCE_IMAGE | REGBUF_STANDARD) as uint8,
                );
                XLogRegisterBuffer(1, rbuffer, (REGBUF_FORCE_IMAGE | REGBUF_STANDARD) as uint8);
            }
            if BufferIsValid(childbuf) {
                XLogRegisterBuffer(3, childbuf, REGBUF_STANDARD as uint8);
            }

            XLogRegisterData(datap as *const c_void, size_of::<ginxlogSplit>() as uint32);

            recptr = XLogInsert(RM_GIN_ID as RmgrId, XLOG_GIN_SPLIT as uint8);

            PageSetLSN(page, recptr);
            PageSetLSN(BufferGetPage(rbuffer), recptr);
            if (*stack).parent.is_null() {
                PageSetLSN(BufferGetPage(lbuffer), recptr);
            }
            if BufferIsValid(childbuf) {
                PageSetLSN(childpage, recptr);
            }
        }
        END_CRIT_SECTION();

        /*
         * We can release the locks/pins on the new pages now, but keep
         * stack->buffer locked.  childbuf doesn't get unlocked either.
         */
        UnlockReleaseBuffer(rbuffer);
        if (*stack).parent.is_null() {
            UnlockReleaseBuffer(lbuffer);
        }

        /*
         * If we split the root, we're done. Otherwise the split is not
         * complete until the downlink for the new page has been inserted to
         * the parent.
         */
        result = (*stack).parent.is_null();
    } else {
        elog!(
            ERROR,
            "invalid return code from GIN beginPlaceToPage method: %d",
            rc as c_int
        );
        /* result = false;			/* keep compiler quiet */ */
    }

    /* Clean up temp context */
    MemoryContextSwitchTo(oldCxt);
    MemoryContextDelete(tmpCxt);

    result
}

/*
 * Finish a split by inserting the downlink for the new page to parent.
 *
 * On entry, stack->buffer is exclusively locked.
 *
 * If freestack is true, all the buffers are released and unlocked as we
 * crawl up the tree, and 'stack' is freed. Otherwise stack->buffer is kept
 * locked, and stack is unmodified, except for possibly moving right to find
 * the correct parent of page.
 */
unsafe fn ginFinishSplit(
    btree: GinBtree,
    mut stack: *mut GinBtreeStack,
    freestack: bool,
    buildStats: *mut GinStatsData,
) {
    let mut page: Page;
    let mut done: bool;
    let mut first: bool = true;

    /* this loop crawls up the stack until the insertion is complete */
    loop {
        let mut parent: *mut GinBtreeStack = (*stack).parent;
        let insertdata: *mut c_void;
        let updateblkno: BlockNumber;

        #[cfg(USE_INJECTION_POINTS)]
        {
            if GinPageIsLeaf(BufferGetPage((*stack).buffer)) {
                INJECTION_POINT(c"gin-leave-leaf-split-incomplete".as_ptr(), null_mut());
            } else {
                INJECTION_POINT(c"gin-leave-internal-split-incomplete".as_ptr(), null_mut());
            }
        }

        /* search parent to lock */
        LockBuffer((*parent).buffer, GIN_EXCLUSIVE as BufferLockMode);

        /*
         * If the parent page was incompletely split, finish that split first,
         * then continue with the current one.
         *
         * Note: we have to finish *all* incomplete splits we encounter, even
         * if we have to move right. Otherwise we might choose as the target a
         * page that has no downlink in the parent, and splitting it further
         * would fail.
         */
        if GinPageIsIncompleteSplit(BufferGetPage((*parent).buffer)) {
            ginFinishOldSplit(btree, parent, buildStats, GIN_EXCLUSIVE);
        }

        /* move right if it's needed */
        page = BufferGetPage((*parent).buffer);
        loop {
            (*parent).off = (*btree).findChildPtr.unwrap_unchecked()(
                btree,
                page,
                (*stack).blkno,
                (*parent).off,
            );
            if (*parent).off != InvalidOffsetNumber {
                break;
            }
            if GinPageRightMost(page) {
                /*
                 * rightmost page, but we don't find parent, we should use
                 * plain search...
                 */
                LockBuffer((*parent).buffer, GIN_UNLOCK as BufferLockMode);
                ginFindParents(btree, stack);
                parent = (*stack).parent;
                Assert!(!parent.is_null());
                break;
            }

            (*parent).buffer = ginStepRight((*parent).buffer, (*btree).index, GIN_EXCLUSIVE);
            (*parent).blkno = BufferGetBlockNumber((*parent).buffer);
            page = BufferGetPage((*parent).buffer);

            if GinPageIsIncompleteSplit(BufferGetPage((*parent).buffer)) {
                ginFinishOldSplit(btree, parent, buildStats, GIN_EXCLUSIVE);
            }
        }

        /* insert the downlink */
        insertdata = (*btree).prepareDownlink.unwrap_unchecked()(btree, (*stack).buffer);
        updateblkno = (*GinPageGetOpaque(BufferGetPage((*stack).buffer))).rightlink;
        done = ginPlaceToPage(
            btree,
            parent,
            insertdata,
            updateblkno,
            (*stack).buffer,
            buildStats,
        );
        pfree(insertdata);

        /*
         * If the caller requested to free the stack, unlock and release the
         * child buffer now. Otherwise keep it pinned and locked, but if we
         * have to recurse up the tree, we can unlock the upper pages, only
         * keeping the page at the bottom of the stack locked.
         */
        if !first || freestack {
            LockBuffer((*stack).buffer, GIN_UNLOCK as BufferLockMode);
        }
        if freestack {
            ReleaseBuffer((*stack).buffer);
            pfree(stack as *mut c_void);
        }
        stack = parent;

        first = false;
        if done {
            break;
        }
    }

    /* unlock the parent */
    LockBuffer((*stack).buffer, GIN_UNLOCK as BufferLockMode);

    if freestack {
        freeGinBtreeStack(stack);
    }
}

/*
 * An entry point to ginFinishSplit() that is used when we stumble upon an
 * existing incompletely split page in the tree, as opposed to completing a
 * split that we just made ourselves. The difference is that stack->buffer may
 * be merely share-locked on entry, and will be upgraded to exclusive mode.
 *
 * Note: Upgrading the lock momentarily releases it. Doing that in a scan
 * would not be OK, because a concurrent VACUUM might delete the page while
 * we're not holding the lock. It's OK in an insert, though, because VACUUM
 * has a different mechanism that prevents it from running concurrently with
 * inserts. (Namely, it holds a cleanup lock on the root.)
 */
unsafe fn ginFinishOldSplit(
    btree: GinBtree,
    stack: *mut GinBtreeStack,
    buildStats: *mut GinStatsData,
    access: c_int,
) {
    pg_func!(ginFinishOldSplit);
    INJECTION_POINT(c"gin-finish-incomplete-split".as_ptr(), null_mut());
    elog!(
        DEBUG1,
        "finishing incomplete split of block %u in gin index \"%s\"",
        (*stack).blkno,
        RelationGetRelationName((*btree).index)
    );

    if access == GIN_SHARE {
        LockBuffer((*stack).buffer, GIN_UNLOCK as BufferLockMode);
        LockBuffer((*stack).buffer, GIN_EXCLUSIVE as BufferLockMode);

        if !GinPageIsIncompleteSplit(BufferGetPage((*stack).buffer)) {
            /*
             * Someone else already completed the split while we were not
             * holding the lock.
             */
            return;
        }
    }

    ginFinishSplit(btree, stack, false, buildStats);
}

/*
 * Insert a value to tree described by stack.
 *
 * The value to be inserted is given in 'insertdata'. Its format depends
 * on whether this is an entry or data tree, ginInsertValue just passes it
 * through to the tree-specific callback function.
 *
 * During an index build, buildStats is non-null and the counters it contains
 * are incremented as needed.
 *
 * NB: the passed-in stack is freed, as though by freeGinBtreeStack.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginInsertValue(
    btree: GinBtree,
    stack: *mut GinBtreeStack,
    insertdata: *mut c_void,
    buildStats: *mut GinStatsData,
) {
    let done: bool;

    /* If the leaf page was incompletely split, finish the split first */
    if GinPageIsIncompleteSplit(BufferGetPage((*stack).buffer)) {
        ginFinishOldSplit(btree, stack, buildStats, GIN_EXCLUSIVE);
    }

    done = ginPlaceToPage(
        btree,
        stack,
        insertdata,
        InvalidBlockNumber,
        InvalidBuffer,
        buildStats,
    );
    if done {
        LockBuffer((*stack).buffer, GIN_UNLOCK as BufferLockMode);
        freeGinBtreeStack(stack);
    } else {
        ginFinishSplit(btree, stack, true, buildStats);
    }
}
