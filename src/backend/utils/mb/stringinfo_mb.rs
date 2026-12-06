/*-------------------------------------------------------------------------
 *
 * stringinfo_mb.rs
 *		Multibyte encoding-aware additional StringInfo facilities
 *
 * This is separate from common/stringinfo.c so that frontend users
 * of that file need not pull in unnecessary multibyte-encoding support
 * code.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/stringinfo_mb.rs
 *
 * Ported from stringinfo_mb.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The C includes postgres.h, mb/pg_wchar.h and mb/stringinfo_mb.h here;
 * their declarations and twins come from pg_sys.
 */

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{strchr, strlen};
use pg_sys::*;

pg_check_decl!(appendStringInfoStringQuoted(_, _, _));

/*
 * appendStringInfoStringQuoted
 *
 * Append up to maxlen bytes from s to str, or the whole input string if
 * maxlen < 0, adding single quotes around it and doubling all single quotes.
 * Add an ellipsis if the copy is incomplete.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn appendStringInfoStringQuoted(
    str: StringInfo,
    s: *const c_char,
    maxlen: c_int,
) {
    let mut copy: *mut c_char = null_mut();
    let mut chunk_search_start: *const c_char;
    let mut chunk_copy_start: *const c_char;
    let mut chunk_end: *const c_char;
    let slen: c_int;
    let ellipsis: bool;

    Assert!(!str.is_null());

    /* the size_t is narrowed to int */
    slen = strlen(s) as c_int;
    if maxlen >= 0 && maxlen < slen {
        let finallen: c_int = pg_mbcliplen(s, slen, maxlen);

        copy = pnstrdup(s, finallen as Size);
        chunk_search_start = copy;
        chunk_copy_start = copy;

        ellipsis = true;
    } else {
        chunk_search_start = s;
        chunk_copy_start = s;

        ellipsis = false;
    }

    appendStringInfoCharMacro(str, b'\'' as c_char);

    loop {
        chunk_end = strchr(chunk_search_start, b'\'' as c_int);
        if chunk_end.is_null() {
            break;
        }
        /* copy including the found delimiting ' */
        /*
         * chunk_end - chunk_copy_start + 1 is a ptrdiff_t, within the string
         * plus one, narrowed to the int parameter.
         */
        appendBinaryStringInfoNT(
            str,
            chunk_copy_start.cast::<c_void>(),
            (chunk_end.offset_from(chunk_copy_start) + 1) as c_int,
        );

        /* in order to double it, include this ' into the next chunk as well */
        chunk_copy_start = chunk_end;
        chunk_search_start = chunk_end.offset(1);
    }

    /* copy the last chunk and terminate */
    if ellipsis {
        appendStringInfo!(str, "%s...'", chunk_copy_start);
    } else {
        appendStringInfo!(str, "%s'", chunk_copy_start);
    }

    if !copy.is_null() {
        pfree(copy.cast::<c_void>());
    }
}
