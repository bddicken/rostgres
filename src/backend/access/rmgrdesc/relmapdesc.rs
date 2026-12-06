/*-------------------------------------------------------------------------
 *
 * relmapdesc.rs
 *	  rmgr descriptor routines for utils/cache/relmapper.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/relmapdesc.rs
 *
 * Ported from relmapdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(relmap_desc(_, _));
pg_check_decl!(relmap_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn relmap_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_RELMAP_UPDATE {
        let xlrec: *mut xl_relmap_update = rec as *mut xl_relmap_update;

        appendStringInfo!(
            buf,
            "database %u tablespace %u size %d",
            (*xlrec).dbid,
            (*xlrec).tsid,
            (*xlrec).nbytes
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn relmap_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    if let XLOG_RELMAP_UPDATE = info as c_int & !XLR_INFO_MASK {
        id = c"UPDATE".as_ptr();
    }

    id
}
