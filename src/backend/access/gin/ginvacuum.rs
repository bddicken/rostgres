/*-------------------------------------------------------------------------
 *
 * ginvacuum.rs
 *	  delete & vacuum routines for the postgres GIN
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginvacuum.rs
 *
 * Ported from ginvacuum.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ginVacuumItemPointers(_, _, _, _));
pg_check_decl!(ginbulkdelete(_, _, _, _));
pg_check_decl!(ginvacuumcleanup(_, _));
pg_check_decl!(GinPageIsRecyclable(_));

/*
 * The header declares the struct only (typedef struct GinVacuumState
 * GinVacuumState); this definition shadows the bindings' opaque type in this
 * file.  The exported functions take pg_sys::GinVacuumState and convert the
 * pointer on entry.
 */
#[repr(C)]
struct GinVacuumState {
    index: Relation,
    result: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
    ginstate: GinState,
    strategy: BufferAccessStrategy,
    tmpCxt: MemoryContext,
}

/* layout of the C's struct, from sizeof/offsetof compiled against the oracle */
const _: () = assert!(size_of::<GinVacuumState>() == 9704);
const _: () = assert!(offset_of!(GinVacuumState, index) == 0);
const _: () = assert!(offset_of!(GinVacuumState, result) == 8);
const _: () = assert!(offset_of!(GinVacuumState, callback) == 16);
const _: () = assert!(offset_of!(GinVacuumState, callback_state) == 24);
const _: () = assert!(offset_of!(GinVacuumState, ginstate) == 32);
const _: () = assert!(offset_of!(GinVacuumState, strategy) == 9688);
const _: () = assert!(offset_of!(GinVacuumState, tmpCxt) == 9696);

/*
 * Vacuums an uncompressed posting list. The size of the must can be specified
 * in number of items (nitems).
 *
 * If none of the items need to be removed, returns NULL. Otherwise returns
 * a new palloc'd array with the remaining items. The number of remaining
 * items is returned in *nremaining.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginVacuumItemPointers(
    gvs: *mut pg_sys::GinVacuumState,
    items: *mut ItemPointerData,
    nitem: c_int,
    nremaining: *mut c_int,
) -> ItemPointer {
    let gvs: *mut GinVacuumState = gvs as *mut GinVacuumState;
    let mut i: c_int;
    let mut remaining: c_int = 0;
    let mut tmpitems: ItemPointer = core::ptr::null_mut();

    /*
     * Iterate over TIDs array
     */
    i = 0;
    while i < nitem {
        if (*gvs).callback.unwrap_unchecked()(items.offset(i as isize), (*gvs).callback_state) {
            (*(*gvs).result).tuples_removed += 1.0;
            if tmpitems.is_null() {
                /*
                 * First TID to be deleted: allocate memory to hold the
                 * remaining items.
                 */
                tmpitems = palloc_array::<ItemPointerData>(nitem as Size);
                memcpy(
                    tmpitems as *mut c_void,
                    items as *const c_void,
                    size_of::<ItemPointerData>().wrapping_mul(i as Size),
                );
            }
        } else {
            (*(*gvs).result).num_index_tuples += 1.0;
            if !tmpitems.is_null() {
                *tmpitems.offset(remaining as isize) = *items.offset(i as isize);
            }
            /* <= i < nitem */
            remaining += 1;
        }
        i += 1;
    }

    *nremaining = remaining;
    tmpitems
}

/*
 * Create a WAL record for vacuuming entry tree leaf page.
 */
unsafe fn xlogVacuumPage(index: Relation, buffer: Buffer) {
    let page: Page = BufferGetPage(buffer);
    let recptr: XLogRecPtr;

    /* This is only used for entry tree leaf pages. */
    Assert!(!GinPageIsData(page));
    Assert!(GinPageIsLeaf(page));

    if !RelationNeedsWAL(index) {
        return;
    }

    /*
     * Always create a full image, we don't track the changes on the page at
     * any more fine-grained level. This could obviously be improved...
     */
    XLogBeginInsert();
    XLogRegisterBuffer(0, buffer, (REGBUF_FORCE_IMAGE | REGBUF_STANDARD) as uint8);

    recptr = XLogInsert(RM_GIN_ID as RmgrId, XLOG_GIN_VACUUM_PAGE as uint8);
    PageSetLSN(page, recptr);
}

/*
 * Stack entry used during posting tree empty-page deletion scan.
 *
 * One DataPageDeleteStack entry is allocated per tree level.  As
 * ginScanPostingTreeToDelete() recurses down the tree, each entry tracks
 * the buffer of the page currently being visited at that level ('buffer'),
 * and the buffer of its left sibling ('leftBuffer').  The left page is kept
 * pinned and exclusively locked because ginDeletePostingPage() needs it to
 * update the sibling chain; acquiring it later could deadlock with
 * ginStepRight(), which locks pages left-to-right.
 */
#[repr(C)]
struct DataPageDeleteStack {
    child: *mut DataPageDeleteStack,
    parent: *mut DataPageDeleteStack,

    buffer: Buffer, /* buffer for the page being visited at this
                     * tree level */
    leftBuffer: Buffer, /* pinned and locked rightmost non-deleted
                         * sibling to the left of the current page */
    myoff: OffsetNumber, /* offset of this page's downlink in the
                          * parent */
    isRoot: bool,
}

/* layout of the C's struct, from sizeof/offsetof compiled against the oracle */
const _: () = assert!(size_of::<DataPageDeleteStack>() == 32);
const _: () = assert!(offset_of!(DataPageDeleteStack, child) == 0);
const _: () = assert!(offset_of!(DataPageDeleteStack, parent) == 8);
const _: () = assert!(offset_of!(DataPageDeleteStack, buffer) == 16);
const _: () = assert!(offset_of!(DataPageDeleteStack, leftBuffer) == 20);
const _: () = assert!(offset_of!(DataPageDeleteStack, myoff) == 24);
const _: () = assert!(offset_of!(DataPageDeleteStack, isRoot) == 26);

/*
 * Delete a posting tree page.
 *
 * Removes the page identified by dBuffer from the posting tree by updating
 * the left sibling's rightlink (in lBuffer) to skip over the deleted page,
 * and removing the downlink from the parent page (in pBuffer).  All three
 * buffers must already have been pinned and exclusively locked by the caller.
 *
 * The buffers are NOT released nor unlocked here; the caller is responsible
 * for this.
 */
unsafe fn ginDeletePostingPage(
    gvs: *mut GinVacuumState,
    dBuffer: Buffer,
    lBuffer: Buffer,
    pBuffer: Buffer,
    myoff: OffsetNumber,
    _isParentRoot: bool,
) {
    let mut page: Page;
    let parentPage: Page;
    let rightlink: BlockNumber;
    let deleteBlkno: BlockNumber = BufferGetBlockNumber(dBuffer);

    /*
     * This function MUST be called only if someone of parent pages hold
     * exclusive cleanup lock. This guarantees that no insertions currently
     * happen in this subtree. Caller also acquires Exclusive locks on
     * deletable, parent and left pages.
     */

    page = BufferGetPage(dBuffer);
    rightlink = (*GinPageGetOpaque(page)).rightlink;

    Assert!((*GinPageGetOpaque(BufferGetPage(lBuffer))).rightlink == deleteBlkno);

    /*
     * Any insert which would have gone on the leaf block will now go to its
     * right sibling.
     */
    PredicateLockPageCombine((*gvs).index, deleteBlkno, rightlink);

    START_CRIT_SECTION();

    /* Unlink the page by changing left sibling's rightlink */
    page = BufferGetPage(lBuffer);
    (*GinPageGetOpaque(page)).rightlink = rightlink;

    /* Delete downlink from parent */
    parentPage = BufferGetPage(pBuffer);
    if ASSERT_CHECKING {
        let tod: *mut PostingItem = GinDataPageGetPostingItem(parentPage, myoff as c_int);

        Assert!(PostingItemGetBlockNumber(tod) == deleteBlkno);
    }
    GinPageDeletePostingItem(parentPage, myoff);

    page = BufferGetPage(dBuffer);

    /*
     * we shouldn't change rightlink field to save workability of running
     * search scan
     */

    /*
     * Mark page as deleted, and remember last xid which could know its
     * address.
     */
    GinPageSetDeleted(page);
    GinPageSetDeleteXid(page, ReadNextTransactionId());

    MarkBufferDirty(pBuffer);
    MarkBufferDirty(lBuffer);
    MarkBufferDirty(dBuffer);

    if RelationNeedsWAL((*gvs).index) {
        let recptr: XLogRecPtr;
        /* uninitialized in the C; zeroed so its padding is deterministic */
        let mut data: ginxlogDeletePage = core::mem::zeroed();

        /*
         * We can't pass REGBUF_STANDARD for the deleted page, because we
         * didn't set pd_lower on pre-9.4 versions. The page might've been
         * binary-upgraded from an older version, and hence not have pd_lower
         * set correctly. Ditto for the left page, but removing the item from
         * the parent updated its pd_lower, so we know that's OK at this
         * point.
         */
        XLogBeginInsert();
        XLogRegisterBuffer(0, dBuffer, 0);
        XLogRegisterBuffer(1, pBuffer, REGBUF_STANDARD as uint8);
        XLogRegisterBuffer(2, lBuffer, 0);

        data.parentOffset = myoff;
        data.rightLink = (*GinPageGetOpaque(page)).rightlink;
        data.deleteXid = GinPageGetDeleteXid(page);

        XLogRegisterData(
            (&raw const data) as *const c_void,
            size_of::<ginxlogDeletePage>() as uint32,
        );

        recptr = XLogInsert(RM_GIN_ID as RmgrId, XLOG_GIN_DELETE_PAGE as uint8);
        PageSetLSN(page, recptr);
        PageSetLSN(parentPage, recptr);
        PageSetLSN(BufferGetPage(lBuffer), recptr);
    }

    END_CRIT_SECTION();

    (*(*gvs).result).pages_newly_deleted = (*(*gvs).result).pages_newly_deleted.wrapping_add(1);
    (*(*gvs).result).pages_deleted = (*(*gvs).result).pages_deleted.wrapping_add(1);
}

/*
 * Scans a posting tree and deletes empty pages.
 *
 * The caller must hold a cleanup lock on the root page to prevent concurrent
 * inserts.  The entire path from the root down to the current page is kept
 * exclusively locked throughout the scan.  The left sibling at each level is
 * also kept locked, because ginDeletePostingPage() needs it to update the
 * rightlink of the left sibling; re-acquiring the left sibling lock later
 * could deadlock with ginStepRight(), which acquires page locks
 * left-to-right.
 *
 * All per-level state is carried in 'myStackItem': the buffer to process
 * (must already be pinned and exclusively locked), the left sibling buffer,
 * and this page's offset in the parent's downlink array.  The root entry is
 * set up by ginVacuumPostingTree(); child entries are populated here before
 * recursing.
 *
 * Returns true if the page was deleted, false otherwise.
 */
unsafe fn ginScanPostingTreeToDelete(
    gvs: *mut GinVacuumState,
    myStackItem: *mut DataPageDeleteStack,
) -> bool {
    let buffer: Buffer = (*myStackItem).buffer;
    let page: Page;
    let mut pageWasDeleted: bool = false;
    let isempty: bool;

    page = BufferGetPage(buffer);

    Assert!(GinPageIsData(page));

    if !GinPageIsLeaf(page) {
        let mut i: OffsetNumber;

        i = FirstOffsetNumber;
        while i <= (*GinPageGetOpaque(page)).maxoff {
            let pitem: *mut PostingItem = GinDataPageGetPostingItem(page, i as c_int);
            let childBuffer: Buffer;

            childBuffer = ReadBufferExtended(
                (*gvs).index,
                MAIN_FORKNUM,
                PostingItemGetBlockNumber(pitem),
                RBM_NORMAL,
                (*gvs).strategy,
            );
            LockBuffer(childBuffer, GIN_EXCLUSIVE as BufferLockMode);

            /* Allocate a child stack entry on first use; reuse thereafter */
            if (*myStackItem).child.is_null() {
                (*myStackItem).child = palloc0_object::<DataPageDeleteStack>();
                (*(*myStackItem).child).parent = myStackItem;
                (*(*myStackItem).child).leftBuffer = InvalidBuffer;
            }

            (*(*myStackItem).child).buffer = childBuffer;
            (*(*myStackItem).child).isRoot = false;
            (*(*myStackItem).child).myoff = i;

            /*
             * Recurse into child.  If the child page was deleted, its
             * downlink was removed from our page, so re-examine the same
             * offset; otherwise advance to the next downlink.
             */
            if !ginScanPostingTreeToDelete(gvs, (*myStackItem).child) {
                /* i++ (a uint16; maxoff comes from the page) */
                i = i.wrapping_add(1);
            }
        }
        (*myStackItem).buffer = InvalidBuffer;

        /*
         * After processing all children at this level, release the child
         * level's leftBuffer if we're at the rightmost page.  There is no
         * right sibling that could need it for deletion.
         */
        if GinPageRightMost(page) && BufferIsValid((*(*myStackItem).child).leftBuffer) {
            UnlockReleaseBuffer((*(*myStackItem).child).leftBuffer);
            (*(*myStackItem).child).leftBuffer = InvalidBuffer;
        }
    }

    if GinPageIsLeaf(page) {
        isempty = GinDataLeafPageIsEmpty(page);
    } else {
        isempty = (*GinPageGetOpaque(page)).maxoff < FirstOffsetNumber;
    }

    if isempty {
        /*
         * Proceed to the ginDeletePostingPage() if target page is not the
         * leftmost or the rightmost page.
         *
         * leftBuffer is the target's left sibling according to the parent
         * level, which is not necessarily its left sibling in the sibling
         * link chain (the rightlinks stored on pages): the new right half of
         * an incompletely split page is in the sibling chain, but has no
         * downlink yet.  ginDeletePostingPage isn't prepared to deal with
         * that, so we must refuse to delete when either the target or its
         * left sibling page is marked incompletely split.
         */
        if BufferIsValid((*myStackItem).leftBuffer)
            && !GinPageRightMost(page)
            && !GinPageIsIncompleteSplit(page)
            && !GinPageIsIncompleteSplit(BufferGetPage((*myStackItem).leftBuffer))
        {
            Assert!(!(*myStackItem).isRoot);
            ginDeletePostingPage(
                gvs,
                buffer,
                (*myStackItem).leftBuffer,
                (*(*myStackItem).parent).buffer,
                (*myStackItem).myoff,
                (*(*myStackItem).parent).isRoot,
            );
            pageWasDeleted = true;
        }
    }

    if !pageWasDeleted {
        /*
         * Keep this page as the new leftBuffer for this level: the next
         * sibling to the right might need it for deletion.  Release any
         * previously held left page first.
         */
        if BufferIsValid((*myStackItem).leftBuffer) {
            UnlockReleaseBuffer((*myStackItem).leftBuffer);
        }
        (*myStackItem).leftBuffer = buffer;
    } else {
        /*
         * Page was deleted; release the buffer.  leftBuffer remains the same.
         */
        UnlockReleaseBuffer(buffer);
    }

    pageWasDeleted
}

/*
 * Scan through posting tree leafs, delete empty tuples.  Returns true if there
 * is at least one empty page.
 */
unsafe fn ginVacuumPostingTreeLeaves(gvs: *mut GinVacuumState, mut blkno: BlockNumber) -> bool {
    let mut buffer: Buffer;
    let mut page: Page;
    let mut hasVoidPage: bool = false;
    let mut oldCxt: MemoryContext;

    /* Find leftmost leaf page of posting tree and lock it in exclusive mode */
    loop {
        let pitem: *mut PostingItem;

        buffer = ReadBufferExtended(
            (*gvs).index,
            MAIN_FORKNUM,
            blkno,
            RBM_NORMAL,
            (*gvs).strategy,
        );
        LockBuffer(buffer, GIN_SHARE as BufferLockMode);
        page = BufferGetPage(buffer);

        Assert!(GinPageIsData(page));

        if GinPageIsLeaf(page) {
            LockBuffer(buffer, GIN_UNLOCK as BufferLockMode);
            LockBuffer(buffer, GIN_EXCLUSIVE as BufferLockMode);

            if !GinPageIsLeaf(page) {
                /*
                 * The root page was a leaf page, but became an internal page
                 * while no lock was held.  Unlock and reacquire a share lock.
                 */
                UnlockReleaseBuffer(buffer);
                continue;
            }
            break;
        }

        Assert!(PageGetMaxOffsetNumber(page) >= FirstOffsetNumber);

        pitem = GinDataPageGetPostingItem(page, FirstOffsetNumber as c_int);
        blkno = PostingItemGetBlockNumber(pitem);
        Assert!(blkno != InvalidBlockNumber);

        UnlockReleaseBuffer(buffer);
    }

    /* Iterate all posting tree leaves using rightlinks and vacuum them */
    loop {
        oldCxt = MemoryContextSwitchTo((*gvs).tmpCxt);
        ginVacuumPostingTreeLeaf((*gvs).index, buffer, gvs as *mut pg_sys::GinVacuumState);
        MemoryContextSwitchTo(oldCxt);
        MemoryContextReset((*gvs).tmpCxt);

        if GinDataLeafPageIsEmpty(page) {
            hasVoidPage = true;
        }

        blkno = (*GinPageGetOpaque(page)).rightlink;

        UnlockReleaseBuffer(buffer);

        if blkno == InvalidBlockNumber {
            break;
        }

        /*
         * A safe point to delay/accept interrupts: the previous page has been
         * unlocked and released, so we hold no buffer content lock (nor any
         * other LWLock) here and CHECK_FOR_INTERRUPTS() can do its job.
         */
        vacuum_delay_point(false);

        buffer = ReadBufferExtended(
            (*gvs).index,
            MAIN_FORKNUM,
            blkno,
            RBM_NORMAL,
            (*gvs).strategy,
        );
        LockBuffer(buffer, GIN_EXCLUSIVE as BufferLockMode);
        page = BufferGetPage(buffer);
    }

    hasVoidPage
}

unsafe fn ginVacuumPostingTree(gvs: *mut GinVacuumState, rootBlkno: BlockNumber) {
    if ginVacuumPostingTreeLeaves(gvs, rootBlkno) {
        /*
         * There is at least one empty page.  So we have to rescan the tree
         * deleting empty pages.
         */
        let buffer: Buffer;
        /* uninitialized in the C; memset below */
        let mut root: MaybeUninit<DataPageDeleteStack> = MaybeUninit::uninit();
        let rootp: *mut DataPageDeleteStack = root.as_mut_ptr();
        let mut ptr: *mut DataPageDeleteStack;
        let mut tmp: *mut DataPageDeleteStack;
        let deleted: bool; /* PG_USED_FOR_ASSERTS_ONLY */

        buffer = ReadBufferExtended(
            (*gvs).index,
            MAIN_FORKNUM,
            rootBlkno,
            RBM_NORMAL,
            (*gvs).strategy,
        );

        /*
         * Lock posting tree root for cleanup to ensure there are no
         * concurrent inserts.
         */
        LockBufferForCleanup(buffer);

        memset(rootp as *mut c_void, 0, size_of::<DataPageDeleteStack>());
        (*rootp).buffer = buffer;
        (*rootp).leftBuffer = InvalidBuffer;
        (*rootp).myoff = InvalidOffsetNumber;
        (*rootp).isRoot = true;

        deleted = ginScanPostingTreeToDelete(gvs, rootp);
        Assert!(!deleted);

        ptr = (*rootp).child;

        while !ptr.is_null() {
            tmp = (*ptr).child;
            pfree(ptr as *mut c_void);
            ptr = tmp;
        }

        UnlockReleaseBuffer(buffer);
    }
}

/*
 * returns modified page or NULL if page isn't modified.
 * Function works with original page until first change is occurred,
 * then page is copied into temporary one.
 */
unsafe fn ginVacuumEntryPage(
    gvs: *mut GinVacuumState,
    buffer: Buffer,
    roots: *mut BlockNumber,
    nroot: *mut uint32,
) -> Page {
    pg_func!(ginVacuumEntryPage);
    let origpage: Page = BufferGetPage(buffer);
    let mut tmppage: Page;
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber = PageGetMaxOffsetNumber(origpage);

    tmppage = origpage;

    *nroot = 0;

    i = FirstOffsetNumber;
    while i <= maxoff {
        let mut itup: IndexTuple = PageGetItem(tmppage, PageGetItemId(tmppage, i)) as IndexTuple;

        if GinIsPostingTree(itup) {
            /*
             * store posting tree's roots for further processing, we can't
             * vacuum it just now due to risk of deadlocks with scans/inserts
             */
            *roots.add(*nroot as usize) = GinGetDownlink(itup);
            *nroot = (*nroot).wrapping_add(1);
        } else if GinGetNPosting(itup) > 0 {
            let mut nitems: c_int = 0; /* uninitialized in the C; both branches set it */
            let items_orig: ItemPointer;
            let free_items_orig: bool;
            let items: ItemPointer;

            /* Get list of item pointers from the tuple. */
            if GinItupIsCompressed(itup) {
                items_orig = ginPostingListDecode(
                    GinGetPosting(itup) as *mut GinPostingList,
                    &raw mut nitems,
                );
                free_items_orig = true;
            } else {
                items_orig = GinGetPosting(itup) as ItemPointer;
                nitems = GinGetNPosting(itup) as c_int;
                free_items_orig = false;
            }

            /* Remove any items from the list that need to be vacuumed. */
            items = ginVacuumItemPointers(
                gvs as *mut pg_sys::GinVacuumState,
                items_orig,
                nitems,
                &raw mut nitems,
            );

            if free_items_orig {
                pfree(items_orig as *mut c_void);
            }

            /* If any item pointers were removed, recreate the tuple. */
            if !items.is_null() {
                let attnum: OffsetNumber;
                let key: Datum;
                let mut category: GinNullCategory = 0; /* uninitialized in the C; set by the callee */
                let plist: *mut GinPostingList;
                let plistsize: c_int;

                if nitems > 0 {
                    plist = ginCompressPostingList(
                        items,
                        nitems,
                        GinMaxItemSize as c_int,
                        core::ptr::null_mut(),
                    );
                    plistsize = SizeOfGinPostingList(plist) as c_int;
                } else {
                    plist = core::ptr::null_mut();
                    plistsize = 0;
                }

                /*
                 * if we already created a temporary page, make changes in
                 * place
                 */
                if tmppage == origpage {
                    /*
                     * On first difference, create a temporary copy of the
                     * page and copy the tuple's posting list to it.
                     */
                    tmppage = PageGetTempPageCopy(origpage);

                    /* set itup pointer to new page */
                    itup = PageGetItem(tmppage, PageGetItemId(tmppage, i)) as IndexTuple;
                }

                attnum = gintuple_get_attrnum(&raw mut (*gvs).ginstate, itup);
                key = gintuple_get_key(&raw mut (*gvs).ginstate, itup, &raw mut category);
                itup = GinFormTuple(
                    &raw mut (*gvs).ginstate,
                    attnum,
                    key,
                    category,
                    plist as Pointer,
                    plistsize as Size,
                    nitems,
                    true,
                );
                if !plist.is_null() {
                    pfree(plist as *mut c_void);
                }
                PageIndexTupleDelete(tmppage, i);

                if PageAddItem(tmppage, itup, IndexTupleSize(itup), i, false, false) != i {
                    elog!(
                        ERROR,
                        "failed to add item to index page in \"%s\"",
                        RelationGetRelationName((*gvs).index)
                    );
                }

                pfree(itup as *mut c_void);
                pfree(items as *mut c_void);
            }
        }
        /* i++ (a uint16; maxoff comes from the page) */
        i = i.wrapping_add(1);
    }

    if tmppage == origpage {
        core::ptr::null_mut()
    } else {
        tmppage
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginbulkdelete(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
    callback: IndexBulkDeleteCallback,
    callback_state: *mut c_void,
) -> *mut IndexBulkDeleteResult {
    let index: Relation = (*info).index;
    let mut blkno: BlockNumber = GIN_ROOT_BLKNO as BlockNumber;
    /* uninitialized in the C; filled field by field below */
    let mut gvs: MaybeUninit<GinVacuumState> = MaybeUninit::uninit();
    let gvsp: *mut GinVacuumState = gvs.as_mut_ptr();
    let mut buffer: Buffer;
    /* uninitialized in the C; ginVacuumEntryPage fills the first nRoot */
    let mut rootOfPostingTree: MaybeUninit<
        [BlockNumber; BLCKSZ as usize / (size_of::<IndexTupleData>() + size_of::<ItemId>())],
    > = MaybeUninit::uninit();
    let rootOfPostingTreep: *mut BlockNumber = rootOfPostingTree.as_mut_ptr().cast::<BlockNumber>();
    let mut nRoot: uint32 = 0; /* uninitialized in the C; set by ginVacuumEntryPage */

    (*gvsp).tmpCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Gin vacuum temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    (*gvsp).index = index;
    (*gvsp).callback = callback;
    (*gvsp).callback_state = callback_state;
    (*gvsp).strategy = (*info).strategy;
    initGinState(&raw mut (*gvsp).ginstate, index);

    /* first time through? */
    if stats.is_null() {
        /* Yes, so initialize stats to zeroes */
        stats = palloc0_object::<IndexBulkDeleteResult>();
    }

    /*
     * The pending list might have already-dead TIDs that VACUUM now requires
     * us to remove from the index.  We must force cleanup of the pending list
     * now, before vacuuming proper begins, to make sure nothing is missed.
     *
     * When called by autovacuum, we won't necessarily _fully_ empty the
     * pending list.  This is still safe; concurrent inserters cannot insert
     * new tuples whose TIDs VACUUM needs us to remove.
     */
    ginInsertCleanup(
        &raw mut (*gvsp).ginstate,
        !(*info).is_autovacuum,
        false,
        true,
        stats,
    );

    /* we'll re-count the tuples each time */
    (*stats).num_index_tuples = 0.0;
    (*gvsp).result = stats;

    buffer = ReadBufferExtended(index, MAIN_FORKNUM, blkno, RBM_NORMAL, (*info).strategy);

    /* find leaf page */
    loop {
        let page: Page = BufferGetPage(buffer);
        let itup: IndexTuple;

        LockBuffer(buffer, GIN_SHARE as BufferLockMode);

        Assert!(!GinPageIsData(page));

        if GinPageIsLeaf(page) {
            LockBuffer(buffer, GIN_UNLOCK as BufferLockMode);
            LockBuffer(buffer, GIN_EXCLUSIVE as BufferLockMode);

            if blkno == GIN_ROOT_BLKNO as BlockNumber && !GinPageIsLeaf(page) {
                LockBuffer(buffer, GIN_UNLOCK as BufferLockMode);
                continue; /* check it one more */
            }
            break;
        }

        Assert!(PageGetMaxOffsetNumber(page) >= FirstOffsetNumber);

        itup = PageGetItem(page, PageGetItemId(page, FirstOffsetNumber)) as IndexTuple;
        blkno = GinGetDownlink(itup);
        Assert!(blkno != InvalidBlockNumber);

        UnlockReleaseBuffer(buffer);
        buffer = ReadBufferExtended(index, MAIN_FORKNUM, blkno, RBM_NORMAL, (*info).strategy);
    }

    /* right now we found leftmost page in entry's BTree */

    loop {
        let page: Page = BufferGetPage(buffer);
        let resPage: Page;
        let mut i: uint32;

        Assert!(!GinPageIsData(page));

        resPage = ginVacuumEntryPage(gvsp, buffer, rootOfPostingTreep, &raw mut nRoot);

        blkno = (*GinPageGetOpaque(page)).rightlink;

        if !resPage.is_null() {
            START_CRIT_SECTION();
            PageRestoreTempPage(resPage, page);
            MarkBufferDirty(buffer);
            xlogVacuumPage((*gvsp).index, buffer);
            END_CRIT_SECTION();
            UnlockReleaseBuffer(buffer);
        } else {
            UnlockReleaseBuffer(buffer);
        }

        vacuum_delay_point(false);

        i = 0;
        while i < nRoot {
            ginVacuumPostingTree(gvsp, *rootOfPostingTreep.add(i as usize));
            vacuum_delay_point(false);
            i += 1;
        }

        if blkno == InvalidBlockNumber {
            /* rightmost page */
            break;
        }

        buffer = ReadBufferExtended(index, MAIN_FORKNUM, blkno, RBM_NORMAL, (*info).strategy);
        LockBuffer(buffer, GIN_EXCLUSIVE as BufferLockMode);
    }

    MemoryContextDelete((*gvsp).tmpCxt);

    (*gvsp).result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginvacuumcleanup(
    info: *mut IndexVacuumInfo,
    mut stats: *mut IndexBulkDeleteResult,
) -> *mut IndexBulkDeleteResult {
    let index: Relation = (*info).index;
    let needLock: bool;
    let npages: BlockNumber;
    let mut blkno: BlockNumber;
    let mut totFreePages: BlockNumber;
    /* uninitialized in the C; initGinState fills it */
    let mut ginstate: MaybeUninit<GinState> = MaybeUninit::uninit();
    /* uninitialized in the C; memset below */
    let mut idxStat: MaybeUninit<GinStatsData> = MaybeUninit::uninit();
    let idxStatp: *mut GinStatsData = idxStat.as_mut_ptr();
    /* uninitialized in the C; both fields are set below */
    let mut p: BlockRangeReadStreamPrivate = core::mem::zeroed();
    let stream: *mut ReadStream;

    /*
     * In an autovacuum analyze, we want to clean up pending insertions.
     * Otherwise, an ANALYZE-only call is a no-op.
     */
    if (*info).analyze_only {
        if (*info).is_autovacuum {
            initGinState(ginstate.as_mut_ptr(), index);
            ginInsertCleanup(ginstate.as_mut_ptr(), false, true, true, stats);
        }
        return stats;
    }

    /*
     * Set up all-zero stats and cleanup pending inserts if ginbulkdelete
     * wasn't called
     */
    if stats.is_null() {
        stats = palloc0_object::<IndexBulkDeleteResult>();
        initGinState(ginstate.as_mut_ptr(), index);
        ginInsertCleanup(
            ginstate.as_mut_ptr(),
            !(*info).is_autovacuum,
            false,
            true,
            stats,
        );
    }

    memset(idxStatp as *mut c_void, 0, size_of::<GinStatsData>());

    /*
     * XXX we always report the heap tuple count as the number of index
     * entries.  This is bogus if the index is partial, but it's real hard to
     * tell how many distinct heap entries are referenced by a GIN index.
     */
    /* Max(double, int): the 0 is converted to double */
    (*stats).num_index_tuples = Max((*info).num_heap_tuples, 0 as f64);
    (*stats).estimated_count = (*info).estimated_count;

    /*
     * Need lock unless it's local to this backend.
     */
    needLock = !RELATION_IS_LOCAL(index);

    if needLock {
        LockRelationForExtension(index, ExclusiveLock as LOCKMODE);
    }
    npages = RelationGetNumberOfBlocks(index);
    if needLock {
        UnlockRelationForExtension(index, ExclusiveLock as LOCKMODE);
    }

    totFreePages = 0;

    /* Scan all blocks starting from the root using streaming reads */
    p.current_blocknum = GIN_ROOT_BLKNO as BlockNumber;
    p.last_exclusive = npages;

    /*
     * It is safe to use batchmode as block_range_read_stream_cb takes no
     * locks.
     */
    stream = read_stream_begin_relation(
        READ_STREAM_MAINTENANCE | READ_STREAM_FULL | READ_STREAM_USE_BATCHING,
        (*info).strategy,
        index,
        MAIN_FORKNUM,
        Some(block_range_read_stream_cb),
        (&raw mut p) as *mut c_void,
        0,
    );

    blkno = GIN_ROOT_BLKNO as BlockNumber;
    while blkno < npages {
        let buffer: Buffer;
        let page: Page;

        vacuum_delay_point(false);

        buffer = read_stream_next_buffer(stream, core::ptr::null_mut());

        LockBuffer(buffer, GIN_SHARE as BufferLockMode);
        page = BufferGetPage(buffer);

        if GinPageIsRecyclable(page) {
            Assert!(blkno != GIN_ROOT_BLKNO as BlockNumber);
            RecordFreeIndexPage(index, blkno);
            totFreePages = totFreePages.wrapping_add(1);
        } else if GinPageIsData(page) {
            (*idxStatp).nDataPages = (*idxStatp).nDataPages.wrapping_add(1);
        } else if !GinPageIsList(page) {
            (*idxStatp).nEntryPages = (*idxStatp).nEntryPages.wrapping_add(1);

            if GinPageIsLeaf(page) {
                (*idxStatp).nEntries = (*idxStatp)
                    .nEntries
                    .wrapping_add(PageGetMaxOffsetNumber(page) as int64);
            }
        }

        UnlockReleaseBuffer(buffer);
        /* < npages */
        blkno += 1;
    }

    Assert!(read_stream_next_buffer(stream, core::ptr::null_mut()) == InvalidBuffer);
    read_stream_end(stream);

    /* Update the metapage with accurate page and entry counts */
    (*idxStatp).nTotalPages = npages;
    ginUpdateStats((*info).index, idxStatp, false);

    /* Finally, vacuum the FSM */
    IndexFreeSpaceMapVacuum((*info).index);

    (*stats).pages_free = totFreePages;

    if needLock {
        LockRelationForExtension(index, ExclusiveLock as LOCKMODE);
    }
    (*stats).num_pages = RelationGetNumberOfBlocks(index);
    if needLock {
        UnlockRelationForExtension(index, ExclusiveLock as LOCKMODE);
    }

    stats
}

/*
 * Return whether Page can safely be recycled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GinPageIsRecyclable(page: Page) -> bool {
    let delete_xid: TransactionId;

    if PageIsNew(page) {
        return true;
    }

    if !GinPageIsDeleted(page) {
        return false;
    }

    delete_xid = GinPageGetDeleteXid(page);

    if !TransactionIdIsValid(delete_xid) {
        return true;
    }

    /*
     * If no backend still could view delete_xid as in running, all scans
     * concurrent with ginDeletePostingPage() must have finished.
     */
    GlobalVisCheckRemovableXid(core::ptr::null_mut(), delete_xid)
}
