/*-------------------------------------------------------------------------
 *
 * gistdesc.rs
 *	  rmgr descriptor routines for access/gist/gistxlog.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/gistdesc.rs
 *
 * Ported from gistdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(gist_desc(_, _));
pg_check_decl!(gist_identify(_));

#[allow(unused_variables)]
unsafe fn out_gistxlogPageUpdate(buf: StringInfo, xlrec: *mut gistxlogPageUpdate) {}

unsafe fn out_gistxlogPageReuse(buf: StringInfo, xlrec: *mut gistxlogPageReuse) {
    appendStringInfo!(
        buf,
        "rel %u/%u/%u; blk %u; snapshotConflictHorizon %u:%u, isCatalogRel %c",
        (*xlrec).locator.spcOid,
        (*xlrec).locator.dbOid,
        (*xlrec).locator.relNumber,
        (*xlrec).block,
        EpochFromFullTransactionId((*xlrec).snapshotConflictHorizon),
        XidFromFullTransactionId((*xlrec).snapshotConflictHorizon),
        if (*xlrec).isCatalogRel { b'T' } else { b'F' } as c_int
    );
}

unsafe fn out_gistxlogDelete(buf: StringInfo, xlrec: *mut gistxlogDelete) {
    appendStringInfo!(
        buf,
        "delete: snapshotConflictHorizon %u, nitems: %u, isCatalogRel %c",
        (*xlrec).snapshotConflictHorizon,
        (*xlrec).ntodelete as c_uint,
        if (*xlrec).isCatalogRel { b'T' } else { b'F' } as c_int
    );
}

unsafe fn out_gistxlogPageSplit(buf: StringInfo, xlrec: *mut gistxlogPageSplit) {
    appendStringInfo!(
        buf,
        "page_split: splits to %d pages",
        (*xlrec).npage as c_int
    );
}

unsafe fn out_gistxlogPageDelete(buf: StringInfo, xlrec: *mut gistxlogPageDelete) {
    appendStringInfo!(
        buf,
        "deleteXid %u:%u; downlink %u",
        EpochFromFullTransactionId((*xlrec).deleteXid),
        XidFromFullTransactionId((*xlrec).deleteXid),
        (*xlrec).downlinkOffset as c_uint
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int {
        XLOG_GIST_PAGE_UPDATE => {
            out_gistxlogPageUpdate(buf, rec as *mut gistxlogPageUpdate);
        }
        XLOG_GIST_PAGE_REUSE => {
            out_gistxlogPageReuse(buf, rec as *mut gistxlogPageReuse);
        }
        XLOG_GIST_DELETE => {
            out_gistxlogDelete(buf, rec as *mut gistxlogDelete);
        }
        XLOG_GIST_PAGE_SPLIT => {
            out_gistxlogPageSplit(buf, rec as *mut gistxlogPageSplit);
        }
        XLOG_GIST_PAGE_DELETE => {
            out_gistxlogPageDelete(buf, rec as *mut gistxlogPageDelete);
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_GIST_PAGE_UPDATE => {
            id = c"PAGE_UPDATE".as_ptr();
        }
        XLOG_GIST_DELETE => {
            id = c"DELETE".as_ptr();
        }
        XLOG_GIST_PAGE_REUSE => {
            id = c"PAGE_REUSE".as_ptr();
        }
        XLOG_GIST_PAGE_SPLIT => {
            id = c"PAGE_SPLIT".as_ptr();
        }
        XLOG_GIST_PAGE_DELETE => {
            id = c"PAGE_DELETE".as_ptr();
        }
        _ => {}
    }

    id
}
