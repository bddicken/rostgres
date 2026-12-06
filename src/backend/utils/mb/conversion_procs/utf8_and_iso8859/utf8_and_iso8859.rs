/*-------------------------------------------------------------------------
 *
 *	  ISO 8859 2-16 <--> UTF8
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/utf8_and_iso8859/utf8_and_iso8859.rs
 *
 * Ported from utf8_and_iso8859.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uchar};
use core::ptr::null;

use pg_sys::*;

/* #include "../../Unicode/iso8859_10_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_10_to_utf8.rs"));
/* #include "../../Unicode/iso8859_13_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_13_to_utf8.rs"));
/* #include "../../Unicode/iso8859_14_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_14_to_utf8.rs"));
/* #include "../../Unicode/iso8859_15_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_15_to_utf8.rs"));
/* #include "../../Unicode/iso8859_2_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_2_to_utf8.rs"));
/* #include "../../Unicode/iso8859_3_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_3_to_utf8.rs"));
/* #include "../../Unicode/iso8859_4_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_4_to_utf8.rs"));
/* #include "../../Unicode/iso8859_5_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_5_to_utf8.rs"));
/* #include "../../Unicode/iso8859_6_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_6_to_utf8.rs"));
/* #include "../../Unicode/iso8859_7_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_7_to_utf8.rs"));
/* #include "../../Unicode/iso8859_8_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_8_to_utf8.rs"));
/* #include "../../Unicode/iso8859_9_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_9_to_utf8.rs"));
/* #include "../../Unicode/utf8_to_iso8859_10.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_10.rs"));
/* #include "../../Unicode/utf8_to_iso8859_13.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_13.rs"));
/* #include "../../Unicode/utf8_to_iso8859_14.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_14.rs"));
/* #include "../../Unicode/utf8_to_iso8859_15.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_15.rs"));
/* #include "../../Unicode/utf8_to_iso8859_16.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_16.rs"));
/* #include "../../Unicode/utf8_to_iso8859_2.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_2.rs"));
/* #include "../../Unicode/utf8_to_iso8859_3.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_3.rs"));
/* #include "../../Unicode/utf8_to_iso8859_4.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_4.rs"));
/* #include "../../Unicode/utf8_to_iso8859_5.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_5.rs"));
/* #include "../../Unicode/utf8_to_iso8859_6.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_6.rs"));
/* #include "../../Unicode/utf8_to_iso8859_7.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_7.rs"));
/* #include "../../Unicode/utf8_to_iso8859_8.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_8.rs"));
/* #include "../../Unicode/utf8_to_iso8859_9.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_iso8859_9.rs"));
/* #include "../../Unicode/iso8859_16_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/iso8859_16_to_utf8.rs"));

PG_MODULE_MAGIC_EXT!(
    .name = c"utf8_and_iso8859",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(iso8859_to_utf8);
PG_FUNCTION_INFO_V1!(utf8_to_iso8859);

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

static maps: StaticConst<[pg_conv_map; 13]> = StaticConst([
    /* ISO-8859-2 Latin 2 */
    pg_conv_map {
        encoding: PG_LATIN2,
        map1: &raw const iso8859_2_to_unicode_tree.0,
        map2: &raw const iso8859_2_from_unicode_tree.0,
    },
    /* ISO-8859-3 Latin 3 */
    pg_conv_map {
        encoding: PG_LATIN3,
        map1: &raw const iso8859_3_to_unicode_tree.0,
        map2: &raw const iso8859_3_from_unicode_tree.0,
    },
    /* ISO-8859-4 Latin 4 */
    pg_conv_map {
        encoding: PG_LATIN4,
        map1: &raw const iso8859_4_to_unicode_tree.0,
        map2: &raw const iso8859_4_from_unicode_tree.0,
    },
    /* ISO-8859-9 Latin 5 */
    pg_conv_map {
        encoding: PG_LATIN5,
        map1: &raw const iso8859_9_to_unicode_tree.0,
        map2: &raw const iso8859_9_from_unicode_tree.0,
    },
    /* ISO-8859-10 Latin 6 */
    pg_conv_map {
        encoding: PG_LATIN6,
        map1: &raw const iso8859_10_to_unicode_tree.0,
        map2: &raw const iso8859_10_from_unicode_tree.0,
    },
    /* ISO-8859-13 Latin 7 */
    pg_conv_map {
        encoding: PG_LATIN7,
        map1: &raw const iso8859_13_to_unicode_tree.0,
        map2: &raw const iso8859_13_from_unicode_tree.0,
    },
    /* ISO-8859-14 Latin 8 */
    pg_conv_map {
        encoding: PG_LATIN8,
        map1: &raw const iso8859_14_to_unicode_tree.0,
        map2: &raw const iso8859_14_from_unicode_tree.0,
    },
    /* ISO-8859-15 Latin 9 */
    pg_conv_map {
        encoding: PG_LATIN9,
        map1: &raw const iso8859_15_to_unicode_tree.0,
        map2: &raw const iso8859_15_from_unicode_tree.0,
    },
    /* ISO-8859-16 Latin 10 */
    pg_conv_map {
        encoding: PG_LATIN10,
        map1: &raw const iso8859_16_to_unicode_tree.0,
        map2: &raw const iso8859_16_from_unicode_tree.0,
    },
    /* ISO-8859-5 */
    pg_conv_map {
        encoding: PG_ISO_8859_5,
        map1: &raw const iso8859_5_to_unicode_tree.0,
        map2: &raw const iso8859_5_from_unicode_tree.0,
    },
    /* ISO-8859-6 */
    pg_conv_map {
        encoding: PG_ISO_8859_6,
        map1: &raw const iso8859_6_to_unicode_tree.0,
        map2: &raw const iso8859_6_from_unicode_tree.0,
    },
    /* ISO-8859-7 */
    pg_conv_map {
        encoding: PG_ISO_8859_7,
        map1: &raw const iso8859_7_to_unicode_tree.0,
        map2: &raw const iso8859_7_from_unicode_tree.0,
    },
    /* ISO-8859-8 */
    pg_conv_map {
        encoding: PG_ISO_8859_8,
        map1: &raw const iso8859_8_to_unicode_tree.0,
        map2: &raw const iso8859_8_from_unicode_tree.0,
    },
]);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn iso8859_to_utf8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(iso8859_to_utf8);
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
        errmsg!(
            "unexpected encoding ID %d for ISO 8859 character sets",
            encoding
        )
    );

    #[allow(unreachable_code)]
    return Int32GetDatum(0);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_iso8859(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(utf8_to_iso8859);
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
        errmsg!(
            "unexpected encoding ID %d for ISO 8859 character sets",
            encoding
        )
    );

    #[allow(unreachable_code)]
    return Int32GetDatum(0);
}
