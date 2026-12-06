/*-------------------------------------------------------------------------
 *
 * rmgrdesc_utils.rs
 *	  Support functions for rmgrdesc routines
 *
 * Copyright (c) 2023-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/rmgrdesc/rmgrdesc_utils.rs
 *
 * Ported from rmgrdesc_utils.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};

use pg_sys::*;

pg_check_decl!(array_desc(_, _, _, _, _, _));
pg_check_decl!(offset_elem_desc(_, _, _));
pg_check_decl!(redirect_elem_desc(_, _, _));
pg_check_decl!(oid_elem_desc(_, _, _));

/*
 * Helper function to print an array, in the format described in the
 * README.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_desc(
    buf: StringInfo,
    array: *mut c_void,
    elem_size: usize,
    count: c_int,
    elem_desc: Option<unsafe extern "C" fn(buf: StringInfo, elem: *mut c_void, data: *mut c_void)>,
    data: *mut c_void,
) {
    if count == 0 {
        appendStringInfoString(buf, c" []".as_ptr());
        return;
    }
    appendStringInfoString(buf, c" [".as_ptr());
    let mut i: c_int = 0;
    while i < count {
        /* (char *) array + elem_size * i: the int is converted to size_t */
        elem_desc.unwrap_unchecked()(
            buf,
            array
                .cast::<c_char>()
                .wrapping_add(elem_size.wrapping_mul(i as usize))
                .cast::<c_void>(),
            data,
        );
        if i < count - 1 {
            appendStringInfoString(buf, c", ".as_ptr());
        }
        i += 1;
    }
    appendStringInfoChar(buf, b']' as c_char);
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn offset_elem_desc(buf: StringInfo, offset: *mut c_void, data: *mut c_void) {
    appendStringInfo!(buf, "%u", *offset.cast::<OffsetNumber>() as c_uint);
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn redirect_elem_desc(
    buf: StringInfo,
    offset: *mut c_void,
    data: *mut c_void,
) {
    let new_offset: *mut OffsetNumber = offset.cast::<OffsetNumber>();

    appendStringInfo!(
        buf,
        "%u->%u",
        *new_offset.offset(0) as c_uint,
        *new_offset.offset(1) as c_uint
    );
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn oid_elem_desc(buf: StringInfo, relid: *mut c_void, data: *mut c_void) {
    appendStringInfo!(buf, "%u", *relid.cast::<Oid>());
}
