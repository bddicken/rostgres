/*-------------------------------------------------------------------------
 *
 * mxactdesc.rs
 *	  rmgr descriptor routines for access/transam/multixact.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/mxactdesc.rs
 *
 * Ported from mxactdesc.c.  The C file stays in the tree for the frontend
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

pg_check_decl!(multixact_desc(_, _));
pg_check_decl!(multixact_identify(_));

unsafe fn out_member(buf: StringInfo, member: *mut MultiXactMember) {
    appendStringInfo!(buf, "%u ", (*member).xid);
    match (*member).status {
        MultiXactStatusForKeyShare => {
            appendStringInfoString(buf, c"(keysh) ".as_ptr());
        }
        MultiXactStatusForShare => {
            appendStringInfoString(buf, c"(sh) ".as_ptr());
        }
        MultiXactStatusForNoKeyUpdate => {
            appendStringInfoString(buf, c"(fornokeyupd) ".as_ptr());
        }
        MultiXactStatusForUpdate => {
            appendStringInfoString(buf, c"(forupd) ".as_ptr());
        }
        MultiXactStatusNoKeyUpdate => {
            appendStringInfoString(buf, c"(nokeyupd) ".as_ptr());
        }
        MultiXactStatusUpdate => {
            appendStringInfoString(buf, c"(upd) ".as_ptr());
        }
        _ => {
            appendStringInfoString(buf, c"(unk) ".as_ptr());
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multixact_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_MULTIXACT_ZERO_OFF_PAGE
        || info as c_int == XLOG_MULTIXACT_ZERO_MEM_PAGE
    {
        let mut pageno: int64 = 0; /* uninitialized in the C; filled by the memcpy */

        memcpy(
            &raw mut pageno as *mut c_void,
            rec as *const c_void,
            size_of::<int64>(),
        );
        appendStringInfo!(buf, "%lld", pageno);
    } else if info as c_int == XLOG_MULTIXACT_CREATE_ID {
        let xlrec: *mut xl_multixact_create = rec as *mut xl_multixact_create;
        let mut i: c_int;

        appendStringInfo!(
            buf,
            "%u offset %llu nmembers %d: ",
            (*xlrec).mid,
            (*xlrec).moff,
            (*xlrec).nmembers
        );
        i = 0;
        while i < (*xlrec).nmembers {
            out_member(
                buf,
                (&raw mut (*xlrec).members)
                    .cast::<MultiXactMember>()
                    .offset(i as isize),
            );
            i += 1;
        }
    } else if info as c_int == XLOG_MULTIXACT_TRUNCATE_ID {
        let xlrec: *mut xl_multixact_truncate = rec as *mut xl_multixact_truncate;

        appendStringInfo!(
            buf,
            "oldestMulti %u, oldestOffset %llu",
            (*xlrec).oldestMulti,
            (*xlrec).oldestOffset
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multixact_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_MULTIXACT_ZERO_OFF_PAGE => {
            id = c"ZERO_OFF_PAGE".as_ptr();
        }
        XLOG_MULTIXACT_ZERO_MEM_PAGE => {
            id = c"ZERO_MEM_PAGE".as_ptr();
        }
        XLOG_MULTIXACT_CREATE_ID => {
            id = c"CREATE_ID".as_ptr();
        }
        XLOG_MULTIXACT_TRUNCATE_ID => {
            id = c"TRUNCATE_ID".as_ptr();
        }
        _ => {}
    }

    id
}
