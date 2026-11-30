/*-------------------------------------------------------------------------
 *
 * quote.rs
 *	  Functions for quoting identifiers and literals
 *
 * Portions Copyright (c) 2000-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/quote.rs
 *
 * Ported from quote.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(quote_ident(_));
pg_check_decl!(quote_literal(_));
pg_check_decl!(quote_literal_cstr(_));
pg_check_decl!(quote_nullable(_));

/*
 * quote_ident -
 *	  returns a properly quoted identifier
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quote_ident(fcinfo: FunctionCallInfo) -> Datum {
    let t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let qstr: *const c_char;
    let str: *mut c_char;

    str = text_to_cstring(t);
    qstr = quote_identifier(str);
    PointerGetDatum(cstring_to_text(qstr))
}

/*
 * quote_literal_internal -
 *	  helper function for quote_literal and quote_literal_cstr
 *
 * NOTE: This must produce output that will work in old servers with
 * standard_conforming_strings = off.  It's used for example by
 * dblink, which may send the result to another server.
 */
unsafe fn quote_literal_internal(
    mut dst: *mut c_char,
    mut src: *const c_char,
    mut len: usize,
) -> usize {
    let mut s: *const c_char;
    let savedst: *mut c_char = dst;

    s = src;
    while s < src.add(len) {
        if *s == b'\\' as c_char {
            *dst = ESCAPE_STRING_SYNTAX as c_char;
            dst = dst.add(1);
            break;
        }
        s = s.add(1);
    }

    *dst = b'\'' as c_char;
    dst = dst.add(1);
    /* while (len-- > 0); len is not used after the loop */
    while len > 0 {
        len -= 1;
        if SQL_STR_DOUBLE(*src, true) {
            *dst = *src;
            dst = dst.add(1);
        }
        *dst = *src;
        dst = dst.add(1);
        src = src.add(1);
    }
    *dst = b'\'' as c_char;
    dst = dst.add(1);

    dst.offset_from(savedst) as usize
}

/*
 * quote_literal -
 *	  returns a properly quoted literal
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quote_literal(fcinfo: FunctionCallInfo) -> Datum {
    let t: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let result: *mut text;
    let cp1: *mut c_char;
    let cp2: *mut c_char;
    let len: c_int;

    len = VARSIZE_ANY_EXHDR(t) as c_int;
    /* We make a worst-case result area; wasting a little space is OK */
    /*
     * The size is computed in int, as in C, and may wrap for inputs near
     * 1GB; palloc then rejects the request with the same message.
     */
    result =
        palloc(len.wrapping_mul(2).wrapping_add(3).wrapping_add(VARHDRSZ) as Size) as *mut text;

    cp1 = VARDATA_ANY(t);
    cp2 = VARDATA(result);

    SET_VARSIZE(
        result,
        (VARHDRSZ as Size).wrapping_add(quote_literal_internal(cp2, cp1, len as usize)),
    );

    PointerGetDatum(result)
}

/*
 * quote_literal_cstr -
 *	  returns a properly quoted literal
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quote_literal_cstr(rawstr: *const c_char) -> *mut c_char {
    let result: *mut c_char;
    let len: c_int;
    let newlen: c_int;

    len = strlen(rawstr) as c_int;
    /* We make a worst-case result area; wasting a little space is OK */
    result = palloc(
        len.wrapping_mul(2) /* doubling for every character if each one is
                             * a quote */
            .wrapping_add(3) /* two outer quotes + possibly 'E' if needed */
            .wrapping_add(1) /* null terminator */ as Size,
    ) as *mut c_char;

    newlen = quote_literal_internal(result, rawstr, len as usize) as c_int;
    *result.offset(newlen as isize) = b'\0' as c_char;

    result
}

/*
 * quote_nullable -
 *	  Returns a properly quoted literal, with null values returned
 *	  as the text string 'NULL'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quote_nullable(fcinfo: FunctionCallInfo) -> Datum {
    if PG_ARGISNULL(fcinfo, 0) {
        PointerGetDatum(cstring_to_text(c"NULL".as_ptr()))
    } else {
        DirectFunctionCall1(quote_literal, PG_GETARG_DATUM(fcinfo, 0))
    }
}
