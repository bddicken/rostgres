/*-------------------------------------------------------------------------
 *
 * tblspcdesc.rs
 *	  rmgr descriptor routines for commands/tablespace.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/tblspcdesc.rs
 *
 * Ported from tblspcdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(tblspc_desc(_, _));
pg_check_decl!(tblspc_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tblspc_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_TBLSPC_CREATE {
        let xlrec: *mut xl_tblspc_create_rec = rec as *mut xl_tblspc_create_rec;

        appendStringInfo!(
            buf,
            "%u \"%s\"",
            (*xlrec).ts_id,
            (&raw mut (*xlrec).ts_path).cast::<c_char>()
        );
    } else if info as c_int == XLOG_TBLSPC_DROP {
        let xlrec: *mut xl_tblspc_drop_rec = rec as *mut xl_tblspc_drop_rec;

        appendStringInfo!(buf, "%u", (*xlrec).ts_id);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tblspc_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_TBLSPC_CREATE => {
            id = c"CREATE".as_ptr();
        }
        XLOG_TBLSPC_DROP => {
            id = c"DROP".as_ptr();
        }
        _ => {}
    }

    id
}
