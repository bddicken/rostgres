/*-------------------------------------------------------------------------
 *
 * brindesc.rs
 *	  rmgr descriptor routines for BRIN indexes
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/brindesc.rs
 *
 * Ported from brindesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(brin_desc(_, _));
pg_check_decl!(brin_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let mut info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    info = (info as c_int & XLOG_BRIN_OPMASK) as uint8;
    if info as c_int == XLOG_BRIN_CREATE_INDEX {
        let xlrec: *mut xl_brin_createidx = rec as *mut xl_brin_createidx;

        appendStringInfo!(
            buf,
            "v%d pagesPerRange %u",
            (*xlrec).version as c_int,
            (*xlrec).pagesPerRange
        );
    } else if info as c_int == XLOG_BRIN_INSERT {
        let xlrec: *mut xl_brin_insert = rec as *mut xl_brin_insert;

        appendStringInfo!(
            buf,
            "heapBlk %u pagesPerRange %u offnum %u",
            (*xlrec).heapBlk,
            (*xlrec).pagesPerRange,
            (*xlrec).offnum as c_uint
        );
    } else if info as c_int == XLOG_BRIN_UPDATE {
        let xlrec: *mut xl_brin_update = rec as *mut xl_brin_update;

        appendStringInfo!(
            buf,
            "heapBlk %u pagesPerRange %u old offnum %u, new offnum %u",
            (*xlrec).insert.heapBlk,
            (*xlrec).insert.pagesPerRange,
            (*xlrec).oldOffnum as c_uint,
            (*xlrec).insert.offnum as c_uint
        );
    } else if info as c_int == XLOG_BRIN_SAMEPAGE_UPDATE {
        let xlrec: *mut xl_brin_samepage_update = rec as *mut xl_brin_samepage_update;

        appendStringInfo!(buf, "offnum %u", (*xlrec).offnum as c_uint);
    } else if info as c_int == XLOG_BRIN_REVMAP_EXTEND {
        let xlrec: *mut xl_brin_revmap_extend = rec as *mut xl_brin_revmap_extend;

        appendStringInfo!(buf, "targetBlk %u", (*xlrec).targetBlk);
    } else if info as c_int == XLOG_BRIN_DESUMMARIZE {
        let xlrec: *mut xl_brin_desummarize = rec as *mut xl_brin_desummarize;

        appendStringInfo!(
            buf,
            "pagesPerRange %u, heapBlk %u, page offset %u",
            (*xlrec).pagesPerRange,
            (*xlrec).heapBlk,
            (*xlrec).regOffset as c_uint
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_identify(info: uint8) -> *const c_char {
    let mut id: *const c_char = null();

    const XLOG_BRIN_INSERT_INIT: c_int = XLOG_BRIN_INSERT | XLOG_BRIN_INIT_PAGE;
    const XLOG_BRIN_UPDATE_INIT: c_int = XLOG_BRIN_UPDATE | XLOG_BRIN_INIT_PAGE;
    match info as c_int & !XLR_INFO_MASK {
        XLOG_BRIN_CREATE_INDEX => {
            id = c"CREATE_INDEX".as_ptr();
        }
        XLOG_BRIN_INSERT => {
            id = c"INSERT".as_ptr();
        }
        /* XLOG_BRIN_INSERT | XLOG_BRIN_INIT_PAGE */
        XLOG_BRIN_INSERT_INIT => {
            id = c"INSERT+INIT".as_ptr();
        }
        XLOG_BRIN_UPDATE => {
            id = c"UPDATE".as_ptr();
        }
        /* XLOG_BRIN_UPDATE | XLOG_BRIN_INIT_PAGE */
        XLOG_BRIN_UPDATE_INIT => {
            id = c"UPDATE+INIT".as_ptr();
        }
        XLOG_BRIN_SAMEPAGE_UPDATE => {
            id = c"SAMEPAGE_UPDATE".as_ptr();
        }
        XLOG_BRIN_REVMAP_EXTEND => {
            id = c"REVMAP_EXTEND".as_ptr();
        }
        XLOG_BRIN_DESUMMARIZE => {
            id = c"DESUMMARIZE".as_ptr();
        }
        _ => {}
    }

    id
}
