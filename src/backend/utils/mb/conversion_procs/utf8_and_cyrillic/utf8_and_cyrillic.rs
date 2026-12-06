/*-------------------------------------------------------------------------
 *
 *	  UTF8 and Cyrillic
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/utf8_and_cyrillic/utf8_and_cyrillic.rs
 *
 * Ported from utf8_and_cyrillic.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uchar};
use core::ptr::null;

use pg_sys::*;

/* #include "../../Unicode/utf8_to_koi8r.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_koi8r.rs"));
/* #include "../../Unicode/koi8r_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/koi8r_to_utf8.rs"));
/* #include "../../Unicode/utf8_to_koi8u.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_koi8u.rs"));
/* #include "../../Unicode/koi8u_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/koi8u_to_utf8.rs"));

PG_MODULE_MAGIC_EXT!(
    .name = c"utf8_and_cyrillic",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(utf8_to_koi8r);
PG_FUNCTION_INFO_V1!(koi8r_to_utf8);

PG_FUNCTION_INFO_V1!(utf8_to_koi8u);
PG_FUNCTION_INFO_V1!(koi8u_to_utf8);

/* ----------
 * conv_proc(
 *		INTEGER,	-- source encoding id
 *		INTEGER,	-- destination encoding id
 *		CSTRING,	-- source string (null terminated C string)
 *		CSTRING,	-- destination string (null terminated C string)
 *		INTEGER,	-- source string length
 *		BOOL		-- if true, don't throw an error if conversion fails
 * ) returns INTEGER;
 *
 * Returns the number of bytes successfully converted.
 * ----------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_koi8r(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_UTF8 as c_int, PG_KOI8R as c_int);

    converted = UtfToLocal(
        src,
        len,
        dest,
        &raw const koi8r_from_unicode_tree.0,
        null(),
        0,
        None,
        PG_KOI8R as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn koi8r_to_utf8(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_KOI8R as c_int, PG_UTF8 as c_int);

    converted = LocalToUtf(
        src,
        len,
        dest,
        &raw const koi8r_to_unicode_tree.0,
        null(),
        0,
        None,
        PG_KOI8R as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_koi8u(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_UTF8 as c_int, PG_KOI8U as c_int);

    converted = UtfToLocal(
        src,
        len,
        dest,
        &raw const koi8u_from_unicode_tree.0,
        null(),
        0,
        None,
        PG_KOI8U as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn koi8u_to_utf8(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_KOI8U as c_int, PG_UTF8 as c_int);

    converted = LocalToUtf(
        src,
        len,
        dest,
        &raw const koi8u_to_unicode_tree.0,
        null(),
        0,
        None,
        PG_KOI8U as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}
