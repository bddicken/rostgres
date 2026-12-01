/*-------------------------------------------------------------------------
 *
 * pg_lsn.rs
 *	  Operations for the pg_lsn datatype.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/pg_lsn.rs
 *
 * Ported from pg_lsn.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{strspn, strtoul};
use pg_sys::*;

pg_check_decl!(pg_lsn_in_safe(_, _));
pg_check_decl!(pg_lsn_in(_));
pg_check_decl!(pg_lsn_out(_));
pg_check_decl!(pg_lsn_recv(_));
pg_check_decl!(pg_lsn_send(_));
pg_check_decl!(pg_lsn_eq(_));
pg_check_decl!(pg_lsn_ne(_));
pg_check_decl!(pg_lsn_lt(_));
pg_check_decl!(pg_lsn_gt(_));
pg_check_decl!(pg_lsn_le(_));
pg_check_decl!(pg_lsn_ge(_));
pg_check_decl!(pg_lsn_larger(_));
pg_check_decl!(pg_lsn_smaller(_));
pg_check_decl!(pg_lsn_cmp(_));
pg_check_decl!(pg_lsn_hash(_));
pg_check_decl!(pg_lsn_hash_extended(_));
pg_check_decl!(pg_lsn_mi(_));
pg_check_decl!(pg_lsn_pli(_));
pg_check_decl!(pg_lsn_mii(_));

const MAXPG_LSNLEN: c_int = 17;
const MAXPG_LSNCOMPONENT: c_int = 8;

/*----------------------------------------------------------
 * Formatting and conversion routines.
 *---------------------------------------------------------*/

/*
 * Internal version of pg_lsn_in() with support for soft error reporting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_in_safe(str: *const c_char, escontext: *mut Node) -> XLogRecPtr {
    pg_func!(pg_lsn_in_safe);
    let len1: c_int;
    let len2: c_int;
    let id: uint32;
    let off: uint32;
    let result: XLogRecPtr;

    /*
     * The C jumps forward to the label "syntax_error" from two places.  The
     * block below runs from the top of the function to the label; leaving it
     * with "break" is the goto.
     */
    'syntax_error: {
        /* Sanity check input format. */
        len1 = strspn(str, c"0123456789abcdefABCDEF".as_ptr()) as c_int;
        if len1 < 1 || len1 > MAXPG_LSNCOMPONENT || *str.offset(len1 as isize) != b'/' as c_char {
            break 'syntax_error;
        }

        len2 = strspn(
            str.offset(len1 as isize).offset(1),
            c"0123456789abcdefABCDEF".as_ptr(),
        ) as c_int;
        if len2 < 1
            || len2 > MAXPG_LSNCOMPONENT
            || *str.offset((len1 + 1 + len2) as isize) != b'\0' as c_char
        {
            break 'syntax_error;
        }

        /* Decode result. */
        id = strtoul(str, null_mut(), 16) as uint32;
        off = strtoul(str.offset(len1 as isize).offset(1), null_mut(), 16) as uint32;
        result = ((id as uint64) << 32) | off as uint64;

        return result;
    }

    /* syntax_error: */
    ereturn!(
        escontext,
        InvalidXLogRecPtr as XLogRecPtr,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("invalid input syntax for type %s: \"%s\"", c"pg_lsn", str)
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let result: XLogRecPtr;

    result = pg_lsn_in_safe(str, (*fcinfo).context);

    LSNGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_out(fcinfo: FunctionCallInfo) -> Datum {
    let lsn: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let mut buf: [c_char; MAXPG_LSNLEN as usize + 1] = [0; MAXPG_LSNLEN as usize + 1];
    let result: *mut c_char;

    snprintf!(
        buf.as_mut_ptr(),
        size_of_val(&buf),
        "%X/%08X",
        /* LSN_FORMAT_ARGS(lsn) */
        (lsn >> 32) as uint32,
        lsn as uint32
    );
    result = pstrdup(buf.as_ptr());
    CStringGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let result: XLogRecPtr;

    result = pq_getmsgint64(buf) as XLogRecPtr;
    LSNGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_send(fcinfo: FunctionCallInfo) -> Datum {
    let lsn: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), lsn);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*----------------------------------------------------------
 *	Operators for PostgreSQL LSNs
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_eq(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    BoolGetDatum(lsn1 == lsn2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_ne(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    BoolGetDatum(lsn1 != lsn2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_lt(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    BoolGetDatum(lsn1 < lsn2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_gt(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    BoolGetDatum(lsn1 > lsn2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_le(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    BoolGetDatum(lsn1 <= lsn2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_ge(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    BoolGetDatum(lsn1 >= lsn2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_larger(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    LSNGetDatum(if lsn1 > lsn2 { lsn1 } else { lsn2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    LSNGetDatum(if lsn1 < lsn2 { lsn1 } else { lsn2 })
}

/* btree index opclass support */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let b: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);

    if a > b {
        return Int32GetDatum(1);
    } else if a == b {
        return Int32GetDatum(0);
    } else {
        return Int32GetDatum(-1);
    }
}

/* hash index opclass support */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_hash(fcinfo: FunctionCallInfo) -> Datum {
    /* We can use hashint8 directly */
    hashint8(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_hash_extended(fcinfo: FunctionCallInfo) -> Datum {
    hashint8extended(fcinfo)
}

/*----------------------------------------------------------
 *	Arithmetic operators on PostgreSQL LSNs.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_mi(fcinfo: FunctionCallInfo) -> Datum {
    let lsn1: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let lsn2: XLogRecPtr = PG_GETARG_LSN(fcinfo, 1);
    let mut buf: [c_char; 256] = [0; 256];
    let result: Datum;

    /* Output could be as large as plus or minus 2^63 - 1. */
    if lsn1 < lsn2 {
        snprintf!(
            buf.as_mut_ptr(),
            size_of_val(&buf),
            "-%llu",
            lsn2.wrapping_sub(lsn1)
        );
    } else {
        snprintf!(
            buf.as_mut_ptr(),
            size_of_val(&buf),
            "%llu",
            lsn1.wrapping_sub(lsn2)
        );
    }

    /* Convert to numeric. */
    result = DirectFunctionCall3(
        numeric_in,
        CStringGetDatum(buf.as_ptr()),
        ObjectIdGetDatum(0),
        Int32GetDatum(-1),
    );

    result
}

/*
 * Add the number of bytes to pg_lsn, giving a new pg_lsn.
 * Must handle both positive and negative numbers of bytes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_pli(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_lsn_pli);
    let lsn: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let nbytes: Numeric = PG_GETARG_NUMERIC(fcinfo, 1);
    let num: Datum;
    let res: Datum;
    let mut buf: [c_char; 32] = [0; 32];

    if numeric_is_nan(nbytes) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot add NaN to pg_lsn")
        );
    }

    /* Convert to numeric */
    snprintf!(buf.as_mut_ptr(), size_of_val(&buf), "%llu", lsn);
    num = DirectFunctionCall3(
        numeric_in,
        CStringGetDatum(buf.as_ptr()),
        ObjectIdGetDatum(0),
        Int32GetDatum(-1),
    );

    /* Add two numerics */
    res = DirectFunctionCall2(numeric_add, num, NumericGetDatum(nbytes));

    /* Convert to pg_lsn */
    DirectFunctionCall1(numeric_pg_lsn, res)
}

/*
 * Subtract the number of bytes from pg_lsn, giving a new pg_lsn.
 * Must handle both positive and negative numbers of bytes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_lsn_mii(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_lsn_mii);
    let lsn: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    let nbytes: Numeric = PG_GETARG_NUMERIC(fcinfo, 1);
    let num: Datum;
    let res: Datum;
    let mut buf: [c_char; 32] = [0; 32];

    if numeric_is_nan(nbytes) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot subtract NaN from pg_lsn")
        );
    }

    /* Convert to numeric */
    snprintf!(buf.as_mut_ptr(), size_of_val(&buf), "%llu", lsn);
    num = DirectFunctionCall3(
        numeric_in,
        CStringGetDatum(buf.as_ptr()),
        ObjectIdGetDatum(0),
        Int32GetDatum(-1),
    );

    /* Subtract two numerics */
    res = DirectFunctionCall2(numeric_sub, num, NumericGetDatum(nbytes));

    /* Convert to pg_lsn */
    DirectFunctionCall1(numeric_pg_lsn, res)
}
