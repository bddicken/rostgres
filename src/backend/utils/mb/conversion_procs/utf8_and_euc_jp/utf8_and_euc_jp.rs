/*-------------------------------------------------------------------------
 *
 *	  EUC_JP <--> UTF8
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/utf8_and_euc_jp/utf8_and_euc_jp.rs
 *
 * Ported from utf8_and_euc_jp.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uchar};
use core::ptr::null;

use pg_sys::*;

/* #include "../../Unicode/euc_jp_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/euc_jp_to_utf8.rs"));
/* #include "../../Unicode/utf8_to_euc_jp.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_euc_jp.rs"));

PG_MODULE_MAGIC_EXT!(
    .name = c"utf8_and_euc_jp",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(euc_jp_to_utf8);
PG_FUNCTION_INFO_V1!(utf8_to_euc_jp);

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
pub unsafe extern "C" fn euc_jp_to_utf8(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_EUC_JP as c_int, PG_UTF8 as c_int);

    converted = LocalToUtf(
        src,
        len,
        dest,
        &raw const euc_jp_to_unicode_tree.0,
        null(),
        0,
        None,
        PG_EUC_JP as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_euc_jp(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_UTF8 as c_int, PG_EUC_JP as c_int);

    converted = UtfToLocal(
        src,
        len,
        dest,
        &raw const euc_jp_from_unicode_tree.0,
        null(),
        0,
        None,
        PG_EUC_JP as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}
