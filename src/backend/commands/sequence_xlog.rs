/*-------------------------------------------------------------------------
 *
 * sequence.c
 *	  RMGR WAL routines for sequences.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/sequence_xlog.rs
 *
 * Ported from sequence_xlog.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(seq_redo(_));
pg_check_decl!(seq_mask(_, _));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn seq_redo(record: *mut XLogReaderState) {
    pg_func!(seq_redo);

    let lsn: XLogRecPtr = (*record).EndRecPtr;
    /* computed in int (uint8 & ~int), converted to uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    let buffer: Buffer;
    let page: Page;
    let localpage: Page;
    let item: *mut c_char;
    let itemsz: Size;
    let xlrec: *mut xl_seq_rec = XLogRecGetData(record) as *mut xl_seq_rec;
    let sm: *mut sequence_magic;

    if info as c_int != XLOG_SEQ_LOG {
        /* the uint8 is promoted to int, passed to %u */
        elog!(PANIC, "seq_redo: unknown op code %u", info as c_uint);
    }

    buffer = XLogInitBufferForRedo(record, 0);
    page = BufferGetPage(buffer);

    /*
     * We always reinit the page.  However, since this WAL record type is also
     * used for updating sequences, it's possible that a hot-standby backend
     * is examining the page concurrently; so we mustn't transiently trash the
     * buffer.  The solution is to build the correct new page contents in
     * local workspace and then memcpy into the buffer.  Then only bytes that
     * are supposed to change will change, even transiently. We must palloc
     * the local page for alignment reasons.
     */
    localpage = palloc(BufferGetPageSize(buffer)) as Page;

    PageInit(
        localpage,
        BufferGetPageSize(buffer),
        size_of::<sequence_magic>(),
    );
    sm = PageGetSpecialPointer(localpage) as *mut sequence_magic;
    /* SEQ_MAGIC, an int, is converted to uint32 */
    (*sm).magic = SEQ_MAGIC as uint32;

    item = (xlrec as *mut c_char).wrapping_add(size_of::<xl_seq_rec>());
    /* uint32 - size_t is computed in size_t; it wraps as in the C */
    itemsz = (XLogRecGetDataLen(record) as Size).wrapping_sub(size_of::<xl_seq_rec>());

    if PageAddItem(localpage, item, itemsz, FirstOffsetNumber, false, false) == InvalidOffsetNumber
    {
        elog!(PANIC, "seq_redo: failed to add item to page");
    }

    PageSetLSN(localpage, lsn);

    memcpy(
        page as *mut c_void,
        localpage as *const c_void,
        BufferGetPageSize(buffer),
    );
    MarkBufferDirty(buffer);
    XLogFlushBufferForRedoIfInit(record, 0, buffer);
    UnlockReleaseBuffer(buffer);

    pfree(localpage as *mut c_void);
}

/*
 * Mask a Sequence page before performing consistency checks on it.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn seq_mask(page: *mut c_char, blkno: BlockNumber) {
    mask_page_lsn_and_checksum(page as Page);

    mask_unused_space(page as Page);
}
