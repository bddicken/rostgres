/*-------------------------------------------------------------------------
 *
 * seqdesc.rs
 *	  rmgr descriptor routines for commands/sequence.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/seqdesc.rs
 *
 * Ported from seqdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(seq_desc(_, _));
pg_check_decl!(seq_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn seq_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    let xlrec: *mut xl_seq_rec = rec as *mut xl_seq_rec;

    if info as c_int == XLOG_SEQ_LOG {
        appendStringInfo!(
            buf,
            "rel %u/%u/%u",
            (*xlrec).locator.spcOid,
            (*xlrec).locator.dbOid,
            (*xlrec).locator.relNumber
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn seq_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    if let XLOG_SEQ_LOG = info as c_int & !XLR_INFO_MASK {
        id = c"LOG".as_ptr();
    }

    id
}
