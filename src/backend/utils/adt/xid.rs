/*-------------------------------------------------------------------------
 *
 * xid.rs
 *	  POSTGRES transaction identifier and command identifier datatypes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/xid.rs
 *
 * Ported from xid.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::INT_MAX;
use pg_sys::*;

pg_check_decl!(xidin(_));
pg_check_decl!(xidout(_));
pg_check_decl!(xidrecv(_));
pg_check_decl!(xidsend(_));
pg_check_decl!(xideq(_));
pg_check_decl!(xidneq(_));
pg_check_decl!(hashxid(_));
pg_check_decl!(hashxidextended(_));
pg_check_decl!(xid_age(_));
pg_check_decl!(mxid_age(_));
pg_check_decl!(xidComparator(_, _));
pg_check_decl!(xidLogicalComparator(_, _));
pg_check_decl!(xid8toxid(_));
pg_check_decl!(xid8in(_));
pg_check_decl!(xid8out(_));
pg_check_decl!(xid8recv(_));
pg_check_decl!(xid8send(_));
pg_check_decl!(xid8eq(_));
pg_check_decl!(xid8ne(_));
pg_check_decl!(xid8lt(_));
pg_check_decl!(xid8gt(_));
pg_check_decl!(xid8le(_));
pg_check_decl!(xid8ge(_));
pg_check_decl!(xid8cmp(_));
pg_check_decl!(hashxid8(_));
pg_check_decl!(hashxid8extended(_));
pg_check_decl!(xid8_larger(_));
pg_check_decl!(xid8_smaller(_));
pg_check_decl!(cidin(_));
pg_check_decl!(cidout(_));
pg_check_decl!(cidrecv(_));
pg_check_decl!(cidsend(_));
pg_check_decl!(cideq(_));
pg_check_decl!(hashcid(_));
pg_check_decl!(hashcidextended(_));

/* #define PG_GETARG_COMMANDID(n)		DatumGetCommandId(PG_GETARG_DATUM(n)) */
#[inline(always)]
unsafe fn PG_GETARG_COMMANDID(fcinfo: FunctionCallInfo, n: usize) -> CommandId {
    DatumGetCommandId(PG_GETARG_DATUM(fcinfo, n))
}

/*
 * #define PG_RETURN_COMMANDID(x)		return CommandIdGetDatum(x)
 *
 * Like the other PG_RETURN_xxx macros, written out as
 * "return CommandIdGetDatum(x)" where it is used.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xidin(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let result: TransactionId;

    result = uint32in_subr(str, null_mut(), c"xid".as_ptr(), (*fcinfo).context);
    TransactionIdGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xidout(fcinfo: FunctionCallInfo) -> Datum {
    let transactionId: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    let result: *mut c_char = palloc(16) as *mut c_char;

    snprintf!(result, 16, "%u", transactionId);
    CStringGetDatum(result)
}

/*
 *		xidrecv			- converts external binary format to xid
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xidrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    TransactionIdGetDatum(pq_getmsgint(buf, size_of::<TransactionId>() as c_int) as TransactionId)
}

/*
 *		xidsend			- converts xid to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xidsend(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), arg1);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 *		xideq			- are two xids equal?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xideq(fcinfo: FunctionCallInfo) -> Datum {
    let xid1: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    let xid2: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 1);

    BoolGetDatum(TransactionIdEquals(xid1, xid2))
}

/*
 *		xidneq			- are two xids different?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xidneq(fcinfo: FunctionCallInfo) -> Datum {
    let xid1: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    let xid2: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 1);

    BoolGetDatum(!TransactionIdEquals(xid1, xid2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashxid(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_TRANSACTIONID(fcinfo, 0))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashxidextended(fcinfo: FunctionCallInfo) -> Datum {
    /* the int64 seed is converted to the uint64 parameter */
    hash_uint32_extended(
        PG_GETARG_TRANSACTIONID(fcinfo, 0),
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}

/*
 *		xid_age			- compute age of an XID (relative to latest stable xid)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid_age(fcinfo: FunctionCallInfo) -> Datum {
    let xid: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    let now: TransactionId = GetStableLatestTransactionId();

    /* Permanent XIDs are always infinitely old */
    if !TransactionIdIsNormal(xid) {
        return Int32GetDatum(INT_MAX);
    }

    /* the uint32 subtraction wraps modulo 2^32 */
    Int32GetDatum(now.wrapping_sub(xid) as int32)
}

/*
 *		mxid_age			- compute age of a multi XID (relative to latest stable mxid)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mxid_age(fcinfo: FunctionCallInfo) -> Datum {
    let xid: TransactionId = PG_GETARG_TRANSACTIONID(fcinfo, 0);
    let now: MultiXactId = ReadNextMultiXactId();

    if !MultiXactIdIsValid(xid) {
        return Int32GetDatum(INT_MAX);
    }

    /* both are uint32; the subtraction wraps modulo 2^32 */
    Int32GetDatum(now.wrapping_sub(xid) as int32)
}

/*
 * xidComparator
 *		qsort comparison function for XIDs
 *
 * We can't use wraparound comparison for XIDs because that does not respect
 * the triangle inequality!  Any old sort order will do.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xidComparator(arg1: *const c_void, arg2: *const c_void) -> c_int {
    let xid1: TransactionId = *(arg1 as *const TransactionId);
    let xid2: TransactionId = *(arg2 as *const TransactionId);

    pg_cmp_u32(xid1, xid2)
}

/*
 * xidLogicalComparator
 *		qsort comparison function for XIDs
 *
 * This is used to compare only XIDs from the same epoch (e.g. for backends
 * running at the same time). So there must be only normal XIDs, so there's
 * no issue with triangle inequality.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xidLogicalComparator(arg1: *const c_void, arg2: *const c_void) -> c_int {
    let xid1: TransactionId = *(arg1 as *const TransactionId);
    let xid2: TransactionId = *(arg2 as *const TransactionId);

    Assert!(TransactionIdIsNormal(xid1));
    Assert!(TransactionIdIsNormal(xid2));

    if TransactionIdPrecedes(xid1, xid2) {
        return -1;
    }

    if TransactionIdPrecedes(xid2, xid1) {
        return 1;
    }

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8toxid(fcinfo: FunctionCallInfo) -> Datum {
    let fxid: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);

    TransactionIdGetDatum(XidFromFullTransactionId(fxid))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let result: uint64;

    result = uint64in_subr(str, null_mut(), c"xid8".as_ptr(), (*fcinfo).context);
    FullTransactionIdGetDatum(FullTransactionIdFromU64(result))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8out(fcinfo: FunctionCallInfo) -> Datum {
    let fxid: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let result: *mut c_char = palloc(21) as *mut c_char;

    /* UINT64_FORMAT */
    snprintf!(result, 21, "%llu", U64FromFullTransactionId(fxid));
    CStringGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let value: uint64;

    value = pq_getmsgint64(buf) as uint64;
    FullTransactionIdGetDatum(FullTransactionIdFromU64(value))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8send(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), U64FromFullTransactionId(arg1) as uint64);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8eq(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    BoolGetDatum(FullTransactionIdEquals(fxid1, fxid2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8ne(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    BoolGetDatum(!FullTransactionIdEquals(fxid1, fxid2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8lt(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    BoolGetDatum(FullTransactionIdPrecedes(fxid1, fxid2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8gt(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    BoolGetDatum(FullTransactionIdFollows(fxid1, fxid2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8le(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    BoolGetDatum(FullTransactionIdPrecedesOrEquals(fxid1, fxid2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8ge(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    BoolGetDatum(FullTransactionIdFollowsOrEquals(fxid1, fxid2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8cmp(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    if FullTransactionIdFollows(fxid1, fxid2) {
        Int32GetDatum(1)
    } else if FullTransactionIdEquals(fxid1, fxid2) {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(-1)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashxid8(fcinfo: FunctionCallInfo) -> Datum {
    hashint8(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashxid8extended(fcinfo: FunctionCallInfo) -> Datum {
    hashint8extended(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8_larger(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    if FullTransactionIdFollows(fxid1, fxid2) {
        FullTransactionIdGetDatum(fxid1)
    } else {
        FullTransactionIdGetDatum(fxid2)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn xid8_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let fxid1: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 0);
    let fxid2: FullTransactionId = PG_GETARG_FULLTRANSACTIONID(fcinfo, 1);

    if FullTransactionIdPrecedes(fxid1, fxid2) {
        FullTransactionIdGetDatum(fxid1)
    } else {
        FullTransactionIdGetDatum(fxid2)
    }
}

/*****************************************************************************
 *	 COMMAND IDENTIFIER ROUTINES											 *
 *****************************************************************************/

/*
 *		cidin	- converts CommandId to internal representation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidin(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let result: CommandId;

    result = uint32in_subr(str, null_mut(), c"cid".as_ptr(), (*fcinfo).context);
    CommandIdGetDatum(result)
}

/*
 *		cidout	- converts a cid to external representation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidout(fcinfo: FunctionCallInfo) -> Datum {
    let c: CommandId = PG_GETARG_COMMANDID(fcinfo, 0);
    let result: *mut c_char = palloc(16) as *mut c_char;

    snprintf!(result, 16, "%u", c);
    CStringGetDatum(result)
}

/*
 *		cidrecv			- converts external binary format to cid
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidrecv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    CommandIdGetDatum(pq_getmsgint(buf, size_of::<CommandId>() as c_int) as CommandId)
}

/*
 *		cidsend			- converts cid to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cidsend(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: CommandId = PG_GETARG_COMMANDID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), arg1);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cideq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: CommandId = PG_GETARG_COMMANDID(fcinfo, 0);
    let arg2: CommandId = PG_GETARG_COMMANDID(fcinfo, 1);

    BoolGetDatum(arg1 == arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashcid(fcinfo: FunctionCallInfo) -> Datum {
    hash_uint32(PG_GETARG_COMMANDID(fcinfo, 0))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashcidextended(fcinfo: FunctionCallInfo) -> Datum {
    /* the int64 seed is converted to the uint64 parameter */
    hash_uint32_extended(
        PG_GETARG_COMMANDID(fcinfo, 0),
        PG_GETARG_INT64(fcinfo, 1) as uint64,
    )
}
