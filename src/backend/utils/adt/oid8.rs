/*-------------------------------------------------------------------------
 *
 * oid8.rs
 *	  Functions for the built-in type Oid8
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/oid8.rs
 *
 * Ported from oid8.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(oid8in(_));
pg_check_decl!(oid8out(_));
pg_check_decl!(oid8recv(_));
pg_check_decl!(oid8send(_));
pg_check_decl!(oid8eq(_));
pg_check_decl!(oid8ne(_));
pg_check_decl!(oid8lt(_));
pg_check_decl!(oid8le(_));
pg_check_decl!(oid8ge(_));
pg_check_decl!(oid8gt(_));
pg_check_decl!(hashoid8(_));
pg_check_decl!(hashoid8extended(_));
pg_check_decl!(oid8larger(_));
pg_check_decl!(oid8smaller(_));

const MAXOID8LEN: c_int = 20;

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8in(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let result: Oid8;

    result = uint64in_subr(s, null_mut(), c"oid8".as_ptr(), (*fcinfo).context);
    ObjectId8GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8out(fcinfo: FunctionCallInfo) -> Datum {
    let val: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let mut buf: [c_char; (MAXOID8LEN + 1) as usize] = [0; (MAXOID8LEN + 1) as usize];
    let result: *mut c_char;
    let len: c_int;

    len = pg_ulltoa_n(val, buf.as_mut_ptr()) + 1;
    *buf.as_mut_ptr().offset((len - 1) as isize) = b'\0' as c_char;

    /*
     * Since the length is already known, we do a manual palloc() and memcpy()
     * to avoid the strlen() call that would otherwise be done in pstrdup().
     */
    result = palloc(len as Size) as *mut c_char;
    memcpy(result.cast(), buf.as_ptr().cast(), len as usize);
    CStringGetDatum(result)
}

/*
 *		oid8recv			- converts external binary format to oid8
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    ObjectId8GetDatum(pq_getmsgint64(buf) as Oid8)
}

/*
 *		oid8send			- converts oid8 to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8send(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), arg1);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*****************************************************************************
 *	 PUBLIC ROUTINES														 *
 *****************************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let arg2: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    BoolGetDatum(arg1 == arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let arg2: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    BoolGetDatum(arg1 != arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let arg2: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    BoolGetDatum(arg1 < arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let arg2: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    BoolGetDatum(arg1 <= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let arg2: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    BoolGetDatum(arg1 >= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let arg2: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    BoolGetDatum(arg1 > arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashoid8(fcinfo: FunctionCallInfo) -> Datum {
    hashint8(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashoid8extended(fcinfo: FunctionCallInfo) -> Datum {
    hashint8extended(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let arg2: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    ObjectId8GetDatum(if arg1 > arg2 { arg1 } else { arg2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oid8smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let arg2: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    ObjectId8GetDatum(if arg1 < arg2 { arg1 } else { arg2 })
}
