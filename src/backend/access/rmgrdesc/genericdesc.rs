/*-------------------------------------------------------------------------
 *
 * genericdesc.rs
 *	  rmgr descriptor routines for access/transam/generic_xlog.c
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/rmgrdesc/genericdesc.rs
 *
 * Ported from genericdesc.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_uint, c_void};
use core::mem::size_of;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(generic_desc(_, _));
pg_check_decl!(generic_identify(_));

/*
 * Description of generic xlog record: write page regions that this record
 * overrides.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generic_desc(buf: StringInfo, record: *mut XLogReaderState) {
    let mut ptr: *const c_char = XLogRecGetData(record);
    let end: *const c_char = ptr.wrapping_add(XLogRecGetDataLen(record) as usize);

    while ptr < end {
        /* uninitialized in the C; filled by the memcpys */
        let mut offset: OffsetNumber = 0;
        let mut length: OffsetNumber = 0;

        memcpy(
            &raw mut offset as *mut c_void,
            ptr as *const c_void,
            size_of::<OffsetNumber>(),
        );
        ptr = ptr.wrapping_add(size_of::<OffsetNumber>());
        memcpy(
            &raw mut length as *mut c_void,
            ptr as *const c_void,
            size_of::<OffsetNumber>(),
        );
        ptr = ptr.wrapping_add(size_of::<OffsetNumber>());
        ptr = ptr.wrapping_add(length as usize);

        if ptr < end {
            appendStringInfo!(
                buf,
                "offset %u, length %u; ",
                offset as c_uint,
                length as c_uint
            );
        } else {
            appendStringInfo!(
                buf,
                "offset %u, length %u",
                offset as c_uint,
                length as c_uint
            );
        }
    }
}

/*
 * Identification of generic xlog record: we don't distinguish any subtypes
 * inside generic xlog records.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn generic_identify(info: uint8) -> *const c_char {
    c"Generic".as_ptr()
}
