/*-------------------------------------------------------------------------
 *
 * logicalmsgdesc.rs
 *	  rmgr descriptor routines for replication/logical/message.c
 *
 * Portions Copyright (c) 2015-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/logicalmsgdesc.rs
 *
 * Ported from logicalmsgdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint};
use core::ptr::null;

use pg_sys::*;

pg_check_decl!(logicalmsg_desc(_, _));
pg_check_decl!(logicalmsg_identify(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalmsg_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let rec: *mut c_char = XLogRecGetData(record);
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    if info as c_int == XLOG_LOGICAL_MESSAGE {
        let xlrec: *mut xl_logical_message = rec as *mut xl_logical_message;
        let prefix: *mut c_char = (&raw mut (*xlrec).message).cast::<c_char>();
        let message: *mut c_char = (&raw mut (*xlrec).message)
            .cast::<c_char>()
            .wrapping_add((*xlrec).prefix_size);
        let mut sep: *const c_char = c"".as_ptr();

        Assert!(*prefix.wrapping_add((*xlrec).prefix_size.wrapping_sub(1)) == b'\0' as c_char);

        appendStringInfo!(
            buf,
            "%s, prefix \"%s\"; payload (%zu bytes): ",
            if (*xlrec).transactional {
                c"transactional".as_ptr()
            } else {
                c"non-transactional".as_ptr()
            },
            prefix,
            (*xlrec).message_size
        );
        /* Write message payload as a series of hex bytes */
        /* (cnt is an int, converted to size_t for the comparison) */
        let mut cnt: c_int = 0;
        while (cnt as Size) < (*xlrec).message_size {
            appendStringInfo!(
                buf,
                "%s%02X",
                sep,
                *message.offset(cnt as isize) as c_uchar as c_uint
            );
            sep = c" ".as_ptr();
            cnt = cnt.wrapping_add(1);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalmsg_identify(info: uint8) -> *const c_char {
    if (info as c_int & !XLR_INFO_MASK) == XLOG_LOGICAL_MESSAGE {
        return c"MESSAGE".as_ptr();
    }

    null()
}
