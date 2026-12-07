/*-------------------------------------------------------------------------
 *
 * string.rs
 *		string handling helpers
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/string.rs
 *
 * Ported from string.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_long, c_uchar, c_uint};
use core::ptr::null_mut;

use pg_sys::libc::{ERANGE, INT_MAX, INT_MIN, errno, strcmp, strlen, strtol};
use pg_sys::*;

pg_check_decl!(pg_str_endswith(_, _));
pg_check_decl!(strtoint(_, _, _));
pg_check_decl!(pg_clean_ascii(_, _));
pg_check_decl!(pg_is_ascii(_));
pg_check_decl!(pg_strip_crlf(_));

/*
 * Returns whether the string `str' has the postfix `end'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_str_endswith(mut str: *const c_char, end: *const c_char) -> bool {
    let slen: usize = strlen(str);
    let elen: usize = strlen(end);

    /* can't be a postfix if longer */
    if elen > slen {
        return false;
    }

    /* compare the end of the strings */
    str = str.add(slen - elen);
    strcmp(str, end) == 0
}

/*
 * strtoint --- just like strtol, but returns int not long
 *
 * The result is clamped to INT_MIN..INT_MAX, not LONG_MIN..LONG_MAX,
 * but otherwise this has the same behavior as strtol.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoint(
    str: *const c_char,
    endptr: *mut *mut c_char,
    base: c_int,
) -> c_int {
    let mut val: c_long;

    val = strtol(str, endptr, base);
    if val != val as c_int as c_long {
        val = if val < 0 {
            INT_MIN as c_long
        } else {
            INT_MAX as c_long
        };
        *errno() = ERANGE;
    }
    val as c_int
}

/*
 * pg_clean_ascii -- Replace any non-ASCII chars with a "\xXX" string
 *
 * Makes a newly allocated copy of the string passed in, which must be
 * '\0'-terminated. In the backend, additional alloc_flags may be provided and
 * will be passed as-is to palloc_extended(); in the frontend, alloc_flags is
 * ignored and the copy is malloc'd.
 *
 * This function exists specifically to deal with filtering out
 * non-ASCII characters in a few places where the client can provide an almost
 * arbitrary string (and it isn't checked to ensure it's a valid username or
 * database name or similar) and we don't want to have control characters or other
 * things ending up in the log file where server admins might end up with a
 * messed up terminal when looking at them.
 *
 * In general, this function should NOT be used- instead, consider how to handle
 * the string without needing to filter out the non-ASCII characters.
 *
 * Ultimately, we'd like to improve the situation to not require replacing all
 * non-ASCII but perform more intelligent filtering which would allow UTF or
 * similar, but it's unclear exactly what we should allow, so stick to ASCII only
 * for now.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_clean_ascii(str: *const c_char, alloc_flags: c_int) -> *mut c_char {
    let dstlen: usize;
    let dst: *mut c_char;
    let mut p: *const c_char;
    let mut i: usize = 0;

    /* Worst case, each byte can become four bytes, plus a null terminator. */
    dstlen = strlen(str).wrapping_mul(4).wrapping_add(1);

    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    dst = palloc_extended(dstlen, alloc_flags) as *mut c_char;

    if dst.is_null() {
        return null_mut();
    }

    p = str;
    while *p != b'\0' as c_char {
        /* Only allow clean ASCII chars in the string */
        if (*p as c_int) < 32 || (*p as c_int) > 126 {
            Assert!(i < (dstlen - 3));
            snprintf!(dst.add(i), dstlen - i, "\\x%02x", *p as c_uchar as c_uint);
            i += 4;
        } else {
            Assert!(i < dstlen);
            *dst.add(i) = *p;
            i += 1;
        }
        p = p.add(1);
    }

    Assert!(i < dstlen);
    *dst.add(i) = b'\0' as c_char;
    dst
}

/*
 * pg_is_ascii -- Check if string is made only of ASCII characters
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_is_ascii(mut str: *const c_char) -> bool {
    while *str != 0 {
        if IS_HIGHBIT_SET(*str) != 0 {
            return false;
        }
        str = str.add(1);
    }
    true
}

/*
 * pg_strip_crlf -- Remove any trailing newline and carriage return
 *
 * Removes any trailing newline and carriage return characters (\r on
 * Windows) in the input string, zero-terminating it.
 *
 * The passed in string must be zero-terminated.  This function returns
 * the new length of the string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_strip_crlf(str: *mut c_char) -> c_int {
    let mut len: c_int = strlen(str) as c_int;

    while len > 0
        && (*str.offset((len - 1) as isize) == b'\n' as c_char
            || *str.offset((len - 1) as isize) == b'\r' as c_char)
    {
        len -= 1;
        *str.offset(len as isize) = b'\0' as c_char;
    }

    len
}
