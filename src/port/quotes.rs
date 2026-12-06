/*-------------------------------------------------------------------------
 *
 * quotes.rs
 *	  string quoting and escaping functions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/port/quotes.rs
 *
 * Ported from quotes.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(escape_single_quotes_ascii(_));

/*
 * Escape (by doubling) any single quotes or backslashes in given string
 *
 * Note: this is used to process postgresql.conf entries and to quote
 * string literals in pg_basebackup for writing the recovery configuration.
 * Since postgresql.conf strings are defined to treat backslashes as escapes,
 * we have to double backslashes here.
 *
 * Since this function is only used for parsing or creating configuration
 * files, we do not care about encoding considerations.
 *
 * Returns a malloced() string that it's the responsibility of the caller
 * to free.
 */
/*
 * len is the size_t of strlen() converted to int, and len * 2 + 1 is
 * computed in int and converted to the size_t of malloc(), as in the C.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn escape_single_quotes_ascii(src: *const c_char) -> *mut c_char {
    let len: c_int = strlen(src) as c_int;
    let mut i: c_int;
    let mut j: c_int;
    let result: *mut c_char =
        malloc(len.wrapping_mul(2).wrapping_add(1) as usize as _) as *mut c_char;

    if result.is_null() {
        return null_mut();
    }

    i = 0;
    j = 0;
    while i < len {
        if SQL_STR_DOUBLE(*src.offset(i as isize), true) {
            *result.offset(j as isize) = *src.offset(i as isize);
            j += 1;
        }
        *result.offset(j as isize) = *src.offset(i as isize);
        j += 1;
        i += 1;
    }
    *result.offset(j as isize) = b'\0' as c_char;
    result
}
