/*-------------------------------------------------------------------------
 *
 *	  SHIFT_JIS_2004 <--> UTF8
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/utf8_and_sjis2004/utf8_and_sjis2004.rs
 *
 * Ported from utf8_and_sjis2004.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uchar};

use pg_sys::*;

/* #include "../../Unicode/shift_jis_2004_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/shift_jis_2004_to_utf8.rs"));
/* #include "../../Unicode/utf8_to_shift_jis_2004.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_shift_jis_2004.rs"));

PG_MODULE_MAGIC_EXT!(
    .name = c"utf8_and_sjis2004",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(shift_jis_2004_to_utf8);
PG_FUNCTION_INFO_V1!(utf8_to_shift_jis_2004);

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
pub unsafe extern "C" fn shift_jis_2004_to_utf8(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_SHIFT_JIS_2004 as c_int, PG_UTF8 as c_int);

    converted = LocalToUtf(
        src,
        len,
        dest,
        &raw const shift_jis_2004_to_unicode_tree.0,
        LUmapSHIFT_JIS_2004_combined.as_ptr(),
        /* lengthof(LUmapSHIFT_JIS_2004_combined) */
        LUmapSHIFT_JIS_2004_combined.len() as c_int,
        None,
        PG_SHIFT_JIS_2004 as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_shift_jis_2004(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_UTF8 as c_int, PG_SHIFT_JIS_2004 as c_int);

    converted = UtfToLocal(
        src,
        len,
        dest,
        &raw const shift_jis_2004_from_unicode_tree.0,
        ULmapSHIFT_JIS_2004_combined.as_ptr(),
        /* lengthof(ULmapSHIFT_JIS_2004_combined) */
        ULmapSHIFT_JIS_2004_combined.len() as c_int,
        None,
        PG_SHIFT_JIS_2004 as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}
