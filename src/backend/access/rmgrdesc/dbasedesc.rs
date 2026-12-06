/*-------------------------------------------------------------------------
 *
 * dbasedesc.rs
 *	  rmgr descriptor routines for commands/dbcommands.c
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/dbasedesc.rs
 *
 * Ported from dbasedesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(dbase_desc(_, _));
pg_check_decl!(dbase_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dbase_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_DBASE_CREATE_FILE_COPY {
        let xlrec: *mut xl_dbase_create_file_copy_rec = rec as *mut xl_dbase_create_file_copy_rec;

        appendStringInfo!(
            buf,
            "copy dir %u/%u to %u/%u",
            (*xlrec).src_tablespace_id,
            (*xlrec).src_db_id,
            (*xlrec).tablespace_id,
            (*xlrec).db_id
        );
    } else if info as c_int == XLOG_DBASE_CREATE_WAL_LOG {
        let xlrec: *mut xl_dbase_create_wal_log_rec = rec as *mut xl_dbase_create_wal_log_rec;

        appendStringInfo!(
            buf,
            "create dir %u/%u",
            (*xlrec).tablespace_id,
            (*xlrec).db_id
        );
    } else if info as c_int == XLOG_DBASE_DROP {
        let xlrec: *mut xl_dbase_drop_rec = rec as *mut xl_dbase_drop_rec;
        let mut i: c_int;

        appendStringInfoString(buf, c"dir".as_ptr());
        i = 0;
        while i < (*xlrec).ntablespaces {
            appendStringInfo!(
                buf,
                " %u/%u",
                *(&raw mut (*xlrec).tablespace_ids)
                    .cast::<Oid>()
                    .offset(i as isize),
                (*xlrec).db_id
            );
            i += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dbase_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    match info as c_int & !XLR_INFO_MASK {
        XLOG_DBASE_CREATE_FILE_COPY => {
            id = c"CREATE_FILE_COPY".as_ptr();
        }
        XLOG_DBASE_CREATE_WAL_LOG => {
            id = c"CREATE_WAL_LOG".as_ptr();
        }
        XLOG_DBASE_DROP => {
            id = c"DROP".as_ptr();
        }
        _ => {}
    }

    id
}
