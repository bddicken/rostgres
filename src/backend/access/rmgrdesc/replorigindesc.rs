/*-------------------------------------------------------------------------
 *
 * replorigindesc.rs
 *	  rmgr descriptor routines for replication/logical/origin.c
 *
 * Portions Copyright (c) 2015-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/replorigindesc.rs
 *
 * Ported from replorigindesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(replorigin_desc(_, _));
pg_check_decl!(replorigin_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    match info as c_int {
        XLOG_REPLORIGIN_SET => {
            let xlrec: *mut xl_replorigin_set;

            xlrec = rec as *mut xl_replorigin_set;

            appendStringInfo!(
                buf,
                "set %u; lsn %X/%08X; force: %d",
                (*xlrec).node_id as c_uint,
                /* LSN_FORMAT_ARGS(xlrec->remote_lsn) */
                ((*xlrec).remote_lsn >> 32) as uint32,
                (*xlrec).remote_lsn as uint32,
                (*xlrec).force as c_int
            );
        }
        XLOG_REPLORIGIN_DROP => {
            let xlrec: *mut xl_replorigin_drop;

            xlrec = rec as *mut xl_replorigin_drop;

            appendStringInfo!(buf, "drop %u", (*xlrec).node_id as c_uint);
        }
        _ => {}
    }
}

/* The C switches on the whole info byte, without masking it. */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replorigin_identify(info: uint8) -> *const c_char {
    match info as c_int {
        XLOG_REPLORIGIN_SET => c"SET".as_ptr(),
        XLOG_REPLORIGIN_DROP => c"DROP".as_ptr(),
        _ => null(),
    }
}
