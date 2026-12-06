/*-------------------------------------------------------------------------
 *
 * committsdesc.rs
 *	  rmgr descriptor routines for access/transam/commit_ts.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/committsdesc.rs
 *
 * Ported from committsdesc.c.  The C file stays in the tree for the frontend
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

pg_check_decl!(commit_ts_desc(_, _));
pg_check_decl!(commit_ts_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn commit_ts_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == COMMIT_TS_ZEROPAGE {
        let mut pageno: int64 = 0; /* uninitialized in the C; filled by the memcpy */

        memcpy(
            &raw mut pageno as *mut c_void,
            rec as *const c_void,
            size_of::<int64>(),
        );
        appendStringInfo!(buf, "%lld", pageno);
    } else if info as c_int == COMMIT_TS_TRUNCATE {
        let trunc: *mut xl_commit_ts_truncate = rec as *mut xl_commit_ts_truncate;

        appendStringInfo!(
            buf,
            "pageno %lld, oldestXid %u",
            (*trunc).pageno,
            (*trunc).oldestXid
        );
    }
}

/* The C switches on the whole info byte, without masking it. */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn commit_ts_identify(info: uint8) -> *const c_char {
    match info as c_int {
        COMMIT_TS_ZEROPAGE => c"ZEROPAGE".as_ptr(),
        COMMIT_TS_TRUNCATE => c"TRUNCATE".as_ptr(),
        _ => null(),
    }
}
