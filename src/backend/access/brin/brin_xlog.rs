/*
 * brin_xlog.c
 *		XLog replay routines for BRIN indexes
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin_xlog.rs
 *
 * Ported from brin_xlog.c.
 */

use core::ffi::{c_char, c_int, c_uint};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(brin_redo(_));
pg_check_decl!(brin_mask(_, _));

/*
 * xlog replay routines
 */
unsafe fn brin_xlog_createidx(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_brin_createidx = XLogRecGetData(record) as *mut xl_brin_createidx;
    let buf: Buffer;
    let page: Page;

    /* create the index' metapage */
    buf = XLogInitBufferForRedo(record, 0);
    Assert!(BufferIsValid(buf));
    page = BufferGetPage(buf);
    brin_metapage_init(page, (*xlrec).pagesPerRange, (*xlrec).version);
    PageSetLSN(page, lsn);
    MarkBufferDirty(buf);
    UnlockReleaseBuffer(buf);
}

/*
 * Common part of an insert or update. Inserts the new tuple and updates the
 * revmap.
 */
unsafe fn brin_xlog_insert_update(record: *mut XLogReaderState, xlrec: *mut xl_brin_insert) {
    pg_func!(brin_xlog_insert_update);

    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let mut buffer: Buffer = 0; /* set by every path below before use */
    let regpgno: BlockNumber;
    let mut page: Page;
    let mut action: XLogRedoAction;

    /*
     * If we inserted the first and only tuple on the page, re-initialize the
     * page from scratch.
     */
    if XLogRecGetInfo(record) as c_int & XLOG_BRIN_INIT_PAGE as c_int != 0 {
        buffer = XLogInitBufferForRedo(record, 0);
        page = BufferGetPage(buffer);
        brin_page_init(page, BRIN_PAGETYPE_REGULAR as uint16);
        action = BLK_NEEDS_REDO;
    } else {
        action = XLogReadBufferForRedo(record, 0, &raw mut buffer);
    }

    /* need this page's blkno to store in revmap */
    regpgno = BufferGetBlockNumber(buffer);

    /* insert the index item into the page */
    if action == BLK_NEEDS_REDO {
        let mut offnum: OffsetNumber;
        let tuple: *mut BrinTuple;
        let mut tuplen: Size = 0;

        tuple = XLogRecGetBlockData(record, 0, &raw mut tuplen) as *mut BrinTuple;

        Assert!((*tuple).bt_blkno == (*xlrec).heapBlk);

        page = BufferGetPage(buffer);
        offnum = (*xlrec).offnum;
        /* OffsetNumber + int is computed in int */
        if PageGetMaxOffsetNumber(page) as c_int + 1 < offnum as c_int {
            elog!(PANIC, "brin_xlog_insert_update: invalid max offset number");
        }

        offnum = PageAddItem(page, tuple, tuplen, offnum, true, false);
        if offnum == InvalidOffsetNumber {
            elog!(PANIC, "brin_xlog_insert_update: failed to add tuple");
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /* update the revmap */
    action = XLogReadBufferForRedo(record, 1, &raw mut buffer);
    if action == BLK_NEEDS_REDO {
        let mut tid: MaybeUninit<ItemPointerData> = MaybeUninit::uninit();

        ItemPointerSet(tid.as_mut_ptr(), regpgno, (*xlrec).offnum);
        page = BufferGetPage(buffer);

        brinSetHeapBlockItemptr(
            buffer,
            (*xlrec).pagesPerRange,
            (*xlrec).heapBlk,
            tid.assume_init(),
        );
        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /* XXX no FSM updates here ... */
}

/*
 * replay a BRIN index insertion
 */
unsafe fn brin_xlog_insert(record: *mut XLogReaderState) {
    let xlrec: *mut xl_brin_insert = XLogRecGetData(record) as *mut xl_brin_insert;

    brin_xlog_insert_update(record, xlrec);
}

/*
 * replay a BRIN index update
 */
unsafe fn brin_xlog_update(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_brin_update = XLogRecGetData(record) as *mut xl_brin_update;
    let mut buffer: Buffer = 0; /* set by XLogReadBufferForRedo */
    let action: XLogRedoAction;

    /* First remove the old tuple */
    action = XLogReadBufferForRedo(record, 2, &raw mut buffer);
    if action == BLK_NEEDS_REDO {
        let page: Page;
        let offnum: OffsetNumber;

        page = BufferGetPage(buffer);

        offnum = (*xlrec).oldOffnum;

        PageIndexTupleDeleteNoCompact(page, offnum);

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }

    /* Then insert the new tuple and update revmap, like in an insertion. */
    brin_xlog_insert_update(record, &raw mut (*xlrec).insert);

    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

/*
 * Update a tuple on a single page.
 */
unsafe fn brin_xlog_samepage_update(record: *mut XLogReaderState) {
    pg_func!(brin_xlog_samepage_update);

    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_brin_samepage_update;
    let mut buffer: Buffer = 0; /* set by XLogReadBufferForRedo */
    let action: XLogRedoAction;

    xlrec = XLogRecGetData(record) as *mut xl_brin_samepage_update;
    action = XLogReadBufferForRedo(record, 0, &raw mut buffer);
    if action == BLK_NEEDS_REDO {
        let mut tuplen: Size = 0;
        let brintuple: *mut BrinTuple;
        let page: Page;
        let offnum: OffsetNumber;

        brintuple = XLogRecGetBlockData(record, 0, &raw mut tuplen) as *mut BrinTuple;

        page = BufferGetPage(buffer);

        offnum = (*xlrec).offnum;

        if !PageIndexTupleOverwrite(page, offnum, brintuple as *const core::ffi::c_void, tuplen) {
            elog!(PANIC, "brin_xlog_samepage_update: failed to replace tuple");
        }

        PageSetLSN(page, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /* XXX no FSM updates here ... */
}

/*
 * Replay a revmap page extension
 */
unsafe fn brin_xlog_revmap_extend(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_brin_revmap_extend;
    let mut metabuf: Buffer = 0; /* set by XLogReadBufferForRedo */
    let buf: Buffer;
    let page: Page;
    let mut targetBlk: BlockNumber = 0;
    let action: XLogRedoAction;

    xlrec = XLogRecGetData(record) as *mut xl_brin_revmap_extend;

    XLogRecGetBlockTag(record, 1, null_mut(), null_mut(), &raw mut targetBlk);
    Assert!((*xlrec).targetBlk == targetBlk);

    /* Update the metapage */
    action = XLogReadBufferForRedo(record, 0, &raw mut metabuf);
    if action == BLK_NEEDS_REDO {
        let metapg: Page;
        let metadata: *mut BrinMetaPageData;

        metapg = BufferGetPage(metabuf);
        metadata = PageGetContents(metapg) as *mut BrinMetaPageData;

        Assert!((*metadata).lastRevmapPage == (*xlrec).targetBlk.wrapping_sub(1));
        (*metadata).lastRevmapPage = (*xlrec).targetBlk;

        PageSetLSN(metapg, lsn);

        /*
         * Set pd_lower just past the end of the metadata.  This is essential,
         * because without doing so, metadata will be lost if xlog.c
         * compresses the page.  (We must do this here because pre-v11
         * versions of PG did not set the metapage's pd_lower correctly, so a
         * pg_upgraded index might contain the wrong value.)
         */
        /* the ptrdiff_t is converted to LocationIndex */
        (*(metapg as PageHeader)).pd_lower = ((metadata as *mut c_char)
            .wrapping_add(size_of::<BrinMetaPageData>())
            .offset_from(metapg as *mut c_char))
            as LocationIndex;

        MarkBufferDirty(metabuf);
    }

    /*
     * Re-init the target block as a revmap page.  There's never a full- page
     * image here.
     */

    buf = XLogInitBufferForRedo(record, 1);
    page = BufferGetPage(buf);
    brin_page_init(page, BRIN_PAGETYPE_REVMAP as uint16);

    PageSetLSN(page, lsn);
    MarkBufferDirty(buf);

    UnlockReleaseBuffer(buf);
    if BufferIsValid(metabuf) {
        UnlockReleaseBuffer(metabuf);
    }
}

unsafe fn brin_xlog_desummarize_page(record: *mut XLogReaderState) {
    let lsn: XLogRecPtr = (*record).EndRecPtr;
    let xlrec: *mut xl_brin_desummarize;
    let mut buffer: Buffer = 0; /* set by XLogReadBufferForRedo */
    let mut action: XLogRedoAction;

    xlrec = XLogRecGetData(record) as *mut xl_brin_desummarize;

    /* Update the revmap */
    action = XLogReadBufferForRedo(record, 0, &raw mut buffer);
    if action == BLK_NEEDS_REDO {
        let mut iptr: MaybeUninit<ItemPointerData> = MaybeUninit::uninit();

        ItemPointerSetInvalid(iptr.as_mut_ptr());
        brinSetHeapBlockItemptr(
            buffer,
            (*xlrec).pagesPerRange,
            (*xlrec).heapBlk,
            iptr.assume_init(),
        );

        PageSetLSN(BufferGetPage(buffer), lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }

    /* remove the leftover entry from the regular page */
    action = XLogReadBufferForRedo(record, 1, &raw mut buffer);
    if action == BLK_NEEDS_REDO {
        let regPg: Page = BufferGetPage(buffer);

        PageIndexTupleDeleteNoCompact(regPg, (*xlrec).regOffset);

        PageSetLSN(regPg, lsn);
        MarkBufferDirty(buffer);
    }
    if BufferIsValid(buffer) {
        UnlockReleaseBuffer(buffer);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_redo(record: *mut XLogReaderState) {
    pg_func!(brin_redo);

    /* computed in int (uint8 & ~int), converted to uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !(XLR_INFO_MASK as c_int)) as uint8;

    match info as c_int & XLOG_BRIN_OPMASK as c_int {
        XLOG_BRIN_CREATE_INDEX => {
            brin_xlog_createidx(record);
        }
        XLOG_BRIN_INSERT => {
            brin_xlog_insert(record);
        }
        XLOG_BRIN_UPDATE => {
            brin_xlog_update(record);
        }
        XLOG_BRIN_SAMEPAGE_UPDATE => {
            brin_xlog_samepage_update(record);
        }
        XLOG_BRIN_REVMAP_EXTEND => {
            brin_xlog_revmap_extend(record);
        }
        XLOG_BRIN_DESUMMARIZE => {
            brin_xlog_desummarize_page(record);
        }
        _ => {
            /* the uint8 is promoted to int, passed to %u */
            elog!(PANIC, "brin_redo: unknown op code %u", info as c_uint);
        }
    }
}

/*
 * Mask a BRIN page before doing consistency checks.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn brin_mask(pagedata: *mut c_char, blkno: BlockNumber) {
    let page: Page = pagedata as Page;
    let pagehdr: PageHeader = page as PageHeader;

    mask_page_lsn_and_checksum(page);

    mask_page_hint_bits(page);

    /*
     * Regular brin pages contain unused space which needs to be masked.
     * Similarly for meta pages, but mask it only if pd_lower appears to have
     * been set correctly.
     */
    if BRIN_IS_REGULAR_PAGE(page)
        || (BRIN_IS_META_PAGE(page) && (*pagehdr).pd_lower as Size > SizeOfPageHeaderData)
    {
        mask_unused_space(page);
    }

    /*
     * BRIN_EVACUATE_PAGE is not WAL-logged, since it's of no use in recovery.
     * Mask it.  See brin_start_evacuating_page() for details.
     */
    /* uint16 &= ~int: computed in int, converted back to uint16 */
    *BrinPageFlags(page) =
        (*BrinPageFlags(page) as c_int & !(BRIN_EVACUATE_PAGE as c_int)) as uint16;
}
