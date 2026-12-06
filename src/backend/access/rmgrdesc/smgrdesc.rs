/*-------------------------------------------------------------------------
 *
 * smgrdesc.rs
 *	  rmgr descriptor routines for catalog/storage.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/smgrdesc.rs
 *
 * Ported from smgrdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(smgr_desc(_, _));
pg_check_decl!(smgr_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgr_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_SMGR_CREATE {
        let xlrec: *mut xl_smgr_create = rec as *mut xl_smgr_create;

        appendStringInfoString(
            buf,
            relpathperm((*xlrec).rlocator, (*xlrec).forkNum)
                .str_
                .as_ptr(),
        );
    } else if info as c_int == XLOG_SMGR_TRUNCATE {
        let xlrec: *mut xl_smgr_truncate = rec as *mut xl_smgr_truncate;

        appendStringInfo!(
            buf,
            "%s to %u blocks flags %d",
            relpathperm((*xlrec).rlocator, MAIN_FORKNUM).str_.as_ptr(),
            (*xlrec).blkno,
            (*xlrec).flags
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn smgr_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_SMGR_CREATE => {
            id = c"CREATE".as_ptr();
        }
        XLOG_SMGR_TRUNCATE => {
            id = c"TRUNCATE".as_ptr();
        }
        _ => {}
    }

    id
}
