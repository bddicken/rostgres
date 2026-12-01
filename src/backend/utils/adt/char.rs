/*-------------------------------------------------------------------------
 *
 * char.rs
 *	  Functions for the built-in type "char" (not to be confused with
 *	  bpchar, which is the SQL CHAR(n) type).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/char.rs
 *
 * Ported from char.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};
use core::mem::MaybeUninit;

use pg_sys::libc::{SCHAR_MAX, SCHAR_MIN, strlen};
use pg_sys::*;

pg_check_decl!(charin(_));
pg_check_decl!(charout(_));
pg_check_decl!(charrecv(_));
pg_check_decl!(charsend(_));
pg_check_decl!(chareq(_));
pg_check_decl!(charne(_));
pg_check_decl!(charlt(_));
pg_check_decl!(charle(_));
pg_check_decl!(chargt(_));
pg_check_decl!(charge(_));
pg_check_decl!(chartoi4(_));
pg_check_decl!(i4tochar(_));
pg_check_decl!(text_char(_));
pg_check_decl!(char_text(_));

/*
 * The three macros of char.c.  ISOCTAL and FROMOCTAL are only applied to a
 * char.  TOOCTAL is only applied to an int: its argument is always an
 * unsigned char that has been shifted or masked, which C promotes to int.
 * The results are ints, as in C; the callers convert.
 */

/* #define ISOCTAL(c)   (((c) >= '0') && ((c) <= '7')) */
#[inline(always)]
fn ISOCTAL(c: c_char) -> bool {
    (c >= b'0' as c_char) && (c <= b'7' as c_char)
}

/* #define TOOCTAL(c)   ((c) + '0') */
#[inline(always)]
fn TOOCTAL(c: c_int) -> c_int {
    c + b'0' as c_int
}

/* #define FROMOCTAL(c) ((unsigned char) (c) - '0') */
#[inline(always)]
fn FROMOCTAL(c: c_char) -> c_int {
    c as c_uchar as c_int - b'0' as c_int
}

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

/*
 *		charin			- converts "x" to 'x'
 *
 * This accepts the formats charout produces.  If we have multibyte input
 * that is not in the form '\ooo', then we take its first byte as the value
 * and silently discard the rest; this is a backwards-compatibility provision.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn charin(fcinfo: FunctionCallInfo) -> Datum {
    let ch: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    if strlen(ch) == 4
        && *ch.add(0) == b'\\' as c_char
        && ISOCTAL(*ch.add(1))
        && ISOCTAL(*ch.add(2))
        && ISOCTAL(*ch.add(3))
    {
        /* the int is converted to char by PG_RETURN_CHAR's argument */
        return CharGetDatum(
            ((FROMOCTAL(*ch.add(1)) << 6) + (FROMOCTAL(*ch.add(2)) << 3) + FROMOCTAL(*ch.add(3)))
                as c_char,
        );
    }
    /* This will do the right thing for a zero-length input string */
    CharGetDatum(*ch.add(0))
}

/*
 *		charout			- converts 'x' to "x"
 *
 * The possible output formats are:
 * 1. 0x00 is represented as an empty string.
 * 2. 0x01..0x7F are represented as a single ASCII byte.
 * 3. 0x80..0xFF are represented as \ooo (backslash and 3 octal digits).
 * Case 3 is meant to match the traditional "escape" format of bytea.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn charout(fcinfo: FunctionCallInfo) -> Datum {
    let ch: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let result: *mut c_char = palloc(5) as *mut c_char;

    if IS_HIGHBIT_SET(ch) != 0 {
        *result.add(0) = b'\\' as c_char;
        *result.add(1) = TOOCTAL((ch as c_uchar as c_int) >> 6) as c_char;
        *result.add(2) = TOOCTAL(((ch as c_uchar as c_int) >> 3) & 0o7) as c_char;
        *result.add(3) = TOOCTAL((ch as c_uchar as c_int) & 0o7) as c_char;
        *result.add(4) = b'\0' as c_char;
    } else {
        /* This produces acceptable results for 0x00 as well */
        *result.add(0) = ch;
        *result.add(1) = b'\0' as c_char;
    }
    CStringGetDatum(result)
}

/*
 *		charrecv			- converts external binary format to char
 *
 * The external representation is one byte, with no character set
 * conversion.  This is somewhat dubious, perhaps, but in many
 * cases people use char for a 1-byte binary type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn charrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    /* the int is converted to char by PG_RETURN_CHAR's argument */
    CharGetDatum(pq_getmsgbyte(buf) as c_char)
}

/*
 *		charsend			- converts char to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn charsend(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendbyte(buf.as_mut_ptr(), arg1 as uint8);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*****************************************************************************
 *	 PUBLIC ROUTINES														 *
 *****************************************************************************/

/*
 * NOTE: comparisons are done as though char is unsigned (uint8).
 * Conversions to and from integer are done as though char is signed (int8).
 *
 * You wanted consistency?
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn chareq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let arg2: c_char = PG_GETARG_CHAR(fcinfo, 1);

    BoolGetDatum(arg1 == arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn charne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let arg2: c_char = PG_GETARG_CHAR(fcinfo, 1);

    BoolGetDatum(arg1 != arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn charlt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let arg2: c_char = PG_GETARG_CHAR(fcinfo, 1);

    BoolGetDatum((arg1 as uint8) < (arg2 as uint8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn charle(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let arg2: c_char = PG_GETARG_CHAR(fcinfo, 1);

    BoolGetDatum((arg1 as uint8) <= (arg2 as uint8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn chargt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let arg2: c_char = PG_GETARG_CHAR(fcinfo, 1);

    BoolGetDatum((arg1 as uint8) > (arg2 as uint8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn charge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let arg2: c_char = PG_GETARG_CHAR(fcinfo, 1);

    BoolGetDatum((arg1 as uint8) >= (arg2 as uint8))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn chartoi4(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);

    Int32GetDatum(arg1 as int8 as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn i4tochar(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(i4tochar);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);

    if arg1 < SCHAR_MIN || arg1 > SCHAR_MAX {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("\"char\" out of range")
        );
    }

    /* the int8 is converted to char by PG_RETURN_CHAR's argument */
    CharGetDatum(arg1 as int8 as c_char)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_char(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let ch: *mut c_char = VARDATA_ANY(arg1);
    let result: c_char;

    /*
     * Conversion rules are the same as in charin(), but here we need to
     * handle the empty-string case honestly.
     */
    if VARSIZE_ANY_EXHDR(arg1) == 4
        && *ch.add(0) == b'\\' as c_char
        && ISOCTAL(*ch.add(1))
        && ISOCTAL(*ch.add(2))
        && ISOCTAL(*ch.add(3))
    {
        result = ((FROMOCTAL(*ch.add(1)) << 6)
            + (FROMOCTAL(*ch.add(2)) << 3)
            + FROMOCTAL(*ch.add(3))) as c_char;
    } else if VARSIZE_ANY_EXHDR(arg1) > 0 {
        result = *ch.add(0);
    } else {
        result = b'\0' as c_char;
    }

    CharGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn char_text(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let result: *mut text = palloc((VARHDRSZ + 4) as Size) as *mut text;

    /*
     * Conversion rules are the same as in charout(), but here we need to be
     * honest about converting 0x00 to an empty string.
     */
    if IS_HIGHBIT_SET(arg1) != 0 {
        SET_VARSIZE(result, (VARHDRSZ + 4) as Size);
        *VARDATA(result).add(0) = b'\\' as c_char;
        *VARDATA(result).add(1) = TOOCTAL((arg1 as c_uchar as c_int) >> 6) as c_char;
        *VARDATA(result).add(2) = TOOCTAL(((arg1 as c_uchar as c_int) >> 3) & 0o7) as c_char;
        *VARDATA(result).add(3) = TOOCTAL((arg1 as c_uchar as c_int) & 0o7) as c_char;
    } else if arg1 != b'\0' as c_char {
        SET_VARSIZE(result, (VARHDRSZ + 1) as Size);
        *VARDATA(result) = arg1;
    } else {
        SET_VARSIZE(result, VARHDRSZ as Size);
    }

    PointerGetDatum(result)
}
