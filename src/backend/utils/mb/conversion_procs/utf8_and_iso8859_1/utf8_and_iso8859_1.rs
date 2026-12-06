/*-------------------------------------------------------------------------
 *
 *	  ISO8859_1 <--> UTF8
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/mb/conversion_procs/utf8_and_iso8859_1/utf8_and_iso8859_1.rs
 *
 * Ported from utf8_and_iso8859_1.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_ushort};

use pg_sys::*;

PG_MODULE_MAGIC_EXT!(
    .name = c"utf8_and_iso8859_1",
    .version = PG_VERSION
);

PG_FUNCTION_INFO_V1!(iso8859_1_to_utf8);
PG_FUNCTION_INFO_V1!(utf8_to_iso8859_1);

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
pub unsafe extern "C" fn iso8859_1_to_utf8(fcinfo: FunctionCallInfo) -> Datum {
    let mut src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let mut dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let mut len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let start: *mut c_uchar = src;
    let mut c: c_ushort;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_LATIN1 as c_int, PG_UTF8 as c_int);

    while len > 0 {
        c = *src as c_ushort;
        if c == 0 {
            if noError {
                break;
            }
            report_invalid_encoding(PG_LATIN1 as c_int, src as *const c_char, len);
        }
        if IS_HIGHBIT_SET(c as c_char) == 0 {
            *dest = c as c_uchar;
            dest = dest.add(1);
        } else {
            /* c is promoted to int; the int is converted to unsigned char */
            *dest = ((c as c_int >> 6) | 0xc0) as c_uchar;
            dest = dest.add(1);
            *dest = ((c as c_int & 0x003f) | HIGHBIT) as c_uchar;
            dest = dest.add(1);
        }
        src = src.add(1);
        len -= 1;
    }
    *dest = b'\0';

    /* the ptrdiff_t is converted to int32 */
    return Int32GetDatum(src.offset_from(start) as int32);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_iso8859_1(fcinfo: FunctionCallInfo) -> Datum {
    let mut src: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 2) as *mut c_uchar;
    let mut dest: *mut c_uchar = PG_GETARG_CSTRING(fcinfo, 3) as *mut c_uchar;
    let mut len: c_int = PG_GETARG_INT32(fcinfo, 4);
    let noError: bool = PG_GETARG_BOOL(fcinfo, 5);
    let start: *mut c_uchar = src;
    let mut c: c_ushort;
    let mut c1: c_ushort;

    CHECK_ENCODING_CONVERSION_ARGS(fcinfo, PG_UTF8 as c_int, PG_LATIN1 as c_int);

    while len > 0 {
        c = *src as c_ushort;
        if c == 0 {
            if noError {
                break;
            }
            report_invalid_encoding(PG_UTF8 as c_int, src as *const c_char, len);
        }
        /* fast path for ASCII-subset characters */
        if IS_HIGHBIT_SET(c as c_char) == 0 {
            *dest = c as c_uchar;
            dest = dest.add(1);
            src = src.add(1);
            len -= 1;
        } else {
            let l: c_int = pg_utf_mblen(src);

            if l > len || !pg_utf8_islegal(src, l) {
                if noError {
                    break;
                }
                report_invalid_encoding(PG_UTF8 as c_int, src as *const c_char, len);
            }
            if l != 2 {
                if noError {
                    break;
                }
                report_untranslatable_char(
                    PG_UTF8 as c_int,
                    PG_LATIN1 as c_int,
                    src as *const c_char,
                    len,
                );
            }
            /* computed in int, converted to unsigned short by the assignments */
            c1 = (*src.add(1) as c_int & 0x3f) as c_ushort;
            c = (((c as c_int & 0x1f) << 6) | c1 as c_int) as c_ushort;
            if c >= 0x80 && c <= 0xff {
                *dest = c as c_uchar;
                dest = dest.add(1);
                src = src.add(2);
                len -= 2;
            } else {
                if noError {
                    break;
                }
                report_untranslatable_char(
                    PG_UTF8 as c_int,
                    PG_LATIN1 as c_int,
                    src as *const c_char,
                    len,
                );
            }
        }
    }
    *dest = b'\0';

    /* the ptrdiff_t is converted to int32 */
    return Int32GetDatum(src.offset_from(start) as int32);
}
