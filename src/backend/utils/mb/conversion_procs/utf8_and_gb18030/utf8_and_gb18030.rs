/*-------------------------------------------------------------------------
 *
 *	  GB18030 <--> UTF8
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/utf8_and_gb18030/utf8_and_gb18030.rs
 *
 * Ported from utf8_and_gb18030.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uchar};
use core::ptr::null;

use pg_sys::*;

/* #include "../../Unicode/gb18030_to_utf8.map" */
include!(concat!(env!("OUT_DIR"), "/gb18030_to_utf8.rs"));
/* #include "../../Unicode/utf8_to_gb18030.map" */
include!(concat!(env!("OUT_DIR"), "/utf8_to_gb18030.rs"));

PG_MODULE_MAGIC_EXT!(
    .name = c"utf8_and_gb18030",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(gb18030_to_utf8);
PG_FUNCTION_INFO_V1!(utf8_to_gb18030);

/*
 * Convert 4-byte GB18030 characters to and from a linear code space
 *
 * The first and third bytes can range from 0x81 to 0xfe (126 values),
 * while the second and fourth bytes can range from 0x30 to 0x39 (10 values).
 *
 * All the arithmetic is in uint32, which wraps in C as wrapping_* does.
 */
#[inline(always)]
fn gb_linear(gb: uint32) -> uint32 {
    let b0: uint32 = (gb & 0xff000000) >> 24;
    let b1: uint32 = (gb & 0x00ff0000) >> 16;
    let b2: uint32 = (gb & 0x0000ff00) >> 8;
    let b3: uint32 = gb & 0x000000ff;

    b0.wrapping_mul(12600)
        .wrapping_add(b1.wrapping_mul(1260))
        .wrapping_add(b2.wrapping_mul(10))
        .wrapping_add(b3)
        .wrapping_sub(0x81 * 12600 + 0x30 * 1260 + 0x81 * 10 + 0x30)
}

#[inline(always)]
fn gb_unlinear(lin: uint32) -> uint32 {
    let r0: uint32 = 0x81 + lin / 12600;
    let r1: uint32 = 0x30 + (lin / 1260) % 10;
    let r2: uint32 = 0x81 + (lin / 10) % 126;
    let r3: uint32 = 0x30 + lin % 10;

    /* the bits of r0 above the low byte are shifted out, as in C */
    (r0 << 24) | (r1 << 16) | (r2 << 8) | r3
}

/*
 * Convert word-formatted UTF8 to and from Unicode code points
 *
 * Probably this should be somewhere else ...
 */
#[inline(always)]
fn unicode_to_utf8word(c: uint32) -> uint32 {
    let mut word: uint32;

    if c <= 0x7F {
        word = c;
    } else if c <= 0x7FF {
        word = (0xC0 | ((c >> 6) & 0x1F)) << 8;
        word |= 0x80 | (c & 0x3F);
    } else if c <= 0xFFFF {
        word = (0xE0 | ((c >> 12) & 0x0F)) << 16;
        word |= (0x80 | ((c >> 6) & 0x3F)) << 8;
        word |= 0x80 | (c & 0x3F);
    } else {
        word = (0xF0 | ((c >> 18) & 0x07)) << 24;
        word |= (0x80 | ((c >> 12) & 0x3F)) << 16;
        word |= (0x80 | ((c >> 6) & 0x3F)) << 8;
        word |= 0x80 | (c & 0x3F);
    }

    word
}

#[inline(always)]
fn utf8word_to_unicode(c: uint32) -> uint32 {
    let mut ucs: uint32;

    if c <= 0x7F {
        ucs = c;
    } else if c <= 0xFFFF {
        ucs = ((c >> 8) & 0x1F) << 6;
        ucs |= c & 0x3F;
    } else if c <= 0xFFFFFF {
        ucs = ((c >> 16) & 0x0F) << 12;
        ucs |= ((c >> 8) & 0x3F) << 6;
        ucs |= c & 0x3F;
    } else {
        ucs = ((c >> 24) & 0x07) << 18;
        ucs |= ((c >> 16) & 0x3F) << 12;
        ucs |= ((c >> 8) & 0x3F) << 6;
        ucs |= c & 0x3F;
    }

    ucs
}

/*
 * Perform mapping of GB18030 ranges to UTF8
 *
 * General description, and the range we need to convert for U+10000 and up:
 * https://htmlpreview.github.io/?https://github.com/unicode-org/icu-data/blob/main/charset/source/gb18030/gb18030.html
 *
 * Ranges up to U+FFFF:
 * https://github.com/unicode-org/icu-data/blob/main/charset/source/gb18030/ranges.txt
 *
 * All are ranges of 4-byte GB18030 codes.
 */
/* Passed to LocalToUtf as its conv_func: hence the C ABI. */
unsafe extern "C" fn conv_18030_to_utf8(code: uint32) -> uint32 {
    /*
     * #define conv18030(minunicode, mincode, maxcode) \
     *	if (code >= mincode && code <= maxcode) \
     *		return unicode_to_utf8word(gb_linear(code) - gb_linear(mincode) + minunicode)
     */
    macro_rules! conv18030 {
        ($minunicode:expr, $mincode:expr, $maxcode:expr) => {
            if code >= $mincode && code <= $maxcode {
                return unicode_to_utf8word(
                    gb_linear(code)
                        .wrapping_sub(gb_linear($mincode))
                        .wrapping_add($minunicode),
                );
            }
        };
    }

    conv18030!(0x0452, 0x8130D330, 0x8136A531);
    conv18030!(0x2643, 0x8137A839, 0x8138FD38);
    conv18030!(0x361B, 0x8230A633, 0x8230F237);
    conv18030!(0x3CE1, 0x8231D438, 0x8232AF32);
    conv18030!(0x4160, 0x8232C937, 0x8232F837);
    conv18030!(0x44D7, 0x8233A339, 0x8233C931);
    conv18030!(0x478E, 0x8233E838, 0x82349638);
    conv18030!(0x49B8, 0x8234A131, 0x8234E733);
    conv18030!(0x9FA6, 0x82358F33, 0x8336C738);
    conv18030!(0xE865, 0x8336D030, 0x84308534);
    conv18030!(0xFA2A, 0x84309C38, 0x84318537);
    conv18030!(0xFFE6, 0x8431A234, 0x8431A439);
    conv18030!(0x10000, 0x90308130, 0xE3329A35);
    /* No mapping exists */
    0
}

/*
 * Perform mapping of UTF8 ranges to GB18030
 */
/* Passed to UtfToLocal as its conv_func: hence the C ABI. */
unsafe extern "C" fn conv_utf8_to_18030(code: uint32) -> uint32 {
    let ucs: uint32 = utf8word_to_unicode(code);

    /*
     * #define convutf8(minunicode, maxunicode, mincode) \
     *	if (ucs >= minunicode && ucs <= maxunicode) \
     *		return gb_unlinear(ucs - minunicode + gb_linear(mincode))
     */
    macro_rules! convutf8 {
        ($minunicode:expr, $maxunicode:expr, $mincode:expr) => {
            if ucs >= $minunicode && ucs <= $maxunicode {
                return gb_unlinear(
                    ucs.wrapping_sub($minunicode)
                        .wrapping_add(gb_linear($mincode)),
                );
            }
        };
    }

    convutf8!(0x0452, 0x200F, 0x8130D330);
    convutf8!(0x2643, 0x2E80, 0x8137A839);
    convutf8!(0x361B, 0x3917, 0x8230A633);
    convutf8!(0x3CE1, 0x4055, 0x8231D438);
    convutf8!(0x4160, 0x4336, 0x8232C937);
    convutf8!(0x44D7, 0x464B, 0x8233A339);
    convutf8!(0x478E, 0x4946, 0x8233E838);
    convutf8!(0x49B8, 0x4C76, 0x8234A131);
    convutf8!(0x9FA6, 0xD7FF, 0x82358F33);
    convutf8!(0xE865, 0xF92B, 0x8336D030);
    convutf8!(0xFA2A, 0xFE2F, 0x84309C38);
    convutf8!(0xFFE6, 0xFFFF, 0x8431A234);
    convutf8!(0x10000, 0x10FFFF, 0x90308130);
    /* No mapping exists */
    0
}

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
pub unsafe extern "C" fn gb18030_to_utf8(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_GB18030 as c_int, PG_UTF8 as c_int);

    converted = LocalToUtf(
        src,
        len,
        dest,
        &raw const gb18030_to_unicode_tree.0,
        null(),
        0,
        Some(conv_18030_to_utf8),
        PG_GB18030 as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_gb18030(fcinfo: FunctionCallInfo) -> Datum {
    let src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let converted: c_int;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_UTF8 as c_int, PG_GB18030 as c_int);

    converted = UtfToLocal(
        src,
        len,
        dest,
        &raw const gb18030_from_unicode_tree.0,
        null(),
        0,
        Some(conv_utf8_to_18030),
        PG_GB18030 as c_int,
        noError,
    );

    return Int32GetDatum(converted);
}
