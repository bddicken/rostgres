/*-------------------------------------------------------------------------
 *
 * ginfast.rs
 *	  Fast insert routines for the Postgres inverted index access method.
 *	  Pending entries are stored in linear list of pages.  Later on
 *	  (typically during VACUUM), ginInsertCleanup() will be invoked to
 *	  transfer pending entries into the regular index structure.  This
 *	  wins because bulk insertion is much more efficient than retail.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gin/ginfast.rs
 *
 * Ported from ginfast.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ginHeapTupleFastInsert(_, _));
pg_check_decl!(ginHeapTupleFastCollect(_, _, _, _, _, _));
pg_check_decl!(ginInsertCleanup(_, _, _, _, _));
pg_check_decl!(gin_clean_pending_list(_));

/* GUC parameter */
#[unsafe(no_mangle)]
pub static mut gin_pending_list_limit: c_int = 0;

/*
 * #define GIN_PAGE_FREESIZE \
 *	( (Size) BLCKSZ - MAXALIGN(SizeOfPageHeaderData) - MAXALIGN(sizeof(GinPageOpaqueData)) )
 */
const GIN_PAGE_FREESIZE: Size =
    (BLCKSZ as Size) - MAXALIGN(SizeOfPageHeaderData) - MAXALIGN(size_of::<GinPageOpaqueData>());

#[repr(C)]
struct KeyArray {
    keys: *mut Datum,                 /* expansible array */
    categories: *mut GinNullCategory, /* another expansible array */
    nvalues: int32,                   /* current number of valid entries */
    maxvalues: int32,                 /* allocated size of arrays */
}

/* layout of the C's struct, from sizeof/offsetof compiled against the oracle */
const _: () = assert!(size_of::<KeyArray>() == 24);
const _: () = assert!(offset_of!(KeyArray, keys) == 0);
const _: () = assert!(offset_of!(KeyArray, categories) == 8);
const _: () = assert!(offset_of!(KeyArray, nvalues) == 16);
const _: () = assert!(offset_of!(KeyArray, maxvalues) == 20);

/*
 * Build a pending-list page from the given array of tuples, and write it out.
 *
 * Returns amount of free space left on the page.
 */
unsafe fn writeListPage(
    index: Relation,
    buffer: Buffer,
    tuples: *const IndexTuple,
    ntuples: int32,
    rightlink: BlockNumber,
) -> int32 {
    pg_func!(writeListPage);
    let page: Page = BufferGetPage(buffer);
    let mut i: int32;
    let freesize: int32;
    let mut size: int32 = 0;
    let mut l: OffsetNumber;
    let mut off: OffsetNumber;
    /* uninitialized in the C; only the bytes written below are read */
    let mut workspace: MaybeUninit<PGAlignedBlock> = MaybeUninit::uninit();
    let mut ptr: *mut c_char;

    START_CRIT_SECTION();

    GinInitBuffer(buffer, GIN_LIST as uint32);

    off = FirstOffsetNumber;
    ptr = workspace.as_mut_ptr().cast::<c_char>(); /* workspace.data */

    i = 0;
    while i < ntuples {
        let this_size: c_int = IndexTupleSize(*tuples.offset(i as isize)) as c_int;

        memcpy(
            ptr as *mut c_void,
            *tuples.offset(i as isize) as *const c_void,
            this_size as Size,
        );
        ptr = ptr.wrapping_offset(this_size as isize);
        size = size.wrapping_add(this_size);

        l = PageAddItem(
            page,
            *tuples.offset(i as isize),
            this_size as Size,
            off,
            false,
            false,
        );

        if l == InvalidOffsetNumber {
            elog!(
                ERROR,
                "failed to add item to index page in \"%s\"",
                RelationGetRelationName(index)
            );
        }

        /* off++ (a uint16) */
        off = off.wrapping_add(1);
        i += 1;
    }

    Assert!(size <= BLCKSZ); /* else we overran workspace */

    (*GinPageGetOpaque(page)).rightlink = rightlink;

    /*
     * tail page may contain only whole row(s) or final part of row placed on
     * previous pages (a "row" here meaning all the index tuples generated for
     * one heap tuple)
     */
    if rightlink == InvalidBlockNumber {
        GinPageSetFullRow(page);
        (*GinPageGetOpaque(page)).maxoff = 1;
    } else {
        (*GinPageGetOpaque(page)).maxoff = 0;
    }

    MarkBufferDirty(buffer);

    if RelationNeedsWAL(index) {
        /* uninitialized in the C; zeroed so its padding is deterministic (it has none) */
        let mut data: ginxlogInsertListPage = core::mem::zeroed();
        let recptr: XLogRecPtr;

        data.rightlink = rightlink;
        data.ntuples = ntuples;

        XLogBeginInsert();
        XLogRegisterData(
            (&raw const data) as *const c_void,
            size_of::<ginxlogInsertListPage>() as uint32,
        );

        XLogRegisterBuffer(0, buffer, REGBUF_WILL_INIT as uint8);
        XLogRegisterBufData(
            0,
            workspace.as_ptr() as *const c_void, /* workspace.data */
            size as uint32,
        );

        recptr = XLogInsert(RM_GIN_ID as RmgrId, XLOG_GIN_INSERT_LISTPAGE as uint8);
        PageSetLSN(page, recptr);
    }

    /* get free space before releasing buffer */
    freesize = PageGetExactFreeSpace(page) as int32;

    END_CRIT_SECTION();

    UnlockReleaseBuffer(buffer);

    freesize
}

unsafe fn makeSublist(
    index: Relation,
    tuples: *mut IndexTuple,
    ntuples: int32,
    res: *mut GinMetaPageData,
) {
    let mut curBuffer: Buffer = InvalidBuffer;
    let mut prevBuffer: Buffer = InvalidBuffer;
    let mut i: c_int;
    let mut size: c_int = 0;
    let mut tupsize: c_int;
    let mut startTuple: c_int = 0;

    Assert!(ntuples > 0);

    /*
     * Split tuples into pages
     */
    i = 0;
    while i < ntuples {
        if curBuffer == InvalidBuffer {
            curBuffer = GinNewBuffer(index);

            if prevBuffer != InvalidBuffer {
                (*res).nPendingPages = (*res).nPendingPages.wrapping_add(1);
                writeListPage(
                    index,
                    prevBuffer,
                    tuples.offset(startTuple as isize),
                    i - startTuple,
                    BufferGetBlockNumber(curBuffer),
                );
            } else {
                (*res).head = BufferGetBlockNumber(curBuffer);
            }

            prevBuffer = curBuffer;
            startTuple = i;
            size = 0;
        }

        tupsize = MAXALIGN(IndexTupleSize(*tuples.offset(i as isize)))
            .wrapping_add(size_of::<ItemIdData>()) as c_int;

        if size.wrapping_add(tupsize) as Size > GinListPageSize {
            /* won't fit, force a new page and reprocess */
            i -= 1;
            curBuffer = InvalidBuffer;
        } else {
            size = size.wrapping_add(tupsize);
        }
        i += 1;
    }

    /*
     * Write last page
     */
    (*res).tail = BufferGetBlockNumber(curBuffer);
    (*res).tailFreeSize = writeListPage(
        index,
        curBuffer,
        tuples.offset(startTuple as isize),
        ntuples - startTuple,
        InvalidBlockNumber,
    ) as uint32;
    (*res).nPendingPages = (*res).nPendingPages.wrapping_add(1);
    /* that was only one heap tuple */
    (*res).nPendingHeapTuples = 1;
}

/*
 * Write the index tuples contained in *collector into the index's
 * pending list.
 *
 * Function guarantees that all these tuples will be inserted consecutively,
 * preserving order
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginHeapTupleFastInsert(
    ginstate: *mut GinState,
    collector: *mut GinTupleCollector,
) {
    pg_func!(ginHeapTupleFastInsert);
    let index: Relation = (*ginstate).index;
    let metabuffer: Buffer;
    let metapage: Page;
    let mut metadata: *mut GinMetaPageData = core::ptr::null_mut();
    let mut buffer: Buffer = InvalidBuffer;
    let mut page: Page = core::ptr::null_mut();
    /* uninitialized in the C; zeroed so its padding is deterministic */
    let mut data: ginxlogUpdateMeta = core::mem::zeroed();
    let mut separateList: bool = false;
    let mut needCleanup: bool = false;
    let cleanupSize: c_int;
    let needWal: bool;

    if (*collector).ntuples == 0 {
        return;
    }

    needWal = RelationNeedsWAL(index);

    data.locator = (*index).rd_locator;
    data.ntuples = 0;
    /* data.newRightlink = data.prevTail = InvalidBlockNumber; */
    data.prevTail = InvalidBlockNumber;
    data.newRightlink = data.prevTail;

    metabuffer = ReadBuffer(index, GIN_METAPAGE_BLKNO as BlockNumber);
    metapage = BufferGetPage(metabuffer);

    /*
     * An insertion to the pending list could logically belong anywhere in the
     * tree, so it conflicts with all serializable scans.  All scans acquire a
     * predicate lock on the metabuffer to represent that.  Therefore we'll
     * check for conflicts in, but not until we have the page locked and are
     * ready to modify the page.
     */

    if ((*collector).sumsize as Size)
        .wrapping_add(((*collector).ntuples as Size).wrapping_mul(size_of::<ItemIdData>()))
        > GinListPageSize
    {
        /*
         * Total size is greater than one page => make sublist
         */
        separateList = true;
    } else {
        LockBuffer(metabuffer, GIN_EXCLUSIVE as BufferLockMode);
        metadata = GinPageGetMeta(metapage);

        if (*metadata).head == InvalidBlockNumber
            || ((*collector).sumsize as Size)
                .wrapping_add(((*collector).ntuples as Size).wrapping_mul(size_of::<ItemIdData>()))
                > (*metadata).tailFreeSize as Size
        {
            /*
             * Pending list is empty or total size is greater than freespace
             * on tail page => make sublist
             *
             * We unlock metabuffer to keep high concurrency
             */
            separateList = true;
            LockBuffer(metabuffer, GIN_UNLOCK as BufferLockMode);
        }
    }

    if separateList {
        /*
         * We should make sublist separately and append it to the tail
         */
        let mut sublist: MaybeUninit<GinMetaPageData> = MaybeUninit::uninit();
        let sublistp: *mut GinMetaPageData = sublist.as_mut_ptr();

        memset(sublistp as *mut c_void, 0, size_of::<GinMetaPageData>());
        makeSublist(
            index,
            (*collector).tuples,
            (*collector).ntuples as int32,
            sublistp,
        );

        /*
         * metapage was unlocked, see above
         */
        LockBuffer(metabuffer, GIN_EXCLUSIVE as BufferLockMode);
        metadata = GinPageGetMeta(metapage);

        CheckForSerializableConflictIn(
            index,
            core::ptr::null_mut(),
            GIN_METAPAGE_BLKNO as BlockNumber,
        );

        if (*metadata).head == InvalidBlockNumber {
            /*
             * Main list is empty, so just insert sublist as main list
             */
            START_CRIT_SECTION();

            (*metadata).head = (*sublistp).head;
            (*metadata).tail = (*sublistp).tail;
            (*metadata).tailFreeSize = (*sublistp).tailFreeSize;

            (*metadata).nPendingPages = (*sublistp).nPendingPages;
            (*metadata).nPendingHeapTuples = (*sublistp).nPendingHeapTuples;

            if needWal {
                XLogBeginInsert();
            }
        } else {
            /*
             * Merge lists
             */
            data.prevTail = (*metadata).tail;
            data.newRightlink = (*sublistp).head;

            buffer = ReadBuffer(index, (*metadata).tail);
            LockBuffer(buffer, GIN_EXCLUSIVE as BufferLockMode);
            page = BufferGetPage(buffer);

            Assert!((*GinPageGetOpaque(page)).rightlink == InvalidBlockNumber);

            START_CRIT_SECTION();

            (*GinPageGetOpaque(page)).rightlink = (*sublistp).head;

            MarkBufferDirty(buffer);

            (*metadata).tail = (*sublistp).tail;
            (*metadata).tailFreeSize = (*sublistp).tailFreeSize;

            (*metadata).nPendingPages = (*metadata)
                .nPendingPages
                .wrapping_add((*sublistp).nPendingPages);
            (*metadata).nPendingHeapTuples = (*metadata)
                .nPendingHeapTuples
                .wrapping_add((*sublistp).nPendingHeapTuples);

            if needWal {
                XLogBeginInsert();
                XLogRegisterBuffer(1, buffer, REGBUF_STANDARD as uint8);
            }
        }
    } else {
        /*
         * Insert into tail page.  Metapage is already locked
         */
        let mut l: OffsetNumber;
        let mut off: OffsetNumber;
        let mut i: c_int;
        let mut tupsize: c_int;
        let mut ptr: *mut c_char;
        let collectordata: *mut c_char;

        CheckForSerializableConflictIn(
            index,
            core::ptr::null_mut(),
            GIN_METAPAGE_BLKNO as BlockNumber,
        );

        buffer = ReadBuffer(index, (*metadata).tail);
        LockBuffer(buffer, GIN_EXCLUSIVE as BufferLockMode);
        page = BufferGetPage(buffer);

        off = if PageIsEmpty(page) {
            FirstOffsetNumber
        } else {
            OffsetNumberNext(PageGetMaxOffsetNumber(page))
        };

        /* collectordata = ptr = (char *) palloc(collector->sumsize); */
        ptr = palloc((*collector).sumsize as Size) as *mut c_char;
        collectordata = ptr;

        data.ntuples = (*collector).ntuples as int32;

        START_CRIT_SECTION();

        if needWal {
            XLogBeginInsert();
        }

        /*
         * Increase counter of heap tuples
         */
        Assert!((*GinPageGetOpaque(page)).maxoff as int64 <= (*metadata).nPendingHeapTuples);
        (*GinPageGetOpaque(page)).maxoff = (*GinPageGetOpaque(page)).maxoff.wrapping_add(1);
        (*metadata).nPendingHeapTuples = (*metadata).nPendingHeapTuples.wrapping_add(1);

        /* int < uint32: compared as unsigned */
        i = 0;
        while (i as uint32) < (*collector).ntuples {
            tupsize = IndexTupleSize(*(*collector).tuples.offset(i as isize)) as c_int;
            l = PageAddItem(
                page,
                *(*collector).tuples.offset(i as isize),
                tupsize as Size,
                off,
                false,
                false,
            );

            if l == InvalidOffsetNumber {
                elog!(
                    ERROR,
                    "failed to add item to index page in \"%s\"",
                    RelationGetRelationName(index)
                );
            }

            memcpy(
                ptr as *mut c_void,
                *(*collector).tuples.offset(i as isize) as *const c_void,
                tupsize as Size,
            );
            ptr = ptr.wrapping_offset(tupsize as isize);

            /* off++ (a uint16) */
            off = off.wrapping_add(1);
            i += 1;
        }

        Assert!(
            (ptr as isize).wrapping_sub(collectordata as isize) <= (*collector).sumsize as isize
        );

        MarkBufferDirty(buffer);

        if needWal {
            XLogRegisterBuffer(1, buffer, REGBUF_STANDARD as uint8);
            XLogRegisterBufData(1, collectordata as *const c_void, (*collector).sumsize);
        }

        (*metadata).tailFreeSize = PageGetExactFreeSpace(page) as uint32;
    }

    /*
     * Set pd_lower just past the end of the metadata.  This is essential,
     * because without doing so, metadata will be lost if xlog.c compresses
     * the page.  (We must do this here because pre-v11 versions of PG did not
     * set the metapage's pd_lower correctly, so a pg_upgraded index might
     * contain the wrong value.)
     */
    (*(metapage as PageHeader)).pd_lower = (metadata as *mut c_char)
        .add(size_of::<GinMetaPageData>())
        .offset_from(metapage as *mut c_char) as uint16;

    /*
     * Write metabuffer, make xlog entry
     */
    MarkBufferDirty(metabuffer);

    if needWal {
        let recptr: XLogRecPtr;

        memcpy(
            (&raw mut data.metadata) as *mut c_void,
            metadata as *const c_void,
            size_of::<GinMetaPageData>(),
        );

        XLogRegisterBuffer(0, metabuffer, (REGBUF_WILL_INIT | REGBUF_STANDARD) as uint8);
        XLogRegisterData(
            (&raw const data) as *const c_void,
            size_of::<ginxlogUpdateMeta>() as uint32,
        );

        recptr = XLogInsert(RM_GIN_ID as RmgrId, XLOG_GIN_UPDATE_META_PAGE as uint8);
        PageSetLSN(metapage, recptr);

        if buffer != InvalidBuffer {
            PageSetLSN(page, recptr);
        }
    }

    if buffer != InvalidBuffer {
        UnlockReleaseBuffer(buffer);
    }

    /*
     * Force pending list cleanup when it becomes too long. And,
     * ginInsertCleanup could take significant amount of time, so we prefer to
     * call it when it can do all the work in a single collection cycle. In
     * non-vacuum mode, it shouldn't require maintenance_work_mem, so fire it
     * while pending list is still small enough to fit into
     * gin_pending_list_limit.
     *
     * ginInsertCleanup() should not be called inside our CRIT_SECTION.
     */
    cleanupSize = GinGetPendingListCleanupSize(index);
    if ((*metadata).nPendingPages as Size).wrapping_mul(GIN_PAGE_FREESIZE)
        > (cleanupSize as Size).wrapping_mul(1024 as Size)
    {
        needCleanup = true;
    }

    END_CRIT_SECTION();

    UnlockReleaseBuffer(metabuffer);

    /*
     * Since it could contend with concurrent cleanup process we cleanup
     * pending list not forcibly.
     */
    if needCleanup {
        ginInsertCleanup(ginstate, false, true, false, core::ptr::null_mut());
    }
}

/*
 * Create temporary index tuples for a single indexable item (one index column
 * for the heap tuple specified by ht_ctid), and append them to the array
 * in *collector.  They will subsequently be written out using
 * ginHeapTupleFastInsert.  Note that to guarantee consistent state, all
 * temp tuples for a given heap tuple must be written in one call to
 * ginHeapTupleFastInsert.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ginHeapTupleFastCollect(
    ginstate: *mut GinState,
    collector: *mut GinTupleCollector,
    attnum: OffsetNumber,
    value: Datum,
    isNull: bool,
    ht_ctid: ItemPointer,
) {
    pg_func!(ginHeapTupleFastCollect);
    let entries: *mut Datum;
    let mut categories: *mut GinNullCategory = core::ptr::null_mut(); /* uninitialized in the C */
    let mut i: int32;
    let mut nentries: int32 = 0; /* uninitialized in the C; set by the callee */

    /*
     * Extract the key values that need to be inserted in the index
     */
    entries = ginExtractEntries(
        ginstate,
        attnum,
        value,
        isNull,
        &raw mut nentries,
        &raw mut categories,
    );

    /*
     * Protect against integer overflow in allocation calculations
     */
    /* uint32 + int32 in uint32, then compared in size_t */
    if nentries < 0
        || (*collector).ntuples.wrapping_add(nentries as uint32) as Size
            > MaxAllocSize / size_of::<IndexTuple>()
    {
        elog!(ERROR, "too many entries for GIN index");
    }

    /*
     * Allocate/reallocate memory for storing collected tuples
     */
    if (*collector).tuples.is_null() {
        /*
         * Determine the number of elements to allocate in the tuples array
         * initially.  Make it a power of 2 to avoid wasting memory when
         * resizing (since palloc likes powers of 2).
         */
        (*collector).lentuples = pg_nextpower2_32(Max(16, nentries) as uint32);
        (*collector).tuples = palloc_array::<IndexTuple>((*collector).lentuples as Size);
    } else if (*collector).lentuples < (*collector).ntuples.wrapping_add(nentries as uint32) {
        /*
         * Advance lentuples to the next suitable power of 2.  This won't
         * overflow, though we could get to a value that exceeds
         * MaxAllocSize/sizeof(IndexTuple), causing an error in repalloc.
         */
        (*collector).lentuples =
            pg_nextpower2_32((*collector).ntuples.wrapping_add(nentries as uint32));
        (*collector).tuples =
            repalloc_array::<IndexTuple>((*collector).tuples, (*collector).lentuples as Size);
    }

    /*
     * Build an index tuple for each key value, and add to array.  In pending
     * tuples we just stick the heap TID into t_tid.
     */
    i = 0;
    while i < nentries {
        let itup: IndexTuple;

        itup = GinFormTuple(
            ginstate,
            attnum,
            *entries.offset(i as isize),
            *categories.offset(i as isize),
            core::ptr::null_mut(),
            0,
            0,
            true,
        );
        (*itup).t_tid = *ht_ctid;
        /* collector->tuples[collector->ntuples++] = itup; */
        *(*collector).tuples.add((*collector).ntuples as usize) = itup;
        (*collector).ntuples = (*collector).ntuples.wrapping_add(1);
        /* uint32 += size_t: computed in size_t, truncated */
        (*collector).sumsize =
            ((*collector).sumsize as Size).wrapping_add(IndexTupleSize(itup)) as uint32;
        i += 1;
    }
}

/*
 * Deletes pending list pages up to (not including) newHead page.
 * If newHead == InvalidBlockNumber then function drops the whole list.
 *
 * metapage is pinned and exclusive-locked throughout this function.
 */
unsafe fn shiftList(
    index: Relation,
    metabuffer: Buffer,
    newHead: BlockNumber,
    fill_fsm: bool,
    stats: *mut IndexBulkDeleteResult,
) {
    let metapage: Page;
    let metadata: *mut GinMetaPageData;
    let mut blknoToDelete: BlockNumber;

    metapage = BufferGetPage(metabuffer);
    metadata = GinPageGetMeta(metapage);
    blknoToDelete = (*metadata).head;

    loop {
        let mut page: Page;
        let mut i: c_int;
        let mut nDeletedHeapTuples: int64 = 0;
        /* uninitialized in the C; zeroed so its padding is deterministic */
        let mut data: ginxlogDeleteListPages = core::mem::zeroed();
        /* uninitialized in the C; elements 0..ndeleted are set before use */
        let mut buffers: [Buffer; GIN_NDELETE_AT_ONCE as usize] = [0; GIN_NDELETE_AT_ONCE as usize];
        let mut freespace: [BlockNumber; GIN_NDELETE_AT_ONCE as usize] =
            [0; GIN_NDELETE_AT_ONCE as usize];
        let buffersp: *mut Buffer = buffers.as_mut_ptr();
        let freespacep: *mut BlockNumber = freespace.as_mut_ptr();

        data.ndeleted = 0;
        while data.ndeleted < GIN_NDELETE_AT_ONCE && blknoToDelete != newHead {
            /* data.ndeleted < GIN_NDELETE_AT_ONCE here */
            *freespacep.offset(data.ndeleted as isize) = blknoToDelete;
            *buffersp.offset(data.ndeleted as isize) = ReadBuffer(index, blknoToDelete);
            LockBuffer(
                *buffersp.offset(data.ndeleted as isize),
                GIN_EXCLUSIVE as BufferLockMode,
            );
            page = BufferGetPage(*buffersp.offset(data.ndeleted as isize));

            /* < GIN_NDELETE_AT_ONCE */
            data.ndeleted += 1;

            Assert!(!GinPageIsDeleted(page));

            nDeletedHeapTuples =
                nDeletedHeapTuples.wrapping_add((*GinPageGetOpaque(page)).maxoff as int64);
            blknoToDelete = (*GinPageGetOpaque(page)).rightlink;
        }

        if !stats.is_null() {
            (*stats).pages_deleted = (*stats)
                .pages_deleted
                .wrapping_add(data.ndeleted as BlockNumber);
        }

        /*
         * This operation touches an unusually large number of pages, so
         * prepare the XLogInsert machinery for that before entering the
         * critical section.
         */
        if RelationNeedsWAL(index) {
            XLogEnsureRecordSpace(data.ndeleted, 0);
        }

        START_CRIT_SECTION();

        (*metadata).head = blknoToDelete;

        Assert!((*metadata).nPendingPages >= data.ndeleted as uint32);
        (*metadata).nPendingPages = (*metadata)
            .nPendingPages
            .wrapping_sub(data.ndeleted as uint32);
        Assert!((*metadata).nPendingHeapTuples >= nDeletedHeapTuples);
        (*metadata).nPendingHeapTuples = (*metadata)
            .nPendingHeapTuples
            .wrapping_sub(nDeletedHeapTuples);

        if blknoToDelete == InvalidBlockNumber {
            (*metadata).tail = InvalidBlockNumber;
            (*metadata).tailFreeSize = 0;
            (*metadata).nPendingPages = 0;
            (*metadata).nPendingHeapTuples = 0;
        }

        /*
         * Set pd_lower just past the end of the metadata.  This is essential,
         * because without doing so, metadata will be lost if xlog.c
         * compresses the page.  (We must do this here because pre-v11
         * versions of PG did not set the metapage's pd_lower correctly, so a
         * pg_upgraded index might contain the wrong value.)
         */
        (*(metapage as PageHeader)).pd_lower = (metadata as *mut c_char)
            .add(size_of::<GinMetaPageData>())
            .offset_from(metapage as *mut c_char)
            as uint16;

        MarkBufferDirty(metabuffer);

        i = 0;
        while i < data.ndeleted {
            page = BufferGetPage(*buffersp.offset(i as isize));
            (*GinPageGetOpaque(page)).flags = GIN_DELETED as uint16;
            MarkBufferDirty(*buffersp.offset(i as isize));
            i += 1;
        }

        if RelationNeedsWAL(index) {
            let recptr: XLogRecPtr;

            XLogBeginInsert();
            XLogRegisterBuffer(0, metabuffer, (REGBUF_WILL_INIT | REGBUF_STANDARD) as uint8);
            i = 0;
            while i < data.ndeleted {
                /* i + 1 <= GIN_NDELETE_AT_ONCE, converted to uint8 */
                XLogRegisterBuffer(
                    (i + 1) as uint8,
                    *buffersp.offset(i as isize),
                    REGBUF_WILL_INIT as uint8,
                );
                i += 1;
            }

            memcpy(
                (&raw mut data.metadata) as *mut c_void,
                metadata as *const c_void,
                size_of::<GinMetaPageData>(),
            );

            XLogRegisterData(
                (&raw const data) as *const c_void,
                size_of::<ginxlogDeleteListPages>() as uint32,
            );

            recptr = XLogInsert(RM_GIN_ID as RmgrId, XLOG_GIN_DELETE_LISTPAGE as uint8);
            PageSetLSN(metapage, recptr);

            i = 0;
            while i < data.ndeleted {
                page = BufferGetPage(*buffersp.offset(i as isize));
                PageSetLSN(page, recptr);
                i += 1;
            }
        }

        END_CRIT_SECTION();

        i = 0;
        while i < data.ndeleted {
            UnlockReleaseBuffer(*buffersp.offset(i as isize));
            i += 1;
        }

        i = 0;
        while fill_fsm && i < data.ndeleted {
            RecordFreeIndexPage(index, *freespacep.offset(i as isize));
            i += 1;
        }

        if blknoToDelete == newHead {
            break;
        }
    }
}

/* Initialize empty KeyArray */
unsafe fn initKeyArray(keys: *mut KeyArray, maxvalues: int32) {
    (*keys).keys = palloc_array::<Datum>(maxvalues as Size);
    (*keys).categories = palloc_array::<GinNullCategory>(maxvalues as Size);
    (*keys).nvalues = 0;
    (*keys).maxvalues = maxvalues;
}

/* Add datum to KeyArray, resizing if needed */
unsafe fn addDatum(keys: *mut KeyArray, datum: Datum, category: GinNullCategory) {
    if (*keys).nvalues >= (*keys).maxvalues {
        (*keys).maxvalues = (*keys).maxvalues.wrapping_mul(2);
        (*keys).keys = repalloc_array::<Datum>((*keys).keys, (*keys).maxvalues as Size);
        (*keys).categories =
            repalloc_array::<GinNullCategory>((*keys).categories, (*keys).maxvalues as Size);
    }

    *(*keys).keys.offset((*keys).nvalues as isize) = datum;
    *(*keys).categories.offset((*keys).nvalues as isize) = category;
    (*keys).nvalues = (*keys).nvalues.wrapping_add(1);
}

/*
 * Collect data from a pending-list page in preparation for insertion into
 * the main index.
 *
 * Go through all tuples >= startoff on page and collect values in accum
 *
 * Note that ka is just workspace --- it does not carry any state across
 * calls.
 */
unsafe fn processPendingPage(
    accum: *mut BuildAccumulator,
    ka: *mut KeyArray,
    page: Page,
    startoff: OffsetNumber,
) {
    /* uninitialized in the C; ItemPointerSetInvalid sets it */
    let mut heapptr: ItemPointerData = core::mem::zeroed();
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut attrnum: OffsetNumber;

    /* reset *ka to empty */
    (*ka).nvalues = 0;

    maxoff = PageGetMaxOffsetNumber(page);
    Assert!(maxoff >= FirstOffsetNumber);
    ItemPointerSetInvalid(&raw mut heapptr);
    attrnum = 0;

    i = startoff;
    while i <= maxoff {
        let itup: IndexTuple = PageGetItem(page, PageGetItemId(page, i)) as IndexTuple;
        let curattnum: OffsetNumber;
        let curkey: Datum;
        let mut curcategory: GinNullCategory = 0; /* uninitialized in the C; set by the callee */

        /* Check for change of heap TID or attnum */
        curattnum = gintuple_get_attrnum((*accum).ginstate, itup);

        if !ItemPointerIsValid(&raw const heapptr) {
            heapptr = (*itup).t_tid;
            attrnum = curattnum;
        } else if !(ItemPointerEquals(&raw const heapptr, &raw const (*itup).t_tid)
            && curattnum == attrnum)
        {
            /*
             * ginInsertBAEntries can insert several datums per call, but only
             * for one heap tuple and one column.  So call it at a boundary,
             * and reset ka.
             */
            ginInsertBAEntries(
                accum,
                &raw mut heapptr,
                attrnum,
                (*ka).keys,
                (*ka).categories,
                (*ka).nvalues,
            );
            (*ka).nvalues = 0;
            heapptr = (*itup).t_tid;
            attrnum = curattnum;
        }

        /* Add key to KeyArray */
        curkey = gintuple_get_key((*accum).ginstate, itup, &raw mut curcategory);
        addDatum(ka, curkey, curcategory);

        i = OffsetNumberNext(i);
    }

    /* Dump out all remaining keys */
    ginInsertBAEntries(
        accum,
        &raw mut heapptr,
        attrnum,
        (*ka).keys,
        (*ka).categories,
        (*ka).nvalues,
    );
}

/*
 * Move tuples from pending pages into regular GIN structure.
 *
 * On first glance it looks completely not crash-safe. But if we crash
 * after posting entries to the main index and before removing them from the
 * pending list, it's okay because when we redo the posting later on, nothing
 * bad will happen.
 *
 * fill_fsm indicates that ginInsertCleanup should add deleted pages
 * to FSM otherwise caller is responsible to put deleted pages into
 * FSM.
 *
 * If stats isn't null, we count deleted pending pages into the counts.
 */
/* the loop leaves only after fsm_vac = true: the C's initializer is a dead store, kept */
#[unsafe(no_mangle)]
#[allow(unused_assignments)]
pub unsafe extern "C" fn ginInsertCleanup(
    ginstate: *mut GinState,
    must_empty_list: bool,
    fill_fsm: bool,
    forceCleanup: bool,
    stats: *mut IndexBulkDeleteResult,
) {
    let index: Relation = (*ginstate).index;
    let metabuffer: Buffer;
    let mut buffer: Buffer;
    let metapage: Page;
    let mut page: Page;
    let metadata: *mut GinMetaPageData;
    let opCtx: MemoryContext;
    let oldCtx: MemoryContext;
    /* uninitialized in the C; ginInitBA and the assignment below fill it */
    let mut accum: MaybeUninit<BuildAccumulator> = MaybeUninit::uninit();
    let accump: *mut BuildAccumulator = accum.as_mut_ptr();
    /* uninitialized in the C; initKeyArray fills it */
    let mut datums: MaybeUninit<KeyArray> = MaybeUninit::uninit();
    let datumsp: *mut KeyArray = datums.as_mut_ptr();
    let mut blkno: BlockNumber;
    let blknoFinish: BlockNumber;
    let mut cleanupFinish: bool = false;
    let mut fsm_vac: bool = false;
    let workMemory: c_int;

    /*
     * We would like to prevent concurrent cleanup process. For that we will
     * lock metapage in exclusive mode using LockPage() call. Nobody other
     * will use that lock for metapage, so we keep possibility of concurrent
     * insertion into pending list
     */

    if forceCleanup {
        /*
         * We are called from [auto]vacuum/analyze or gin_clean_pending_list()
         * and we must wait for concurrent cleanup to finish.  In particular,
         * VACUUM must have the opportunity to remove any dead TIDs that are
         * now in the pending list.
         */
        LockPage(
            index,
            GIN_METAPAGE_BLKNO as BlockNumber,
            ExclusiveLock as LOCKMODE,
        );
        workMemory = if AmAutoVacuumWorkerProcess() && autovacuum_work_mem != -1 {
            autovacuum_work_mem
        } else {
            maintenance_work_mem
        };
    } else {
        /*
         * We are called from regular insert and if we see concurrent cleanup
         * just exit in hope that concurrent process will clean up pending
         * list.
         */
        if !ConditionalLockPage(
            index,
            GIN_METAPAGE_BLKNO as BlockNumber,
            ExclusiveLock as LOCKMODE,
        ) {
            return;
        }
        workMemory = work_mem;
    }

    metabuffer = ReadBuffer(index, GIN_METAPAGE_BLKNO as BlockNumber);
    LockBuffer(metabuffer, GIN_SHARE as BufferLockMode);
    metapage = BufferGetPage(metabuffer);
    metadata = GinPageGetMeta(metapage);

    if (*metadata).head == InvalidBlockNumber {
        /* Nothing to do */
        UnlockReleaseBuffer(metabuffer);
        UnlockPage(
            index,
            GIN_METAPAGE_BLKNO as BlockNumber,
            ExclusiveLock as LOCKMODE,
        );
        return;
    }

    /*
     * Remember a tail page to prevent infinite cleanup if other backends add
     * new tuples faster than we can cleanup.
     */
    blknoFinish = (*metadata).tail;

    /*
     * Read and lock head of pending list
     */
    blkno = (*metadata).head;
    buffer = ReadBuffer(index, blkno);
    LockBuffer(buffer, GIN_SHARE as BufferLockMode);
    page = BufferGetPage(buffer);

    LockBuffer(metabuffer, GIN_UNLOCK as BufferLockMode);

    /*
     * Initialize.  All temporary space will be in opCtx
     */
    opCtx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"GIN insert cleanup temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    oldCtx = MemoryContextSwitchTo(opCtx);

    initKeyArray(datumsp, 128);
    ginInitBA(accump);
    (*accump).ginstate = ginstate;

    /*
     * At the top of this loop, we have pin and lock on the current page of
     * the pending list.  However, we'll release that before exiting the loop.
     * Note we also have pin but not lock on the metapage.
     */
    loop {
        Assert!(!GinPageIsDeleted(page));

        /*
         * Are we walk through the page which as we remember was a tail when
         * we start our cleanup?  But if caller asks us to fully empty the
         * pending list (not just move all items that were in the list when
         * blknoFinish was established) then ignore old tail and work until
         * the list is fully empty.
         */
        if blkno == blknoFinish && !must_empty_list {
            cleanupFinish = true;
        }

        /*
         * read page's datums into accum
         */
        processPendingPage(accump, datumsp, page, FirstOffsetNumber);

        /*
         * Is it time to flush memory to disk?	Flush if we are at the end of
         * the pending list, or if we have a full row and memory is getting
         * full.
         */
        if (*GinPageGetOpaque(page)).rightlink == InvalidBlockNumber
            || (GinPageHasFullRow(page)
                && (*accump).allocatedMemory >= (workMemory as Size).wrapping_mul(1024 as Size))
        {
            let mut list: *mut ItemPointerData;
            let mut nlist: uint32 = 0; /* uninitialized in the C; set by the callee */
            let mut key: Datum = 0; /* uninitialized in the C; set by the callee */
            let mut category: GinNullCategory = 0; /* uninitialized in the C; set by the callee */
            let maxoff: OffsetNumber;
            let mut attnum: OffsetNumber = 0; /* uninitialized in the C; set by the callee */

            /*
             * Unlock current page to increase performance. Changes of page
             * will be checked later by comparing maxoff after completion of
             * memory flush.
             */
            maxoff = PageGetMaxOffsetNumber(page);
            LockBuffer(buffer, GIN_UNLOCK as BufferLockMode);

            /*
             * Moving collected data into regular structure can take
             * significant amount of time - so, run it without locking pending
             * list.
             */
            ginBeginBAScan(accump);
            loop {
                list = ginGetBAEntry(
                    accump,
                    &raw mut attnum,
                    &raw mut key,
                    &raw mut category,
                    &raw mut nlist,
                );
                if list.is_null() {
                    break;
                }
                ginEntryInsert(
                    ginstate,
                    attnum,
                    key,
                    category,
                    list,
                    nlist,
                    core::ptr::null_mut(),
                );
                vacuum_delay_point(false);
            }

            /*
             * Lock the whole list to remove pages
             */
            LockBuffer(metabuffer, GIN_EXCLUSIVE as BufferLockMode);
            LockBuffer(buffer, GIN_SHARE as BufferLockMode);

            Assert!(!GinPageIsDeleted(page));

            /*
             * While we left the page unlocked, more stuff might have gotten
             * added to it.  If so, process those entries immediately.  There
             * shouldn't be very many, so we don't worry about the fact that
             * we're doing this with exclusive lock. Insertion algorithm
             * guarantees that inserted row(s) will not continue on next page.
             * NOTE: intentionally no vacuum_delay_point in this loop.
             */
            if PageGetMaxOffsetNumber(page) != maxoff {
                ginInitBA(accump);
                /* maxoff + 1: an int, converted to the OffsetNumber parameter */
                processPendingPage(accump, datumsp, page, (maxoff as c_int + 1) as OffsetNumber);

                ginBeginBAScan(accump);
                loop {
                    list = ginGetBAEntry(
                        accump,
                        &raw mut attnum,
                        &raw mut key,
                        &raw mut category,
                        &raw mut nlist,
                    );
                    if list.is_null() {
                        break;
                    }
                    ginEntryInsert(
                        ginstate,
                        attnum,
                        key,
                        category,
                        list,
                        nlist,
                        core::ptr::null_mut(),
                    );
                }
            }

            /*
             * Remember next page - it will become the new list head
             */
            blkno = (*GinPageGetOpaque(page)).rightlink;
            UnlockReleaseBuffer(buffer); /* shiftList will do exclusive
             * locking */

            /*
             * remove read pages from pending list, at this point all content
             * of read pages is in regular structure
             */
            shiftList(index, metabuffer, blkno, fill_fsm, stats);

            /* At this point, some pending pages have been freed up */
            fsm_vac = true;

            Assert!(blkno == (*metadata).head);
            LockBuffer(metabuffer, GIN_UNLOCK as BufferLockMode);

            /*
             * if we removed the whole pending list or we cleanup tail (which
             * we remembered on start our cleanup process) then just exit
             */
            if blkno == InvalidBlockNumber || cleanupFinish {
                break;
            }

            /*
             * release memory used so far and reinit state
             */
            MemoryContextReset(opCtx);
            initKeyArray(datumsp, (*datumsp).maxvalues);
            ginInitBA(accump);
        } else {
            blkno = (*GinPageGetOpaque(page)).rightlink;
            UnlockReleaseBuffer(buffer);
        }

        /* call vacuum_delay_point while not holding any buffer lock */
        vacuum_delay_point(false);

        /*
         * Read next page in pending list
         */
        buffer = ReadBuffer(index, blkno);
        LockBuffer(buffer, GIN_SHARE as BufferLockMode);
        page = BufferGetPage(buffer);
    }

    UnlockPage(
        index,
        GIN_METAPAGE_BLKNO as BlockNumber,
        ExclusiveLock as LOCKMODE,
    );
    ReleaseBuffer(metabuffer);

    /*
     * As pending list pages can have a high churn rate, it is desirable to
     * recycle them immediately to the FreeSpaceMap when ordinary backends
     * clean the list.
     */
    if fsm_vac && fill_fsm {
        IndexFreeSpaceMapVacuum(index);
    }

    /* Clean up temporary space */
    MemoryContextSwitchTo(oldCtx);
    MemoryContextDelete(opCtx);
}

/*
 * SQL-callable function to clean the insert pending list
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_clean_pending_list(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gin_clean_pending_list);
    let indexoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let indexRel: Relation = index_open(indexoid, RowExclusiveLock as LOCKMODE);
    /* uninitialized in the C; memset below */
    let mut stats: MaybeUninit<IndexBulkDeleteResult> = MaybeUninit::uninit();
    let statsp: *mut IndexBulkDeleteResult = stats.as_mut_ptr();

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("GIN pending list cannot be cleaned up during recovery.")
        );
    }

    /* Must be a GIN index */
    if (*(*indexRel).rd_rel).relkind != RELKIND_INDEX as c_char
        || (*(*indexRel).rd_rel).relam != GIN_AM_OID as Oid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is not a GIN index",
                RelationGetRelationName(indexRel)
            )
        );
    }

    /*
     * Reject attempts to read non-local temporary relations; we would be
     * likely to get wrong data since we have no visibility into the owning
     * session's local buffers.
     */
    if RELATION_IS_OTHER_TEMP(indexRel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot access temporary indexes of other sessions")
        );
    }

    /* User must own the index (comparable to privileges needed for VACUUM) */
    if !object_ownercheck(RelationRelationId as Oid, indexoid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_INDEX,
            RelationGetRelationName(indexRel),
        );
    }

    memset(statsp as *mut c_void, 0, size_of::<IndexBulkDeleteResult>());

    /*
     * Can't assume anything about the content of an !indisready index.  Make
     * those a no-op, not an error, so users can just run this function on all
     * indexes of the access method.  Since an indisready&&!indisvalid index
     * is merely awaiting missed aminsert calls, we're capable of processing
     * it.  Decline to do so, out of an abundance of caution.
     */
    if (*(*indexRel).rd_index).indisvalid {
        /* uninitialized in the C; initGinState fills it */
        let mut ginstate: MaybeUninit<GinState> = MaybeUninit::uninit();

        initGinState(ginstate.as_mut_ptr(), indexRel);
        ginInsertCleanup(ginstate.as_mut_ptr(), true, true, true, statsp);
    } else {
        ereport!(
            DEBUG1,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "index \"%s\" is not valid",
                RelationGetRelationName(indexRel)
            )
        );
    }

    index_close(indexRel, RowExclusiveLock as LOCKMODE);

    Int64GetDatum((*statsp).pages_deleted as int64)
}
