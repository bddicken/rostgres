/*-------------------------------------------------------------------------
 *
 * gistxlog.rs
 *	  WAL replay logic for GiST.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			 src/backend/access/gist/gistxlog.rs
 *
 * Ported from gistxlog.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(gist_redo(_));
pg_check_decl!(gist_xlog_startup());
pg_check_decl!(gist_xlog_cleanup());
pg_check_decl!(gist_mask(_, _));
pg_check_decl!(gistXLogSplit(_, _, _, _, _, _));
pg_check_decl!(gistXLogPageDelete(_, _, _, _));
pg_check_decl!(gistXLogPageReuse(_, _, _, _));
pg_check_decl!(gistXLogUpdate(_, _, _, _, _, _));
pg_check_decl!(gistXLogDelete(_, _, _, _, _));

/*
 * Sizes of the WAL records' fixed parts, from the oracle's compiler (64-bit):
 * what is registered must be these numbers of bytes.
 */
const _: () = assert!(size_of::<gistxlogPageUpdate>() == 4);
const _: () = assert!(SizeOfGistxlogDelete == 8);
const _: () = assert!(size_of::<gistxlogPageSplit>() == 24);
const _: () = assert!(SizeOfGistxlogPageDelete == 10);
const _: () = assert!(SizeOfGistxlogPageReuse == 25);

static mut opCtx: MemoryContext = null_mut(); /* working memory for operations */

/*
 * Replay the clearing of F_FOLLOW_RIGHT flag on a child page.
 *
 * Even if the WAL record includes a full-page image, we have to update the
 * follow-right flag, because that change is not included in the full-page
 * image.  To be sure that the intermediate state with the wrong flag value is
 * not visible to concurrent Hot Standby queries, this function handles
 * restoring the full-page image as well as updating the flag.  (Note that
 * we never need to do anything else to the child page in the current WAL
 * action.)
 */
unsafe fn gistRedoClearFollowRight(record: *mut XLogReaderState, block_id: uint8) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut buffer: Buffer = InvalidBuffer as Buffer; /* uninitialized in the C; set by XLogReadBufferForRedo */
    let page: Page;
    let action: XLogRedoAction;

    /*
     * Note that we still update the page even if it was restored from a full
     * page image, because the updated NSN is not included in the image.
     */
    action = XLogReadBufferForRedo(record, block_id, &raw mut buffer);
    if action == BLK_NEEDS_REDO || action == BLK_RESTORED {
        page = BufferGetPage(buffer);

        GistPageSetNSN(page, lsn);
        GistClearFollowRight(page);

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * redo any page update (except page split)
 */
unsafe fn gistRedoPageUpdateRecord(record: *mut XLogReaderState) {
    pg_func!(gistRedoPageUpdateRecord);
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut gistxlogPageUpdate = XLogRecGetData(record) as *mut gistxlogPageUpdate;
    let mut buffer: Buffer = InvalidBuffer as Buffer; /* uninitialized in the C; set by XLogReadBufferForRedo */
    let page: Page;

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        let begin: *mut c_char;
        let mut data: *mut c_char;
        let mut datalen: Size = 0;
        let mut ninserted: c_int = 0; /* PG_USED_FOR_ASSERTS_ONLY */

        begin = XLogRecGetBlockData(record, 0, &raw mut datalen);
        data = begin;

        page = BufferGetPage(buffer);

        if (*xldata).ntodelete == 1 && (*xldata).ntoinsert == 1 {
            /*
             * When replacing one tuple with one other tuple, we must use
             * PageIndexTupleOverwrite for consistency with gistplacetopage.
             */
            let offnum: OffsetNumber = (data as *mut OffsetNumber).read_unaligned();
            let itup: IndexTuple;
            let itupsize: Size;

            data = data.wrapping_add(size_of::<OffsetNumber>());
            itup = data as IndexTuple;
            itupsize = IndexTupleSize(itup);
            if !PageIndexTupleOverwrite(page, offnum, itup as *const c_void, itupsize) {
                elog!(
                    ERROR,
                    "failed to add item to GiST index page, size %zu bytes",
                    itupsize
                );
            }
            data = data.wrapping_add(itupsize);
            /* should be nothing left after consuming 1 tuple */
            Assert!(data.offset_from(begin) as Size == datalen);
            /* update insertion count for assert check below */
            ninserted = ninserted.wrapping_add(1);
        } else if (*xldata).ntodelete > 0 {
            /* Otherwise, delete old tuples if any */
            let todelete: *mut OffsetNumber = data as *mut OffsetNumber;

            data = data
                .wrapping_add(size_of::<OffsetNumber>().wrapping_mul((*xldata).ntodelete as Size));

            PageIndexMultiDelete(page, todelete, (*xldata).ntodelete as c_int);
        }

        /* Add new tuples if any */
        /* ptrdiff_t compared with size_t: converted to size_t */
        if (data.offset_from(begin) as Size) < datalen {
            let mut off: OffsetNumber = if PageIsEmpty(page) {
                FirstOffsetNumber
            } else {
                OffsetNumberNext(PageGetMaxOffsetNumber(page))
            };

            while (data.offset_from(begin) as Size) < datalen {
                let itup: IndexTuple = data as IndexTuple;
                let sz: Size = IndexTupleSize(itup);
                let l: OffsetNumber;

                data = data.wrapping_add(sz);

                l = PageAddItem(page, itup, sz, off, false, false);
                if l == InvalidOffsetNumber {
                    elog!(
                        ERROR,
                        "failed to add item to GiST index page, size %zu bytes",
                        sz
                    );
                }
                off = off.wrapping_add(1);
                ninserted = ninserted.wrapping_add(1);
            }
        }

        /* Check that XLOG record contained expected number of tuples */
        Assert!(ninserted == (*xldata).ntoinsert as c_int);

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }

    /*
     * Fix follow-right data on left child page
     *
     * This must be done while still holding the lock on the target page. Note
     * that even if the target page no longer exists, we still attempt to
     * replay the change on the child page.
     */
    if XLogRecHasBlockRef(record, 1) {
        gistRedoClearFollowRight(record, 1);
    }

    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * redo delete on gist index page to remove tuples marked as DEAD during index
 * tuple insertion
 */
unsafe fn gistRedoDeleteRecord(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut gistxlogDelete = XLogRecGetData(record) as *mut gistxlogDelete;
    let mut buffer: Buffer = InvalidBuffer as Buffer; /* uninitialized in the C; set by XLogReadBufferForRedo */
    let page: Page;
    let toDelete: *mut OffsetNumber = (&raw mut (*xldata).offsets).cast::<OffsetNumber>();

    /*
     * If we have any conflict processing to do, it must happen before we
     * update the page.
     *
     * GiST delete records can conflict with standby queries.  You might think
     * that vacuum records would conflict as well, but we've handled that
     * already.  XLOG_HEAP2_PRUNE_VACUUM_SCAN records provide the highest xid
     * cleaned by the vacuum of the heap and so we can resolve any conflicts
     * just once when that arrives.  After that we know that no conflicts
     * exist from individual gist vacuum records on that index.
     */
    if InHotStandby() {
        let mut rlocator: RelFileLocator = core::mem::zeroed(); /* uninitialized in the C */

        XLogRecGetBlockTag(record, 0, &raw mut rlocator, null_mut(), null_mut());

        ResolveRecoveryConflictWithSnapshot(
            (*xldata).snapshotConflictHorizon,
            (*xldata).isCatalogRel,
            rlocator,
        );
    }

    if XLogReadBufferForRedo(record, 0, &raw mut buffer) == BLK_NEEDS_REDO {
        page = BufferGetPage(buffer);

        PageIndexMultiDelete(page, toDelete, (*xldata).ntodelete as c_int);

        GistClearPageHasGarbage(page);

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }

    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * Returns an array of index pointers.
 */
unsafe fn decodePageSplitRecord(begin: *mut c_char, len: c_int, n: *mut c_int) -> *mut IndexTuple {
    let mut ptr: *mut c_char;
    let mut i: c_int = 0;
    let tuples: *mut IndexTuple;

    /* extract the number of tuples */
    memcpy(n as *mut c_void, begin as *const c_void, size_of::<c_int>());
    ptr = begin.wrapping_add(size_of::<c_int>());

    /* *n (an int) is converted to size_t for the multiplication */
    tuples = palloc((*n as Size).wrapping_mul(size_of::<IndexTuple>())) as *mut IndexTuple;

    /* for (i = 0; ...): i is already 0 */
    while i < *n {
        Assert!(ptr.offset_from(begin) < len as isize);
        *tuples.offset(i as isize) = ptr as IndexTuple;
        ptr = ptr.wrapping_add(IndexTupleSize(ptr as IndexTuple));
        i += 1;
    }
    Assert!(ptr.offset_from(begin) == len as isize);

    tuples
}

unsafe fn gistRedoPageSplitRecord(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut gistxlogPageSplit = XLogRecGetData(record) as *mut gistxlogPageSplit;
    let mut firstbuffer: Buffer = InvalidBuffer as Buffer;
    let mut buffer: Buffer;
    let mut page: Page;
    let mut i: c_int;
    let mut isrootsplit: bool = false;

    /*
     * We must hold lock on the first-listed page throughout the action,
     * including while updating the left child page (if any).  We can unlock
     * remaining pages in the list as soon as they've been written, because
     * there is no path for concurrent queries to reach those pages without
     * first visiting the first-listed page.
     */

    /* loop around all pages */
    /* i < npage, a uint16; the block ids i + 1 and i + 2 are converted to uint8 as in the C */
    i = 0;
    while i < (*xldata).npage as c_int {
        let flags: c_int;
        let data: *mut c_char;
        let mut datalen: Size = 0;
        let mut num: c_int = 0;
        let mut blkno: BlockNumber = 0;
        let tuples: *mut IndexTuple;

        XLogRecGetBlockTag(
            record,
            (i + 1) as uint8,
            null_mut(),
            null_mut(),
            &raw mut blkno,
        );
        if blkno == GIST_ROOT_BLKNO as BlockNumber {
            Assert!(i == 0);
            isrootsplit = true;
        }

        buffer = XLogInitBufferForRedo(record, (i + 1) as uint8);
        page = BufferGetPage(buffer);
        data = XLogRecGetBlockData(record, (i + 1) as uint8, &raw mut datalen);

        tuples = decodePageSplitRecord(data, datalen as c_int, &raw mut num);

        /* ok, clear buffer */
        if (*xldata).origleaf && blkno != GIST_ROOT_BLKNO as BlockNumber {
            flags = F_LEAF;
        } else {
            flags = 0;
        }
        GISTInitBuffer(buffer, flags as uint32);

        /* and fill it */
        gistfillbuffer(page, tuples, num, FirstOffsetNumber);

        if blkno == GIST_ROOT_BLKNO as BlockNumber {
            (*GistPageGetOpaque(page)).rightlink = InvalidBlockNumber;
            GistPageSetNSN(page, (*xldata).orignsn);
            GistClearFollowRight(page);
        } else {
            if i < (*xldata).npage as c_int - 1 {
                let mut nextblkno: BlockNumber = 0;

                XLogRecGetBlockTag(
                    record,
                    (i + 2) as uint8,
                    null_mut(),
                    null_mut(),
                    &raw mut nextblkno,
                );
                (*GistPageGetOpaque(page)).rightlink = nextblkno;
            } else {
                (*GistPageGetOpaque(page)).rightlink = (*xldata).origrlink;
            }
            GistPageSetNSN(page, (*xldata).orignsn);
            if i < (*xldata).npage as c_int - 1 && !isrootsplit && (*xldata).markfollowright {
                GistMarkFollowRight(page);
            } else {
                GistClearFollowRight(page);
            }
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);

        if i == 0 {
            firstbuffer = buffer;
        } else {
            UnlockReleaseBuffer(buffer);
        }
        i += 1;
    }

    /* Fix follow-right data on left child page, if any */
    if XLogRecHasBlockRef(record, 0) {
        gistRedoClearFollowRight(record, 0);
    }

    /* Finally, release lock on the first page */
    UnlockReleaseBuffer(firstbuffer);
}

/* redo page deletion */
unsafe fn gistRedoPageDelete(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xldata: *mut gistxlogPageDelete = XLogRecGetData(record) as *mut gistxlogPageDelete;
    let mut parentBuffer: Buffer = InvalidBuffer as Buffer; /* uninitialized in the C; set by XLogReadBufferForRedo */
    let mut leafBuffer: Buffer = InvalidBuffer as Buffer; /* uninitialized in the C; set by XLogReadBufferForRedo */

    if XLogReadBufferForRedo(record, 0, &raw mut leafBuffer) == BLK_NEEDS_REDO {
        let page: Page = BufferGetPage(leafBuffer);

        GistPageSetDeleted(page, (*xldata).deleteXid);

        PageSetLSN(page, lsn);
        MarkBufferDirty(leafBuffer);
    }

    if XLogReadBufferForRedo(record, 1, &raw mut parentBuffer) == BLK_NEEDS_REDO {
        let page: Page = BufferGetPage(parentBuffer);

        PageIndexTupleDelete(page, (*xldata).downlinkOffset);

        PageSetLSN(page, lsn);
        MarkBufferDirty(parentBuffer);
    }

    if BufferIsValid(parentBuffer) {
        UnlockReleaseBuffer(parentBuffer);
    }
    if BufferIsValid(leafBuffer) {
        UnlockReleaseBuffer(leafBuffer);
    }
}

unsafe fn gistRedoPageReuse(record: *mut XLogReaderState) {
    let xlrec: *mut gistxlogPageReuse = XLogRecGetData(record) as *mut gistxlogPageReuse;

    /*
     * PAGE_REUSE records exist to provide a conflict point when we reuse
     * pages in the index via the FSM.  That's all they do though.
     *
     * snapshotConflictHorizon was the page's deleteXid.  The
     * GlobalVisCheckRemovableFullXid(deleteXid) test in gistPageRecyclable()
     * conceptually mirrors the PGPROC->xmin > limitXmin test in
     * GetConflictingVirtualXIDs().  Consequently, one XID value achieves the
     * same exclusion effect on primary and standby.
     */
    if InHotStandby() {
        ResolveRecoveryConflictWithSnapshotFullXid(
            (*xlrec).snapshotConflictHorizon,
            (*xlrec).isCatalogRel,
            (*xlrec).locator,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_redo(record: *mut XLogReaderState) {
    pg_func!(gist_redo);
    /* uint8 & int, computed in int and stored in a uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !(XLR_INFO_MASK as c_int)) as uint8;
    let oldCxt: MemoryContext;

    /*
     * GiST indexes do not require any conflict processing. NB: If we ever
     * implement a similar optimization we have in b-tree, and remove killed
     * tuples outside VACUUM, we'll need to handle that here.
     */

    oldCxt = MemoryContextSwitchTo(opCtx);
    /* switch (info): the uint8 is promoted to int, as the case labels are */
    match info as c_int {
        x if x == XLOG_GIST_PAGE_UPDATE as c_int => {
            gistRedoPageUpdateRecord(record);
        }
        x if x == XLOG_GIST_DELETE as c_int => {
            gistRedoDeleteRecord(record);
        }
        x if x == XLOG_GIST_PAGE_REUSE as c_int => {
            gistRedoPageReuse(record);
        }
        x if x == XLOG_GIST_PAGE_SPLIT as c_int => {
            gistRedoPageSplitRecord(record);
        }
        x if x == XLOG_GIST_PAGE_DELETE as c_int => {
            gistRedoPageDelete(record);
        }
        _ => {
            elog!(PANIC, "gist_redo: unknown op code %u", info as c_uint);
        }
    }

    MemoryContextSwitchTo(oldCxt);
    MemoryContextReset(opCtx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_xlog_startup() {
    opCtx = createTempGistContext();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_xlog_cleanup() {
    MemoryContextDelete(opCtx);
}

/*
 * Mask a Gist page before running consistency checks on it.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* blkno, as in the C */
pub unsafe extern "C" fn gist_mask(pagedata: *mut c_char, blkno: BlockNumber) {
    let page: Page = pagedata as Page;

    mask_page_lsn_and_checksum(page);

    mask_page_hint_bits(page);
    mask_unused_space(page);

    /*
     * NSN is nothing but a special purpose LSN. Hence, mask it for the same
     * reason as mask_page_lsn_and_checksum.
     */
    GistPageSetNSN(page, MASK_MARKER as uint64);

    /*
     * We update F_FOLLOW_RIGHT flag on the left child after writing WAL
     * record. Hence, mask this flag. See gistplacetopage() for details.
     */
    GistMarkFollowRight(page);

    if GistPageIsLeaf(page) != 0 {
        /*
         * In gist leaf pages, it is possible to modify the LP_FLAGS without
         * emitting any WAL record. Hence, mask the line pointer flags. See
         * gistkillitems() for details.
         */
        mask_lp_flags(page);
    }

    /*
     * During gist redo, we never mark a page as garbage. Hence, mask it to
     * ignore any differences.
     */
    GistClearPageHasGarbage(page);
}

/*
 * Write WAL record of a page split.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistXLogSplit(
    page_is_leaf: bool,
    dist: *mut SplitPageLayout,
    origrlink: BlockNumber,
    orignsn: GistNSN,
    leftchildbuf: Buffer,
    markfollowright: bool,
) -> XLogRecPtr {
    /*
     * Uninitialized in the C: its padding bytes (after origrlink, origleaf
     * and markfollowright) are registered with the record as they stand on
     * the C's stack.  Here they are zero.
     */
    let mut xlrec: gistxlogPageSplit = core::mem::zeroed();
    let mut ptr: *mut SplitPageLayout;
    let mut npage: c_int = 0;
    let recptr: XLogRecPtr;
    let mut i: c_int;

    ptr = dist;
    while !ptr.is_null() {
        npage = npage.wrapping_add(1);
        ptr = (*ptr).next;
    }

    xlrec.origrlink = origrlink;
    xlrec.orignsn = orignsn;
    xlrec.origleaf = page_is_leaf;
    xlrec.npage = npage as uint16;
    xlrec.markfollowright = markfollowright;

    XLogBeginInsert();

    /*
     * Include a full page image of the child buf. (only necessary if a
     * checkpoint happened since the child page was split)
     */
    if BufferIsValid(leftchildbuf) {
        XLogRegisterBuffer(0, leftchildbuf, REGBUF_STANDARD as uint8);
    }

    /*
     * NOTE: We register a lot of data. The caller must've called
     * XLogEnsureRecordSpace() to prepare for that. We cannot do it here,
     * because we're already in a critical section. If you change the number
     * of buffer or data registrations here, make sure you modify the
     * XLogEnsureRecordSpace() calls accordingly!
     */
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        size_of::<gistxlogPageSplit>() as uint32,
    );

    /* i counts the pages, at most GIST_MAX_SPLIT_PAGES + 1; converted to uint8 as in the C */
    i = 1;
    ptr = dist;
    while !ptr.is_null() {
        XLogRegisterBuffer(i as uint8, (*ptr).buffer, REGBUF_WILL_INIT as uint8);
        XLogRegisterBufData(
            i as uint8,
            (&raw const (*ptr).block.num).cast::<c_void>(),
            size_of::<c_int>() as uint32,
        );
        XLogRegisterBufData(
            i as uint8,
            (*ptr).list as *const c_void,
            (*ptr).lenlist as uint32,
        );
        i += 1;
        ptr = (*ptr).next;
    }

    recptr = XLogInsert(RM_GIST_ID as RmgrId, XLOG_GIST_PAGE_SPLIT as uint8);

    recptr
}

/*
 * Write XLOG record describing a page deletion. This also includes removal of
 * downlink from the parent page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistXLogPageDelete(
    buffer: Buffer,
    xid: FullTransactionId,
    parentBuffer: Buffer,
    downlinkOffset: OffsetNumber,
) -> XLogRecPtr {
    let mut xlrec: gistxlogPageDelete = core::mem::zeroed(); /* uninitialized in the C; the registered part has no padding */
    let recptr: XLogRecPtr;

    xlrec.deleteXid = xid;
    xlrec.downlinkOffset = downlinkOffset;

    XLogBeginInsert();
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        SizeOfGistxlogPageDelete as uint32,
    );

    XLogRegisterBuffer(0, buffer, REGBUF_STANDARD as uint8);
    XLogRegisterBuffer(1, parentBuffer, REGBUF_STANDARD as uint8);

    recptr = XLogInsert(RM_GIST_ID as RmgrId, XLOG_GIST_PAGE_DELETE as uint8);

    recptr
}

/*
 * Write XLOG record about reuse of a deleted page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistXLogPageReuse(
    rel: Relation,
    heaprel: Relation,
    blkno: BlockNumber,
    deleteXid: FullTransactionId,
) {
    let mut xlrec_reuse: gistxlogPageReuse = core::mem::zeroed(); /* uninitialized in the C; the registered part has no padding */

    /*
     * Note that we don't register the buffer with the record, because this
     * operation doesn't modify the page. This record only exists to provide a
     * conflict point for Hot Standby.
     */

    /* XLOG stuff */
    xlrec_reuse.isCatalogRel = RelationIsAccessibleInLogicalDecoding(heaprel);
    xlrec_reuse.locator = (*rel).rd_locator;
    xlrec_reuse.block = blkno;
    xlrec_reuse.snapshotConflictHorizon = deleteXid;

    XLogBeginInsert();
    XLogRegisterData(
        (&raw const xlrec_reuse).cast::<c_void>(),
        SizeOfGistxlogPageReuse as uint32,
    );

    XLogInsert(RM_GIST_ID as RmgrId, XLOG_GIST_PAGE_REUSE as uint8);
}

/*
 * Write XLOG record describing a page update. The update can include any
 * number of deletions and/or insertions of tuples on a single index page.
 *
 * If this update inserts a downlink for a split page, also record that
 * the F_FOLLOW_RIGHT flag on the child page is cleared and NSN set.
 *
 * Note that both the todelete array and the tuples are marked as belonging
 * to the target buffer; they need not be stored in XLOG if XLogInsert decides
 * to log the whole buffer contents instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistXLogUpdate(
    buffer: Buffer,
    todelete: *mut OffsetNumber,
    ntodelete: c_int,
    itup: *mut IndexTuple,
    ituplen: c_int,
    leftchildbuf: Buffer,
) -> XLogRecPtr {
    let mut xlrec: gistxlogPageUpdate = core::mem::zeroed(); /* uninitialized in the C; no padding */
    let mut i: c_int;
    let recptr: XLogRecPtr;

    xlrec.ntodelete = ntodelete as uint16;
    xlrec.ntoinsert = ituplen as uint16;

    XLogBeginInsert();
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        size_of::<gistxlogPageUpdate>() as uint32,
    );

    XLogRegisterBuffer(0, buffer, REGBUF_STANDARD as uint8);
    /* size_t * int: ntodelete is converted to size_t; the product to uint32 */
    XLogRegisterBufData(
        0,
        todelete as *const c_void,
        size_of::<OffsetNumber>().wrapping_mul(ntodelete as Size) as uint32,
    );

    /* new tuples */
    i = 0;
    while i < ituplen {
        XLogRegisterBufData(
            0,
            *itup.offset(i as isize) as *const c_void,
            IndexTupleSize(*itup.offset(i as isize)) as uint32,
        );
        i += 1;
    }

    /*
     * Include a full page image of the child buf. (only necessary if a
     * checkpoint happened since the child page was split)
     */
    if BufferIsValid(leftchildbuf) {
        XLogRegisterBuffer(1, leftchildbuf, REGBUF_STANDARD as uint8);
    }

    recptr = XLogInsert(RM_GIST_ID as RmgrId, XLOG_GIST_PAGE_UPDATE as uint8);

    recptr
}

/*
 * Write XLOG record describing a delete of leaf index tuples marked as DEAD
 * during new tuple insertion.  One may think that this case is already covered
 * by gistXLogUpdate().  But deletion of index tuples might conflict with
 * standby queries and needs special handling.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistXLogDelete(
    buffer: Buffer,
    todelete: *mut OffsetNumber,
    ntodelete: c_int,
    snapshotConflictHorizon: TransactionId,
    heaprel: Relation,
) -> XLogRecPtr {
    /*
     * Uninitialized in the C: the padding byte after isCatalogRel is inside
     * SizeOfGistxlogDelete and is registered as it stands on the C's stack.
     * Here it is zero.
     */
    let mut xlrec: gistxlogDelete = core::mem::zeroed();
    let recptr: XLogRecPtr;

    xlrec.isCatalogRel = RelationIsAccessibleInLogicalDecoding(heaprel);
    xlrec.snapshotConflictHorizon = snapshotConflictHorizon;
    xlrec.ntodelete = ntodelete as uint16;

    XLogBeginInsert();
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        SizeOfGistxlogDelete as uint32,
    );

    /*
     * We need the target-offsets array whether or not we store the whole
     * buffer, to allow us to find the snapshotConflictHorizon on a standby
     * server.
     */
    /* int * size_t: ntodelete is converted to size_t; the product to uint32 */
    XLogRegisterData(
        todelete as *const c_void,
        (ntodelete as Size).wrapping_mul(size_of::<OffsetNumber>()) as uint32,
    );

    XLogRegisterBuffer(0, buffer, REGBUF_STANDARD as uint8);

    recptr = XLogInsert(RM_GIST_ID as RmgrId, XLOG_GIST_DELETE as uint8);

    recptr
}
