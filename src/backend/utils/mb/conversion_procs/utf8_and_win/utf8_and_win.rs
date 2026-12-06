/*-------------------------------------------------------------------------
 *
 *	  WIN <--> UTF8
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/utf8_and_win/utf8_and_win.rs
 *
 * Ported from utf8_and_win.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uchar};
use core::ptr::null;

use pg_sys::*;

/* #include "../../Unicode/utf8_to_win1250.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1250.rs"));
/* #include "../../Unicode/utf8_to_win1251.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1251.rs"));
/* #include "../../Unicode/utf8_to_win1252.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1252.rs"));
/* #include "../../Unicode/utf8_to_win1253.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1253.rs"));
/* #include "../../Unicode/utf8_to_win1254.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1254.rs"));
/* #include "../../Unicode/utf8_to_win1255.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1255.rs"));
/* #include "../../Unicode/utf8_to_win1256.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1256.rs"));
/* #include "../../Unicode/utf8_to_win1257.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1257.rs"));
/* #include "../../Unicode/utf8_to_win1258.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win1258.rs"));
/* #include "../../Unicode/utf8_to_win866.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win866.rs"));
/* #include "../../Unicode/utf8_to_win874.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_win874.rs"));
/* #include "../../Unicode/win1250_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1250_to_utf8.rs"));
/* #include "../../Unicode/win1251_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1251_to_utf8.rs"));
/* #include "../../Unicode/win1252_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1252_to_utf8.rs"));
/* #include "../../Unicode/win1253_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1253_to_utf8.rs"));
/* #include "../../Unicode/win1254_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1254_to_utf8.rs"));
/* #include "../../Unicode/win1255_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1255_to_utf8.rs"));
/* #include "../../Unicode/win1256_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1256_to_utf8.rs"));
/* #include "../../Unicode/win1257_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1257_to_utf8.rs"));
/* #include "../../Unicode/win866_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win866_to_utf8.rs"));
/* #include "../../Unicode/win874_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win874_to_utf8.rs"));
/* #include "../../Unicode/win1258_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/win1258_to_utf8.rs"));

PG_MODULE_MAGIC_EXT!(
    .name = c"utf8_and_win",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(win_to_utf8);
PG_FUNCTION_INFO_V1!(utf8_to_win);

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

#[repr(C)]
struct pg_conv_map {
    encoding: pg_enc,
    map1: *const pg_mb_radix_tree, /* to UTF8 map name */
    map2: *const pg_mb_radix_tree, /* from UTF8 map name */
}

static maps: StaticConst<[pg_conv_map; 11]> = StaticConst([
    pg_conv_map {
        encoding: PG_WIN866,
        map1: &raw const win866_to_unicode_tree.0,
        map2: &raw const win866_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN874,
        map1: &raw const win874_to_unicode_tree.0,
        map2: &raw const win874_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1250,
        map1: &raw const win1250_to_unicode_tree.0,
        map2: &raw const win1250_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1251,
        map1: &raw const win1251_to_unicode_tree.0,
        map2: &raw const win1251_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1252,
        map1: &raw const win1252_to_unicode_tree.0,
        map2: &raw const win1252_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1253,
        map1: &raw const win1253_to_unicode_tree.0,
        map2: &raw const win1253_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1254,
        map1: &raw const win1254_to_unicode_tree.0,
        map2: &raw const win1254_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1255,
        map1: &raw const win1255_to_unicode_tree.0,
        map2: &raw const win1255_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1256,
        map1: &raw const win1256_to_unicode_tree.0,
        map2: &raw const win1256_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1257,
        map1: &raw const win1257_to_unicode_tree.0,
        map2: &raw const win1257_from_unicode_tree.0,
    },
    pg_conv_map {
        encoding: PG_WIN1258,
        map1: &raw const win1258_to_unicode_tree.0,
        map2: &raw const win1258_from_unicode_tree.0,
    },
]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn win_to_utf8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(win_to_utf8);
    let encoding: c_int = PG_GETARG_INT32(fcinfo, 0);
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let mut i: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, -1, PG_UTF8 as c_int);

    i = 0;
    /* i is converted to size_t, the type of lengthof(maps) */
    while (i as usize) < maps.0.len() {
        /* the int is converted to pg_enc, an unsigned int */
        if encoding as pg_enc == (*maps.0.as_ptr().offset(i as isize)).encoding {
            let converted: c_int;

            converted = LocalToUtf(
                src,
                len,
                dest,
                (*maps.0.as_ptr().offset(i as isize)).map1,
                null(),
                0,
                None,
                encoding,
                noError,
            );
            return Int32GetDatum(converted);
        }
        i += 1;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_INTERNAL_ERROR),
        errmsg!("unexpected encoding ID %d for WIN character sets", encoding)
    );

    #[allow(unreachable_code)]
    return Int32GetDatum(0);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_win(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(utf8_to_win);
    let encoding: c_int = PG_GETARG_INT32(fcinfo, 1);
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let mut i: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_UTF8 as c_int, -1);

    i = 0;
    /* i is converted to size_t, the type of lengthof(maps) */
    while (i as usize) < maps.0.len() {
        /* the int is converted to pg_enc, an unsigned int */
        if encoding as pg_enc == (*maps.0.as_ptr().offset(i as isize)).encoding {
            let converted: c_int;

            converted = UtfToLocal(
                src,
                len,
                dest,
                (*maps.0.as_ptr().offset(i as isize)).map2,
                null(),
                0,
                None,
                encoding,
                noError,
            );
            return Int32GetDatum(converted);
        }
        i += 1;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_INTERNAL_ERROR),
        errmsg!("unexpected encoding ID %d for WIN character sets", encoding)
    );

    #[allow(unreachable_code)]
    return Int32GetDatum(0);
}
