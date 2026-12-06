/*-------------------------------------------------------------------------
 *
 * clogdesc.rs
 *	  rmgr descriptor routines for access/transam/clog.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/clogdesc.rs
 *
 * Ported from clogdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(clog_desc(_, _));
pg_check_decl!(clog_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clog_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == CLOG_ZEROPAGE {
        let mut pageno: int64 = 0; /* uninitialized in the C; filled by the memcpy */

        memcpy(
            &raw mut pageno as *mut c_void,
            rec as *const c_void,
            size_of::<int64>(),
        );
        appendStringInfo!(buf, "page %lld", pageno);
    } else if info as c_int == CLOG_TRUNCATE {
        /* uninitialized in the C; filled by the memcpy */
        let mut xlrec: xl_clog_truncate = core::mem::zeroed();

        memcpy(
            &raw mut xlrec as *mut c_void,
            rec as *const c_void,
            size_of::<xl_clog_truncate>(),
        );
        appendStringInfo!(
            buf,
            "page %lld; oldestXact %u",
            xlrec.pageno,
            xlrec.oldestXact
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clog_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        CLOG_ZEROPAGE => {
            id = c"ZEROPAGE".as_ptr();
        }
        CLOG_TRUNCATE => {
            id = c"TRUNCATE".as_ptr();
        }
        _ => {}
    }

    id
}
