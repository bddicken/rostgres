/*-------------------------------------------------------------------------
 *
 * ginxlog.rs
 *	  WAL replay logic for inverted index.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			 src/backend/access/gin/ginxlog.rs
 *
 * Ported from ginxlog.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(gin_redo(_));
pg_check_decl!(gin_xlog_startup());
pg_check_decl!(gin_xlog_cleanup());
pg_check_decl!(gin_mask(_, _));

static mut opCtx: MemoryContext = null_mut(); /* working memory for operations */

unsafe fn ginRedoClearIncompleteSplit(record: *mut XLogReaderState, block_id: uint8) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut buffer: Buffer = InvalidBuffer;
    let page: Page;

    if XLogReadBufferForRedo(record, block_id, &raw mut buffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);
        {
            let o: GinPageOpaque = GinPageGetOpaque(page);

            (*o).flags = ((*o).flags as c_int & !GIN_INCOMPLETE_SPLIT) as uint16;
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

unsafe fn ginRedoCreatePTree(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let data: *mut ginxlogCreatePostingTree =
        XLogRecGetData(record) as *mut ginxlogCreatePostingTree;
    let ptr: *mut c_char;
    let buffer: Buffer;
    let page: Page;

    buffer = XLogInitBufferForRedo(record, 0);
    page = BufferGetPage(buffer);

    GinInitBuffer(buffer, (GIN_DATA | GIN_LEAF | GIN_COMPRESSED) as uint32);

    ptr = XLogRecGetData(record).add(size_of::<ginxlogCreatePostingTree>());

    /* Place page data */
    memcpy(
        GinDataLeafPageGetPostingList(page) as *mut c_void,
        ptr as *const c_void,
        (*data).size as Size,
    );

    GinDataPageSetDataSize(page, (*data).size as Size);

    PageSetLSN(page, lsn);

    MarkBufferDirty(buffer);
    UnlockReleaseBuffer(buffer);
}

unsafe fn ginRedoInsertEntry(
    buffer: Buffer,
    _isLeaf: bool,
    rightblkno: BlockNumber,
    rdata: *mut c_void,
) {
    pg_func!(ginRedoInsertEntry);
    let page: Page = BufferGetPage(buffer);
    let data: *mut ginxlogInsertEntry = rdata as *mut ginxlogInsertEntry;
    let offset: OffsetNumber = (*data).offset;
    let mut itup: IndexTuple;

    if rightblkno != InvalidBlockNumber {
        /* update link to right page after split */
        Assert!(!GinPageIsLeaf(page));
        Assert!(offset >= FirstOffsetNumber && offset <= PageGetMaxOffsetNumber(page));
        itup = PageGetItem(page, PageGetItemId(page, offset)) as IndexTuple;
        GinSetDownlink(itup, rightblkno);
    }

    if (*data).isDelete {
        Assert!(GinPageIsLeaf(page));
        Assert!(offset >= FirstOffsetNumber && offset <= PageGetMaxOffsetNumber(page));
        PageIndexTupleDelete(page, offset);
    }

    itup = &raw mut (*data).tuple;

    if PageAddItem(page, itup, IndexTupleSize(itup), offset, false, false) == InvalidOffsetNumber {
        let mut locator: RelFileLocator = RelFileLocator {
            spcOid: 0,
            dbOid: 0,
            relNumber: 0,
        };
        let mut forknum: ForkNumber = MAIN_FORKNUM;
        let mut blknum: BlockNumber = 0;

        BufferGetTag(buffer, &raw mut locator, &raw mut forknum, &raw mut blknum);
        elog!(
            ERROR,
            "failed to add item to index page in %u/%u/%u",
            locator.spcOid,
            locator.dbOid,
            locator.relNumber
        );
    }
}

/*
 * Redo recompression of posting list.  Doing all the changes in-place is not
 * always possible, because it might require more space than we've on the page.
 * Instead, once modification is required we copy unprocessed tail of the page
 * into separately allocated chunk of memory for further reading original
 * versions of segments.  Thanks to that we don't bother about moving page data
 * in-place.
 */
#[allow(unused_assignments)] /* the C's `oldseg = segptr` after the tail copy is a dead store, kept */
unsafe fn ginRedoRecompress(page: Page, data: *mut ginxlogRecompressDataLeaf) {
    pg_func!(ginRedoRecompress);
    let mut actionno: c_int;
    let mut segno: c_int;
    let mut oldseg: *mut GinPostingList;
    let mut segmentend: *mut c_char;
    let mut walbuf: *mut c_char;
    let mut totalsize: c_int;
    let mut tailCopy: *mut c_void = null_mut();
    let mut writePtr: *mut c_char;
    let mut segptr: *mut c_char;

    /*
     * If the page is in pre-9.4 format, convert to new format first.
     */
    if !GinPageIsCompressed(page) {
        let uncompressed: ItemPointer = GinDataPageGetData(page) as ItemPointer;
        let nuncompressed: c_int = (*GinPageGetOpaque(page)).maxoff as c_int;
        let mut npacked: c_int = 0;

        /*
         * Empty leaf pages are deleted as part of vacuum, but leftmost and
         * rightmost pages are never deleted.  So, pg_upgrade'd from pre-9.4
         * instances might contain empty leaf pages, and we need to handle
         * them correctly.
         */
        if nuncompressed > 0 {
            let plist: *mut GinPostingList;

            plist = ginCompressPostingList(
                uncompressed,
                nuncompressed,
                BLCKSZ as c_int,
                &raw mut npacked,
            );
            totalsize = SizeOfGinPostingList(plist) as c_int;

            Assert!(npacked == nuncompressed);

            memcpy(
                GinDataLeafPageGetPostingList(page) as *mut c_void,
                plist as *const c_void,
                totalsize as Size,
            );
        } else {
            totalsize = 0;
        }

        GinDataPageSetDataSize(page, totalsize as Size);
        GinPageSetCompressed(page);
        (*GinPageGetOpaque(page)).maxoff = InvalidOffsetNumber;
    }

    oldseg = GinDataLeafPageGetPostingList(page);
    writePtr = oldseg as *mut c_char;
    segmentend = (oldseg as *mut c_char).wrapping_add(GinDataLeafPageGetPostingListSize(page));
    segno = 0;

    walbuf = (data as *mut c_char).add(size_of::<ginxlogRecompressDataLeaf>());
    actionno = 0;
    while actionno < (*data).nactions as c_int {
        let a_segno: uint8 = *(walbuf as *mut uint8);
        walbuf = walbuf.wrapping_add(1);
        let mut a_action: uint8 = *(walbuf as *mut uint8);
        walbuf = walbuf.wrapping_add(1);
        let mut newseg: *mut GinPostingList = null_mut();
        let mut newsegsize: c_int = 0;
        let mut items: *mut ItemPointerData = null_mut();
        let mut nitems: uint16 = 0;
        let olditems: *mut ItemPointerData;
        let mut nolditems: c_int = 0;
        let newitems: *mut ItemPointerData;
        let mut nnewitems: c_int = 0;
        let mut segsize: c_int;

        /* Extract all the information we need from the WAL record */
        if a_action as c_int == GIN_SEGMENT_INSERT || a_action as c_int == GIN_SEGMENT_REPLACE {
            newseg = walbuf as *mut GinPostingList;
            newsegsize = SizeOfGinPostingList(newseg) as c_int;
            walbuf = walbuf.wrapping_add(SHORTALIGN(newsegsize as usize));
        }

        if a_action as c_int == GIN_SEGMENT_ADDITEMS {
            memcpy(
                (&raw mut nitems) as *mut c_void,
                walbuf as *const c_void,
                size_of::<uint16>(),
            );
            walbuf = walbuf.wrapping_add(size_of::<uint16>());
            items = walbuf as *mut ItemPointerData;
            walbuf = walbuf.wrapping_add(
                (nitems as c_int as usize).wrapping_mul(size_of::<ItemPointerData>()),
            );
        }

        /* Skip to the segment that this action concerns */
        Assert!(segno <= a_segno as c_int);
        while segno < a_segno as c_int {
            /*
             * Once modification is started and page tail is copied, we've to
             * copy unmodified segments.
             */
            segsize = SizeOfGinPostingList(oldseg) as c_int;
            if !tailCopy.is_null() {
                Assert!(
                    writePtr.wrapping_add(segsize as usize)
                        < PageGetSpecialPointer(page) as *mut c_char
                );
                memcpy(
                    writePtr as *mut c_void,
                    oldseg as *const c_void,
                    segsize as Size,
                );
            }
            writePtr = writePtr.wrapping_offset(segsize as isize);
            oldseg = GinNextPostingListSegment(oldseg);
            segno += 1;
        }

        /*
         * ADDITEMS action is handled like REPLACE, but the new segment to
         * replace the old one is reconstructed using the old segment from
         * disk and the new items from the WAL record.
         */
        if a_action as c_int == GIN_SEGMENT_ADDITEMS {
            let mut npacked: c_int = 0;

            olditems = ginPostingListDecode(oldseg, &raw mut nolditems);

            newitems = ginMergeItemPointers(
                items,
                nitems as uint32,
                olditems,
                nolditems as uint32,
                &raw mut nnewitems,
            );
            Assert!(nnewitems == nolditems.wrapping_add(nitems as c_int));

            newseg = ginCompressPostingList(newitems, nnewitems, BLCKSZ as c_int, &raw mut npacked);
            Assert!(npacked == nnewitems);

            newsegsize = SizeOfGinPostingList(newseg) as c_int;
            a_action = GIN_SEGMENT_REPLACE as uint8;
        }

        segptr = oldseg as *mut c_char;
        if segptr != segmentend {
            segsize = SizeOfGinPostingList(oldseg) as c_int;
        } else {
            /*
             * Positioned after the last existing segment. Only INSERTs
             * expected here.
             */
            Assert!(a_action as c_int == GIN_SEGMENT_INSERT);
            segsize = 0;
        }

        /*
         * We're about to start modification of the page.  So, copy tail of
         * the page if it's not done already.
         */
        if tailCopy.is_null() && segptr != segmentend {
            let tailSize: c_int = segmentend.offset_from(segptr) as c_int;

            tailCopy = palloc(tailSize as Size);
            memcpy(tailCopy, segptr as *const c_void, tailSize as Size);
            segptr = tailCopy as *mut c_char;
            oldseg = segptr as *mut GinPostingList;
            segmentend = segptr.wrapping_offset(tailSize as isize);
        }

        match a_action as c_int {
            GIN_SEGMENT_DELETE => {
                segptr = segptr.wrapping_offset(segsize as isize);
                segno += 1;
            }

            GIN_SEGMENT_INSERT => {
                /* copy the new segment in place */
                Assert!(
                    writePtr.wrapping_offset(newsegsize as isize)
                        <= PageGetSpecialPointer(page) as *mut c_char
                );
                memcpy(
                    writePtr as *mut c_void,
                    newseg as *const c_void,
                    newsegsize as Size,
                );
                writePtr = writePtr.wrapping_offset(newsegsize as isize);
            }

            GIN_SEGMENT_REPLACE => {
                /* copy the new version of segment in place */
                Assert!(
                    writePtr.wrapping_offset(newsegsize as isize)
                        <= PageGetSpecialPointer(page) as *mut c_char
                );
                memcpy(
                    writePtr as *mut c_void,
                    newseg as *const c_void,
                    newsegsize as Size,
                );
                writePtr = writePtr.wrapping_offset(newsegsize as isize);
                segptr = segptr.wrapping_offset(segsize as isize);
                segno += 1;
            }

            _ => {
                elog!(ERROR, "unexpected GIN leaf action: %u", a_action as c_uint);
            }
        }
        oldseg = segptr as *mut GinPostingList;
        actionno += 1;
    }

    /* Copy the rest of unmodified segments if any. */
    segptr = oldseg as *mut c_char;
    if segptr != segmentend && !tailCopy.is_null() {
        let restSize: c_int = segmentend.offset_from(segptr) as c_int;

        Assert!(
            writePtr.wrapping_offset(restSize as isize)
                <= PageGetSpecialPointer(page) as *mut c_char
        );
        memcpy(
            writePtr as *mut c_void,
            segptr as *const c_void,
            restSize as Size,
        );
        writePtr = writePtr.wrapping_offset(restSize as isize);
    }

    totalsize = writePtr.offset_from(GinDataLeafPageGetPostingList(page) as *mut c_char) as c_int;
    GinDataPageSetDataSize(page, totalsize as Size);
}

unsafe fn ginRedoInsertData(
    buffer: Buffer,
    isLeaf: bool,
    rightblkno: BlockNumber,
    rdata: *mut c_void,
) {
    let page: Page = BufferGetPage(buffer);

    if isLeaf {
        let data: *mut ginxlogRecompressDataLeaf = rdata as *mut ginxlogRecompressDataLeaf;

        Assert!(GinPageIsLeaf(page));

        ginRedoRecompress(page, data);
    } else {
        let data: *mut ginxlogInsertDataInternal = rdata as *mut ginxlogInsertDataInternal;
        let oldpitem: *mut PostingItem;

        Assert!(!GinPageIsLeaf(page));

        /* update link to right page after split */
        oldpitem = GinDataPageGetPostingItem(page, (*data).offset as c_int);
        PostingItemSetBlockNumber(oldpitem, rightblkno);

        GinDataPageAddPostingItem(page, &raw mut (*data).newitem, (*data).offset);
    }
}

unsafe fn ginRedoInsert(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let data: *mut ginxlogInsert = XLogRecGetData(record) as *mut ginxlogInsert;
    let mut buffer: Buffer = InvalidBuffer;
    /*
     * #ifdef NOT_USED
     * BlockNumber leftChildBlkno = InvalidBlockNumber;
     * #endif
     */
    let mut rightChildBlkno: BlockNumber = InvalidBlockNumber;
    let isLeaf: bool = ((*data).flags as c_int & GIN_INSERT_ISLEAF) != 0;

    /*
     * First clear incomplete-split flag on child page if this finishes a
     * split.
     */
    if !isLeaf {
        let mut payload: *mut c_char = XLogRecGetData(record).add(size_of::<ginxlogInsert>());

        /*
         * #ifdef NOT_USED
         * leftChildBlkno = BlockIdGetBlockNumber((BlockId) payload);
         * #endif
         */
        payload = payload.add(size_of::<BlockIdData>());
        rightChildBlkno = BlockIdGetBlockNumber(payload as BlockId);

        ginRedoClearIncompleteSplit(record, 1);
    }

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let page: Page = BufferGetPage(buffer);
        let mut len: Size = 0;
        let payload: *mut c_char = XLogRecGetBlockData(record, 0, &raw mut len);

        /* How to insert the payload is tree-type specific */
        if ((*data).flags as c_int & GIN_INSERT_ISDATA) != 0 {
            Assert!(GinPageIsData(page));
            ginRedoInsertData(buffer, isLeaf, rightChildBlkno, payload as *mut c_void);
        } else {
            Assert!(!GinPageIsData(page));
            ginRedoInsertEntry(buffer, isLeaf, rightChildBlkno, payload as *mut c_void);
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

unsafe fn ginRedoSplit(record: *mut XLogReaderState) {
    pg_func!(ginRedoSplit);
    let data: *mut ginxlogSplit = XLogRecGetData(record) as *mut ginxlogSplit;
    let mut lbuffer: Buffer = InvalidBuffer;
    let mut rbuffer: Buffer = InvalidBuffer;
    let mut rootbuf: Buffer = InvalidBuffer;
    let isLeaf: bool = ((*data).flags as c_int & GIN_INSERT_ISLEAF) != 0;
    let isRoot: bool = ((*data).flags as c_int & GIN_SPLIT_ROOT) != 0;

    /*
     * First clear incomplete-split flag on child page if this finishes a
     * split
     */
    if !isLeaf {
        ginRedoClearIncompleteSplit(record, 3);
    }

    if XLogReadBufferForRedo(record, 0, &raw mut lbuffer) != BLK_RESTORED {
        elog!(
            ERROR,
            "GIN split record did not contain a full-page image of left page"
        );
    }

    if XLogReadBufferForRedo(record, 1, &raw mut rbuffer) != BLK_RESTORED {
        elog!(
            ERROR,
            "GIN split record did not contain a full-page image of right page"
        );
    }

    if isRoot {
        if XLogReadBufferForRedo(record, 2, &raw mut rootbuf) != BLK_RESTORED {
            elog!(
                ERROR,
                "GIN split record did not contain a full-page image of root page"
            );
        }
        UnlockReleaseBuffer(rootbuf);
    }

    UnlockReleaseBuffer(rbuffer);
    UnlockReleaseBuffer(lbuffer);
}

/*
 * VACUUM_PAGE record contains simply a full image of the page, similar to
 * an XLOG_FPI record.
 */
unsafe fn ginRedoVacuumPage(record: *mut XLogReaderState) {
    pg_func!(ginRedoVacuumPage);
    let mut buffer: Buffer = InvalidBuffer;

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) != BLK_RESTORED {
        elog!(
            ERROR,
            "replay of gin entry tree page vacuum did not restore the page"
        );
    }
    UnlockReleaseBuffer(buffer);
}

unsafe fn ginRedoVacuumDataLeafPage(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut buffer: Buffer = InvalidBuffer;

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let page: Page = BufferGetPage(buffer);
        let mut len: Size = 0;
        let xlrec: *mut ginxlogVacuumDataLeafPage;

        xlrec = XLogRecGetBlockData(record, 0, &raw mut len) as *mut ginxlogVacuumDataLeafPage;

        Assert!(GinPageIsLeaf(page));
        Assert!(GinPageIsData(page));

        ginRedoRecompress(page, &raw mut (*xlrec).data);
        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

unsafe fn ginRedoDeletePage(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let data: *mut ginxlogDeletePage = XLogRecGetData(record) as *mut ginxlogDeletePage;
    let mut dbuffer: Buffer = InvalidBuffer;
    let mut pbuffer: Buffer = InvalidBuffer;
    let mut lbuffer: Buffer = InvalidBuffer;
    let mut page: Page;

    /*
     * Lock left page first in order to prevent possible deadlock with
     * ginStepRight().
     */
    if XLogReadBufferForRedo(record, 2, &raw mut lbuffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(lbuffer);
        Assert!(GinPageIsData(page));
        (*GinPageGetOpaque(page)).rightlink = (*data).rightLink;
        PageSetLSN(page, lsn);
        MarkBufferDirty(lbuffer);
    }

    if XLogReadBufferForRedo(record, 0, &raw mut dbuffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(dbuffer);
        Assert!(GinPageIsData(page));
        GinPageSetDeleted(page);
        GinPageSetDeleteXid(page, (*data).deleteXid);
        PageSetLSN(page, lsn);
        MarkBufferDirty(dbuffer);
    }

    if XLogReadBufferForRedo(record, 1, &raw mut pbuffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(pbuffer);
        Assert!(GinPageIsData(page));
        Assert!(!GinPageIsLeaf(page));
        GinPageDeletePostingItem(page, (*data).parentOffset);
        PageSetLSN(page, lsn);
        MarkBufferDirty(pbuffer);
    }

    if BufferIsValid(lbuffer) {
        UnlockReleaseBuffer(lbuffer);
    }
    if BufferIsValid(pbuffer) {
        UnlockReleaseBuffer(pbuffer);
    }
    if BufferIsValid(dbuffer) {
        UnlockReleaseBuffer(dbuffer);
    }
}

unsafe fn ginRedoUpdateMetapage(record: *mut XLogReaderState) {
    pg_func!(ginRedoUpdateMetapage);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let data: *mut ginxlogUpdateMeta = XLogRecGetData(record) as *mut ginxlogUpdateMeta;
    let metabuffer: Buffer;
    let metapage: Page;
    let mut buffer: Buffer = InvalidBuffer;

    /*
     * Restore the metapage. This is essentially the same as a full-page
     * image, so restore the metapage unconditionally without looking at the
     * LSN, to avoid torn page hazards.
     */
    metabuffer = XLogInitBufferForRedo(record, 0);
    Assert!(BufferGetBlockNumber(metabuffer) == GIN_METAPAGE_BLKNO as BlockNumber);
    metapage = BufferGetPage(metabuffer);

    GinInitMetabuffer(metabuffer);
    memcpy(
        GinPageGetMeta(metapage) as *mut c_void,
        (&raw const (*data).metadata) as *const c_void,
        size_of::<GinMetaPageData>(),
    );
    PageSetLSN(metapage, lsn);
    MarkBufferDirty(metabuffer);

    if (*data).ntuples > 0 {
        /*
         * insert into tail page
         */
        if XLogReadBufferForRedo(record, 1, &raw mut buffer) == BLK_NEEDS_REDO {
            let page: Page = BufferGetPage(buffer);
            let mut off: OffsetNumber;
            let mut i: c_int;
            let mut tupsize: Size;
            let payload: *mut c_char;
            let mut tuples: IndexTuple;
            let mut totaltupsize: Size = 0;

            payload = XLogRecGetBlockData(record, 1, &raw mut totaltupsize);
            tuples = payload as IndexTuple;

            if PageIsEmpty(page) {
                off = FirstOffsetNumber;
            } else {
                off = OffsetNumberNext(PageGetMaxOffsetNumber(page));
            }

            i = 0;
            while i < (*data).ntuples {
                tupsize = IndexTupleSize(tuples);

                if PageAddItem(page, tuples, tupsize, off, false, false) == InvalidOffsetNumber {
                    elog!(ERROR, "failed to add item to index page");
                }

                tuples = (tuples as *mut c_char).wrapping_add(tupsize) as IndexTuple;

                off = off.wrapping_add(1);
                i += 1;
            }
            Assert!(payload.wrapping_add(totaltupsize) == tuples as *mut c_char);

            /*
             * Increase counter of heap tuples
             */
            {
                let o: GinPageOpaque = GinPageGetOpaque(page);

                (*o).maxoff = (*o).maxoff.wrapping_add(1);
            }

            PageSetLSN(page, lsn);
            MarkBufferDirty(buffer);
        }
        if BufferIsValid(buffer) {
            UnlockReleaseBuffer(buffer);
        }
    } else if (*data).prevTail != InvalidBlockNumber {
        /*
         * New tail
         */
        if XLogReadBufferForRedo(record, 1, &raw mut buffer) == BLK_NEEDS_REDO {
            let page: Page = BufferGetPage(buffer);

            (*GinPageGetOpaque(page)).rightlink = (*data).newRightlink;

            PageSetLSN(page, lsn);
            MarkBufferDirty(buffer);
        }
        if BufferIsValid(buffer) {
            UnlockReleaseBuffer(buffer);
        }
    }

    UnlockReleaseBuffer(metabuffer);
}

unsafe fn ginRedoInsertListPage(record: *mut XLogReaderState) {
    pg_func!(ginRedoInsertListPage);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let data: *mut ginxlogInsertListPage = XLogRecGetData(record) as *mut ginxlogInsertListPage;
    let buffer: Buffer;
    let page: Page;
    let mut l: OffsetNumber;
    let mut off: OffsetNumber = FirstOffsetNumber;
    let mut i: c_int;
    let mut tupsize: c_int;
    let payload: *mut c_char;
    let mut tuples: IndexTuple;
    let mut totaltupsize: Size = 0;

    /* We always re-initialize the page. */
    buffer = XLogInitBufferForRedo(record, 0);
    page = BufferGetPage(buffer);

    GinInitBuffer(buffer, GIN_LIST as uint32);
    (*GinPageGetOpaque(page)).rightlink = (*data).rightlink;
    if (*data).rightlink == InvalidBlockNumber {
        /* tail of sublist */
        GinPageSetFullRow(page);
        (*GinPageGetOpaque(page)).maxoff = 1;
    } else {
        (*GinPageGetOpaque(page)).maxoff = 0;
    }

    payload = XLogRecGetBlockData(record, 0, &raw mut totaltupsize);

    tuples = payload as IndexTuple;
    i = 0;
    while i < (*data).ntuples {
        tupsize = IndexTupleSize(tuples) as c_int;

        l = PageAddItem(page, tuples, tupsize as Size, off, false, false);

        if l == InvalidOffsetNumber {
            elog!(ERROR, "failed to add item to index page");
        }

        tuples = (tuples as *mut c_char).wrapping_offset(tupsize as isize) as IndexTuple;
        off = off.wrapping_add(1);
        i += 1;
    }
    Assert!(tuples as *mut c_char == payload.wrapping_add(totaltupsize));

    PageSetLSN(page, lsn);
    MarkBufferDirty(buffer);

    UnlockReleaseBuffer(buffer);
}

unsafe fn ginRedoDeleteListPages(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let data: *mut ginxlogDeleteListPages = XLogRecGetData(record) as *mut ginxlogDeleteListPages;
    let metabuffer: Buffer;
    let metapage: Page;
    let mut i: c_int;

    metabuffer = XLogInitBufferForRedo(record, 0);
    Assert!(BufferGetBlockNumber(metabuffer) == GIN_METAPAGE_BLKNO as BlockNumber);
    metapage = BufferGetPage(metabuffer);

    GinInitMetabuffer(metabuffer);

    memcpy(
        GinPageGetMeta(metapage) as *mut c_void,
        (&raw const (*data).metadata) as *const c_void,
        size_of::<GinMetaPageData>(),
    );
    PageSetLSN(metapage, lsn);
    MarkBufferDirty(metabuffer);

    /*
     * In normal operation, shiftList() takes exclusive lock on all the
     * pages-to-be-deleted simultaneously.  During replay, however, it should
     * be all right to lock them one at a time.  This is dependent on the fact
     * that we are deleting pages from the head of the list, and that readers
     * share-lock the next page before releasing the one they are on. So we
     * cannot get past a reader that is on, or due to visit, any page we are
     * going to delete.  New incoming readers will block behind our metapage
     * lock and then see a fully updated page list.
     *
     * No full-page images are taken of the deleted pages. Instead, they are
     * re-initialized as empty, deleted pages. Their right-links don't need to
     * be preserved, because no new readers can see the pages, as explained
     * above.
     */
    i = 0;
    while i < (*data).ndeleted {
        let buffer: Buffer;
        let page: Page;

        /* i + 1 cannot overflow: i < ndeleted, an int32 */
        buffer = XLogInitBufferForRedo(record, (i + 1) as uint8);
        page = BufferGetPage(buffer);
        GinInitBuffer(buffer, GIN_DELETED as uint32);

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);

        UnlockReleaseBuffer(buffer);
        i += 1;
    }
    UnlockReleaseBuffer(metabuffer);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_redo(record: *mut XLogReaderState) {
    pg_func!(gin_redo);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    let oldCtx: MemoryContext;

    /*
     * GIN indexes do not require any conflict processing. NB: If we ever
     * implement a similar optimization as we have in b-tree, and remove
     * killed tuples outside VACUUM, we'll need to handle that here.
     */

    oldCtx = MemoryContextSwitchTo(opCtx);
    match info as c_int {
        XLOG_GIN_CREATE_PTREE => ginRedoCreatePTree(record),
        XLOG_GIN_INSERT => ginRedoInsert(record),
        XLOG_GIN_SPLIT => ginRedoSplit(record),
        XLOG_GIN_VACUUM_PAGE => ginRedoVacuumPage(record),
        XLOG_GIN_VACUUM_DATA_LEAF_PAGE => ginRedoVacuumDataLeafPage(record),
        XLOG_GIN_DELETE_PAGE => ginRedoDeletePage(record),
        XLOG_GIN_UPDATE_META_PAGE => ginRedoUpdateMetapage(record),
        XLOG_GIN_INSERT_LISTPAGE => ginRedoInsertListPage(record),
        XLOG_GIN_DELETE_LISTPAGE => ginRedoDeleteListPages(record),
        _ => elog!(PANIC, "gin_redo: unknown op code %u", info as c_uint),
    }
    MemoryContextSwitchTo(oldCtx);
    MemoryContextReset(opCtx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_xlog_startup() {
    opCtx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"GIN recovery temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_xlog_cleanup() {
    MemoryContextDelete(opCtx);
    opCtx = null_mut();
}

/*
 * Mask a GIN page before running consistency checks on it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gin_mask(pagedata: *mut c_char, _blkno: BlockNumber) {
    let page: Page = pagedata as Page;
    let pagehdr: PageHeader = page as PageHeader;
    let opaque: GinPageOpaque;

    mask_page_lsn_and_checksum(page);
    opaque = GinPageGetOpaque(page);

    mask_page_hint_bits(page);

    /*
     * For a GIN_DELETED page, the page is initialized to empty.  Hence, mask
     * the whole page content.  For other pages, mask the hole if pd_lower
     * appears to have been set correctly.
     */
    if ((*opaque).flags as c_int & GIN_DELETED) != 0 {
        mask_page_content(page);
    } else if (*pagehdr).pd_lower as usize > SizeOfPageHeaderData {
        mask_unused_space(page);
    }
}
