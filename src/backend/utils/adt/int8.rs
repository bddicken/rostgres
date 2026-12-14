/*-------------------------------------------------------------------------
 *
 * int8.rs
 *	  Internal 64-bit integer operations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/int8.rs
 *
 * Ported from int8.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_double, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{floor, isnan, memcpy, rint};
use pg_sys::*;

pg_check_decl!(int8in(_));
pg_check_decl!(int8out(_));
pg_check_decl!(int8recv(_));
pg_check_decl!(int8send(_));
pg_check_decl!(int8eq(_));
pg_check_decl!(int8ne(_));
pg_check_decl!(int8lt(_));
pg_check_decl!(int8gt(_));
pg_check_decl!(int8le(_));
pg_check_decl!(int8ge(_));
pg_check_decl!(int84eq(_));
pg_check_decl!(int84ne(_));
pg_check_decl!(int84lt(_));
pg_check_decl!(int84gt(_));
pg_check_decl!(int84le(_));
pg_check_decl!(int84ge(_));
pg_check_decl!(int48eq(_));
pg_check_decl!(int48ne(_));
pg_check_decl!(int48lt(_));
pg_check_decl!(int48gt(_));
pg_check_decl!(int48le(_));
pg_check_decl!(int48ge(_));
pg_check_decl!(int82eq(_));
pg_check_decl!(int82ne(_));
pg_check_decl!(int82lt(_));
pg_check_decl!(int82gt(_));
pg_check_decl!(int82le(_));
pg_check_decl!(int82ge(_));
pg_check_decl!(int28eq(_));
pg_check_decl!(int28ne(_));
pg_check_decl!(int28lt(_));
pg_check_decl!(int28gt(_));
pg_check_decl!(int28le(_));
pg_check_decl!(int28ge(_));
pg_check_decl!(in_range_int8_int8(_));
pg_check_decl!(int8um(_));
pg_check_decl!(int8up(_));
pg_check_decl!(int8pl(_));
pg_check_decl!(int8mi(_));
pg_check_decl!(int8mul(_));
pg_check_decl!(int8div(_));
pg_check_decl!(int8abs(_));
pg_check_decl!(int8mod(_));
pg_check_decl!(int8gcd(_));
pg_check_decl!(int8lcm(_));
pg_check_decl!(int8inc(_));
pg_check_decl!(int8dec(_));
pg_check_decl!(int8inc_any(_));
pg_check_decl!(int8inc_float8_float8(_));
pg_check_decl!(int8dec_any(_));
pg_check_decl!(int8inc_support(_));
pg_check_decl!(int8larger(_));
pg_check_decl!(int8smaller(_));
pg_check_decl!(int84pl(_));
pg_check_decl!(int84mi(_));
pg_check_decl!(int84mul(_));
pg_check_decl!(int84div(_));
pg_check_decl!(int48pl(_));
pg_check_decl!(int48mi(_));
pg_check_decl!(int48mul(_));
pg_check_decl!(int48div(_));
pg_check_decl!(int82pl(_));
pg_check_decl!(int82mi(_));
pg_check_decl!(int82mul(_));
pg_check_decl!(int82div(_));
pg_check_decl!(int28pl(_));
pg_check_decl!(int28mi(_));
pg_check_decl!(int28mul(_));
pg_check_decl!(int28div(_));
pg_check_decl!(int8and(_));
pg_check_decl!(int8or(_));
pg_check_decl!(int8xor(_));
pg_check_decl!(int8not(_));
pg_check_decl!(int8shl(_));
pg_check_decl!(int8shr(_));
pg_check_decl!(int48(_));
pg_check_decl!(int84(_));
pg_check_decl!(int28(_));
pg_check_decl!(int82(_));
pg_check_decl!(i8tod(_));
pg_check_decl!(dtoi8(_));
pg_check_decl!(i8tof(_));
pg_check_decl!(ftoi8(_));
pg_check_decl!(i8tooid(_));
pg_check_decl!(oidtoi8(_));
pg_check_decl!(oidtooid8(_));
pg_check_decl!(generate_series_int8(_));
pg_check_decl!(generate_series_step_int8(_));
pg_check_decl!(generate_series_int8_support(_));

#[repr(C)]
struct generate_series_fctx {
    current: int64,
    finish: int64,
    step: int64,
}

/***********************************************************************
 **
 **		Routines for 64-bit integers.
 **
 ***********************************************************************/

/*----------------------------------------------------------
 * Formatting and conversion routines.
 *---------------------------------------------------------*/

/*
 * int8in()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8in(fcinfo: FunctionCallInfo) -> Datum {
    let num: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    Int64GetDatum(pg_strtoint64_safe(num, (*fcinfo).context))
}

/*
 * int8out()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8out(fcinfo: FunctionCallInfo) -> Datum {
    let val: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut buf: [c_char; MAXINT8LEN as usize + 1] = [0; MAXINT8LEN as usize + 1];
    let result: *mut c_char;
    let len: c_int;

    len = pg_lltoa(val, buf.as_mut_ptr()) + 1;

    /*
     * Since the length is already known, we do a manual palloc() and memcpy()
     * to avoid the strlen() call that would otherwise be done in pstrdup().
     */
    result = palloc(len as Size) as *mut c_char;
    /* PERF: memcpy() in 19.0; at most MAXINT8LEN + 1 bytes, see memcpy_small() */
    memcpy_small(
        result as *mut c_void,
        buf.as_ptr() as *const c_void,
        len as usize,
    );
    CStringGetDatum(result)
}

/*
 *		int8recv			- converts external binary format to int8
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    Int64GetDatum(pq_getmsgint64(buf))
}

/*
 *		int8send			- converts int8 to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8send(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint64(buf.as_mut_ptr(), arg1 as uint64);
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*----------------------------------------------------------
 *	Relational operators for int8s, including cross-data-type comparisons.
 *---------------------------------------------------------*/

/*
 * int8relop()
 * Is val1 relop val2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8eq(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 == val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8ne(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 != val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8lt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 < val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8gt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 > val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8le(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 <= val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8ge(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 >= val2)
}

/*
 * int84relop()
 * Is 64-bit val1 relop 32-bit val2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84eq(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(val1 == val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84ne(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(val1 != val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84lt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(val1 < val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84gt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(val1 > val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84le(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(val1 <= val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84ge(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(val1 >= val2 as int64)
}

/*
 * int48relop()
 * Is 32-bit val1 relop 64-bit val2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48eq(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 == val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48ne(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 != val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48lt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum((val1 as int64) < val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48gt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 > val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48le(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 <= val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48ge(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 >= val2)
}

/*
 * int82relop()
 * Is 64-bit val1 relop 16-bit val2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82eq(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(val1 == val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82ne(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(val1 != val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82lt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(val1 < val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82gt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(val1 > val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82le(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(val1 <= val2 as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82ge(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let val2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(val1 >= val2 as int64)
}

/*
 * int28relop()
 * Is 16-bit val1 relop 64-bit val2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28eq(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 == val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28ne(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 != val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28lt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum((val1 as int64) < val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28gt(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 > val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28le(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 <= val2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28ge(fcinfo: FunctionCallInfo) -> Datum {
    let val1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let val2: int64 = PG_GETARG_INT64(fcinfo, 1);

    BoolGetDatum(val1 as int64 >= val2)
}

/*
 * in_range support function for int8.
 *
 * Note: we needn't supply int8_int4 or int8_int2 variants, as implicit
 * coercion of the offset value takes care of those scenarios just as well.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_int8_int8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_int8_int8);
    let val: int64 = PG_GETARG_INT64(fcinfo, 0);
    let base: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut offset: int64 = PG_GETARG_INT64(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let mut sum: int64 = 0;

    if offset < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PRECEDING_OR_FOLLOWING_SIZE),
            errmsg!("invalid preceding or following size in window function")
        );
    }

    if sub {
        offset = offset.wrapping_neg(); /* cannot overflow */
    }

    if unlikely(pg_add_s64_overflow(base, offset, &raw mut sum)) {
        /*
         * If sub is false, the true sum is surely more than val, so correct
         * answer is the same as "less".  If sub is true, the true sum is
         * surely less than val, so the answer is "!less".
         */
        return BoolGetDatum(if sub { !less } else { less });
    }

    if less {
        BoolGetDatum(val <= sum)
    } else {
        BoolGetDatum(val >= sum)
    }
}

/*----------------------------------------------------------
 *	Arithmetic operators on 64-bit integers.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8um(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8um);
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);
    let result: int64;

    if unlikely(arg == PG_INT64_MIN) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    result = arg.wrapping_neg();
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8up(fcinfo: FunctionCallInfo) -> Datum {
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);

    Int64GetDatum(arg)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8pl);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_add_s64_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8mi);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_sub_s64_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8mul);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_mul_s64_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8div);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let result: int64;

    if arg2 == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
        /* ensure compiler realizes we mustn't reach the division (gcc bug) */
        /* PG_RETURN_NULL(); -- unreachable here: ereport(ERROR) has type ! */
    }

    /*
     * INT64_MIN / -1 is problematic, since the result can't be represented on
     * a two's-complement machine.  Some machines produce INT64_MIN, some
     * produce zero, some throw an exception.  We can dodge the problem by
     * recognizing that division by -1 is the same as negation.
     */
    if arg2 == -1 {
        if unlikely(arg1 == PG_INT64_MIN) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("bigint out of range")
            );
        }
        result = arg1.wrapping_neg();
        return Int64GetDatum(result);
    }

    /* No overflow is possible */

    result = arg1.wrapping_div(arg2);

    Int64GetDatum(result)
}

/*
 * int8abs()
 * Absolute value
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8abs(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8abs);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let result: int64;

    if unlikely(arg1 == PG_INT64_MIN) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    result = if arg1 < 0 { arg1.wrapping_neg() } else { arg1 };
    Int64GetDatum(result)
}

/*
 * int8mod()
 * Modulo operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8mod(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8mod);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);

    if unlikely(arg2 == 0) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
        /* ensure compiler realizes we mustn't reach the division (gcc bug) */
        /* PG_RETURN_NULL(); -- unreachable here: ereport(ERROR) has type ! */
    }

    /*
     * Some machines throw a floating-point exception for INT64_MIN % -1,
     * which is a bit silly since the correct answer is perfectly
     * well-defined, namely zero.
     */
    if arg2 == -1 {
        return Int64GetDatum(0);
    }

    /* No overflow is possible */

    Int64GetDatum(arg1.wrapping_rem(arg2))
}

/*
 * Greatest Common Divisor
 *
 * Returns the largest positive integer that exactly divides both inputs.
 * Special cases:
 *   - gcd(x, 0) = gcd(0, x) = abs(x)
 *   		because 0 is divisible by anything
 *   - gcd(0, 0) = 0
 *   		complies with the previous definition and is a common convention
 *
 * Special care must be taken if either input is INT64_MIN ---
 * gcd(0, INT64_MIN), gcd(INT64_MIN, 0) and gcd(INT64_MIN, INT64_MIN) are
 * all equal to abs(INT64_MIN), which cannot be represented as a 64-bit signed
 * integer.
 */
unsafe fn int8gcd_internal(mut arg1: int64, mut arg2: int64) -> int64 {
    pg_func!(int8gcd_internal);
    let mut swap: int64;
    let a1: int64;
    let a2: int64;

    /*
     * Put the greater absolute value in arg1.
     *
     * This would happen automatically in the loop below, but avoids an
     * expensive modulo operation, and simplifies the special-case handling
     * for INT64_MIN below.
     *
     * We do this in negative space in order to handle INT64_MIN.
     */
    a1 = if arg1 < 0 { arg1 } else { arg1.wrapping_neg() };
    a2 = if arg2 < 0 { arg2 } else { arg2.wrapping_neg() };
    if a1 > a2 {
        swap = arg1;
        arg1 = arg2;
        arg2 = swap;
    }

    /* Special care needs to be taken with INT64_MIN.  See comments above. */
    if arg1 == PG_INT64_MIN {
        if arg2 == 0 || arg2 == PG_INT64_MIN {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("bigint out of range")
            );
        }

        /*
         * Some machines throw a floating-point exception for INT64_MIN % -1,
         * which is a bit silly since the correct answer is perfectly
         * well-defined, namely zero.  Guard against this and just return the
         * result, gcd(INT64_MIN, -1) = 1.
         */
        if arg2 == -1 {
            return 1;
        }
    }

    /* Use the Euclidean algorithm to find the GCD */
    while arg2 != 0 {
        swap = arg2;
        arg2 = arg1.wrapping_rem(arg2);
        arg1 = swap;
    }

    /*
     * Make sure the result is positive. (We know we don't have INT64_MIN
     * anymore).
     */
    if arg1 < 0 {
        arg1 = arg1.wrapping_neg();
    }

    arg1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8gcd(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let result: int64;

    result = int8gcd_internal(arg1, arg2);

    Int64GetDatum(result)
}

/*
 * Least Common Multiple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8lcm(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8lcm);
    let mut arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let gcd: int64;
    let mut result: int64 = 0;

    /*
     * Handle lcm(x, 0) = lcm(0, x) = 0 as a special case.  This prevents a
     * division-by-zero error below when x is zero, and an overflow error from
     * the GCD computation when x = INT64_MIN.
     */
    if arg1 == 0 || arg2 == 0 {
        return Int64GetDatum(0);
    }

    /* lcm(x, y) = abs(x / gcd(x, y) * y) */
    gcd = int8gcd_internal(arg1, arg2);
    arg1 = arg1.wrapping_div(gcd);

    if unlikely(pg_mul_s64_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    /* If the result is INT64_MIN, it cannot be represented. */
    if unlikely(result == PG_INT64_MIN) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    if result < 0 {
        result = result.wrapping_neg();
    }

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8inc(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8inc);
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut result: int64 = 0;

    if unlikely(pg_add_s64_overflow(arg, 1, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8dec(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8dec);
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);
    let mut result: int64 = 0;

    if unlikely(pg_sub_s64_overflow(arg, 1, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    Int64GetDatum(result)
}

/*
 * These functions are exactly like int8inc/int8dec but are used for
 * aggregates that count only non-null values.  Since the functions are
 * declared strict, the null checks happen before we ever get here, and all we
 * need do is increment the state value.  We could actually make these pg_proc
 * entries point right at int8inc/int8dec, but then the opr_sanity regression
 * test would complain about mismatched entries for a built-in function.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8inc_any(fcinfo: FunctionCallInfo) -> Datum {
    int8inc(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8inc_float8_float8(fcinfo: FunctionCallInfo) -> Datum {
    int8inc(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8dec_any(fcinfo: FunctionCallInfo) -> Datum {
    int8dec(fcinfo)
}

/*
 * int8inc_support
 *		prosupport function for int8inc() and int8inc_any()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8inc_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;

    if IsA(rawreq, T_SupportRequestWFuncMonotonic) {
        let req: *mut SupportRequestWFuncMonotonic = rawreq as *mut SupportRequestWFuncMonotonic;
        let mut monotonic: MonotonicFunction = MONOTONICFUNC_NONE;
        let frameOptions: c_int = (*(*req).window_clause).frameOptions;

        /*
         * Because an EXCLUDE clauses in the window definition can exclude
         * rows that have previously been included in the aggregate result for
         * prior rows, this can break the monotonic properties that might
         * otherwise be guaranteed.  There's a narrow set of circumstances
         * that can be guaranteed, which we check for below.
         */
        if (frameOptions & FRAMEOPTION_EXCLUSION) != 0 {
            let wfunc: *mut WindowFunc = (*req).window_func;

            /*
             * To add handling for all valid monotonic cases with an EXCLUDE
             * clause is complex and likely not worth troubling over.  For
             * now, just bail unless we see EXCLUDE CURRENT ROW with COUNT(*)
             * and no FILTER.  Excluding the current row is fine when using
             * COUNT(*) as this always reduces the count by 1.  The same isn't
             * true for COUNY(ANY) as a NULL won't be counted, and a
             * subsequent non-NULL could make the count decrease.
             */
            if (frameOptions & FRAMEOPTION_EXCLUDE_CURRENT_ROW) == 0
                || (*wfunc).winfnoid != F_COUNT_ as Oid
                || !(*wfunc).aggfilter.is_null()
            {
                (*req).monotonic = MONOTONICFUNC_NONE;
                return PointerGetDatum(req);
            }
        }

        /* No ORDER BY clause and RANGE mode means all rows are peers. */
        if (*(*req).window_clause).orderClause == NIL && (frameOptions & FRAMEOPTION_RANGE) != 0 {
            monotonic = MONOTONICFUNC_BOTH;
        } else {
            /*
             * Otherwise take into account the frame options.  When the frame
             * bound is the start of the window then the resulting value can
             * never decrease, therefore is monotonically increasing
             */
            if (frameOptions & FRAMEOPTION_START_UNBOUNDED_PRECEDING) != 0 {
                monotonic |= MONOTONICFUNC_INCREASING;
            }

            /*
             * Likewise, if the frame bound is the end of the window then the
             * resulting value can never decrease.
             */
            if (frameOptions & FRAMEOPTION_END_UNBOUNDED_FOLLOWING) != 0 {
                monotonic |= MONOTONICFUNC_DECREASING;
            }
        }

        (*req).monotonic = monotonic;
        return PointerGetDatum(req);
    }

    if IsA(rawreq, T_SupportRequestSimplifyAggref) {
        let req: *mut SupportRequestSimplifyAggref = rawreq as *mut SupportRequestSimplifyAggref;
        let agg: *mut Aggref = (*req).aggref;

        /*
         * Check for COUNT(ANY) and try to convert to COUNT(*). The input
         * argument cannot be NULL, we can't have an ORDER BY / DISTINCT in
         * the aggregate, and agglevelsup must be 0.
         *
         * Technically COUNT(ANY) must have 1 arg, but be paranoid and check.
         */
        if (*agg).aggfnoid == F_COUNT_ANY as Oid && list_length((*agg).args) == 1 {
            let tle: *mut TargetEntry = *linitial((*agg).args) as *mut TargetEntry;
            let arg: *mut Expr = (*tle).expr;

            /* Check for unsupported cases */
            if (*agg).aggdistinct != NIL || (*agg).aggorder != NIL || (*agg).agglevelsup != 0 {
                return PointerGetDatum(null_mut::<c_void>());
            }

            /* If the arg isn't NULLable, do the conversion */
            if expr_is_nonnullable((*req).root, arg, NOTNULL_SOURCE_HASHTABLE) {
                let newagg: *mut Aggref;

                /* We don't expect these to have been set yet */
                Assert!((*agg).aggtransno == -1);
                Assert!((*agg).aggtranstype == InvalidOid);

                /* Convert COUNT(ANY) to COUNT(*) by making a new Aggref */
                newagg = makeNode::<Aggref>(T_Aggref);
                memcpy(
                    newagg as *mut c_void,
                    agg as *const c_void,
                    size_of::<Aggref>(),
                );
                (*newagg).aggfnoid = F_COUNT_ as Oid;

                /* count(*) has no args */
                (*newagg).aggargtypes = null_mut();
                (*newagg).args = null_mut();
                (*newagg).aggstar = true;
                (*newagg).location = -1;

                return PointerGetDatum(newagg);
            }
        }
    }

    PointerGetDatum(null_mut::<c_void>())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let result: int64;

    result = if arg1 > arg2 { arg1 } else { arg2 };

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let result: int64;

    result = if arg1 < arg2 { arg1 } else { arg2 };

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int84pl);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_add_s64_overflow(arg1, arg2 as int64, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int84mi);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_sub_s64_overflow(arg1, arg2 as int64, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int84mul);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_mul_s64_overflow(arg1, arg2 as int64, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int84div);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: int64;

    if arg2 == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
        /* ensure compiler realizes we mustn't reach the division (gcc bug) */
        /* PG_RETURN_NULL(); -- unreachable here: ereport(ERROR) has type ! */
    }

    /*
     * INT64_MIN / -1 is problematic, since the result can't be represented on
     * a two's-complement machine.  Some machines produce INT64_MIN, some
     * produce zero, some throw an exception.  We can dodge the problem by
     * recognizing that division by -1 is the same as negation.
     */
    if arg2 == -1 {
        if unlikely(arg1 == PG_INT64_MIN) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("bigint out of range")
            );
        }
        result = arg1.wrapping_neg();
        return Int64GetDatum(result);
    }

    /* No overflow is possible */

    result = arg1.wrapping_div(arg2 as int64);

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int48pl);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_add_s64_overflow(arg1 as int64, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int48mi);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_sub_s64_overflow(arg1 as int64, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int48mul);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_mul_s64_overflow(arg1 as int64, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int48div);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);

    if unlikely(arg2 == 0) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
        /* ensure compiler realizes we mustn't reach the division (gcc bug) */
        /* PG_RETURN_NULL(); -- unreachable here: ereport(ERROR) has type ! */
    }

    /* No overflow is possible */
    Int64GetDatum((arg1 as int64).wrapping_div(arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int82pl);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_add_s64_overflow(arg1, arg2 as int64, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int82mi);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_sub_s64_overflow(arg1, arg2 as int64, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int82mul);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_mul_s64_overflow(arg1, arg2 as int64, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int82div);
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let result: int64;

    if unlikely(arg2 == 0) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
        /* ensure compiler realizes we mustn't reach the division (gcc bug) */
        /* PG_RETURN_NULL(); -- unreachable here: ereport(ERROR) has type ! */
    }

    /*
     * INT64_MIN / -1 is problematic, since the result can't be represented on
     * a two's-complement machine.  Some machines produce INT64_MIN, some
     * produce zero, some throw an exception.  We can dodge the problem by
     * recognizing that division by -1 is the same as negation.
     */
    if arg2 == -1 {
        if unlikely(arg1 == PG_INT64_MIN) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("bigint out of range")
            );
        }
        result = arg1.wrapping_neg();
        return Int64GetDatum(result);
    }

    /* No overflow is possible */

    result = arg1.wrapping_div(arg2 as int64);

    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int28pl);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_add_s64_overflow(arg1 as int64, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int28mi);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_sub_s64_overflow(arg1 as int64, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int28mul);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);
    let mut result: int64 = 0;

    if unlikely(pg_mul_s64_overflow(arg1 as int64, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }
    Int64GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int28div);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);

    if unlikely(arg2 == 0) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DIVISION_BY_ZERO),
            errmsg!("division by zero")
        );
        /* ensure compiler realizes we mustn't reach the division (gcc bug) */
        /* PG_RETURN_NULL(); -- unreachable here: ereport(ERROR) has type ! */
    }

    /* No overflow is possible */
    Int64GetDatum((arg1 as int64).wrapping_div(arg2))
}

/*
 * Binary arithmetics
 *
 *		int8and		- returns arg1 & arg2
 *		int8or		- returns arg1 | arg2
 *		int8xor		- returns arg1 # arg2
 *		int8not		- returns ~arg1
 *		int8shl		- returns arg1 << arg2
 *		int8shr		- returns arg1 >> arg2
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8and(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);

    Int64GetDatum(arg1 & arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8or(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);

    Int64GetDatum(arg1 | arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8xor(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int64 = PG_GETARG_INT64(fcinfo, 1);

    Int64GetDatum(arg1 ^ arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8not(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);

    Int64GetDatum(!arg1)
}

/*
 * The shift count is any int32.  A count outside 0..63 is undefined in C;
 * the compiled C shifts with the CPU's 64-bit shift instruction, which on
 * both x86-64 (shl/sar) and arm64 (lslv/asrv) uses the count modulo 64.
 * wrapping_shl and wrapping_shr do the same.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8shl(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int64GetDatum(arg1.wrapping_shl(arg2 as u32))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8shr(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int64GetDatum(arg1.wrapping_shr(arg2 as u32))
}

/*----------------------------------------------------------
 *	Conversion operators.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int48(fcinfo: FunctionCallInfo) -> Datum {
    let arg: int32 = PG_GETARG_INT32(fcinfo, 0);

    Int64GetDatum(arg as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int84(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int84);
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);

    if unlikely(arg < PG_INT32_MIN as int64) || unlikely(arg > PG_INT32_MAX as int64) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    Int32GetDatum(arg as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int28(fcinfo: FunctionCallInfo) -> Datum {
    let arg: int16 = PG_GETARG_INT16(fcinfo, 0);

    Int64GetDatum(arg as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int82(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int82);
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);

    if unlikely(arg < PG_INT16_MIN as int64) || unlikely(arg > PG_INT16_MAX as int64) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }

    Int16GetDatum(arg as int16)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn i8tod(fcinfo: FunctionCallInfo) -> Datum {
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);
    let result: float8;

    result = arg as float8;

    Float8GetDatum(result)
}

/*
 * dtoi8()
 * Convert float8 to 8-byte integer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dtoi8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(dtoi8);
    let mut num: float8 = PG_GETARG_FLOAT8(fcinfo, 0);

    /*
     * Get rid of any fractional part in the input.  This is so we don't fail
     * on just-out-of-range values that would round into range.  Note
     * assumption that rint() will pass through a NaN or Inf unchanged.
     */
    num = rint(num);

    /* Range check */
    if unlikely(isnan(num) != 0 || !FLOAT8_FITS_IN_INT64(num)) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    /* in range: the check above leaves only values the conversion defines */
    Int64GetDatum(num as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn i8tof(fcinfo: FunctionCallInfo) -> Datum {
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);
    let result: float4;

    /* int64 to float, rounded once, as the C assignment converts */
    result = arg as float4;

    Float4GetDatum(result)
}

/*
 * ftoi8()
 * Convert float4 to 8-byte integer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftoi8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(ftoi8);
    let mut num: float4 = PG_GETARG_FLOAT4(fcinfo, 0);

    /*
     * Get rid of any fractional part in the input.  This is so we don't fail
     * on just-out-of-range values that would round into range.  Note
     * assumption that rint() will pass through a NaN or Inf unchanged.
     */
    /* rint() takes and returns a double; the result is stored back in float */
    num = rint(num as c_double) as float4;

    /* Range check */
    /* isnan() of a float: widening to double keeps a NaN a NaN */
    if unlikely(isnan(num as c_double) != 0 || !FLOAT4_FITS_IN_INT64(num)) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("bigint out of range")
        );
    }

    /* in range: the check above leaves only values the conversion defines */
    Int64GetDatum(num as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn i8tooid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(i8tooid);
    let arg: int64 = PG_GETARG_INT64(fcinfo, 0);

    if unlikely(arg < 0) || unlikely(arg > PG_UINT32_MAX as int64) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("OID out of range")
        );
    }

    ObjectIdGetDatum(arg as Oid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidtoi8(fcinfo: FunctionCallInfo) -> Datum {
    let arg: Oid = PG_GETARG_OID(fcinfo, 0);

    Int64GetDatum(arg as int64)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oidtooid8(fcinfo: FunctionCallInfo) -> Datum {
    let arg: Oid = PG_GETARG_OID(fcinfo, 0);

    ObjectId8GetDatum(arg as Oid8)
}

/*
 * non-persistent numeric series generator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_int8(fcinfo: FunctionCallInfo) -> Datum {
    generate_series_step_int8(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_step_int8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(generate_series_step_int8);
    let mut funcctx: *mut FuncCallContext;
    let mut fctx: *mut generate_series_fctx;
    let result: int64;
    let oldcontext: MemoryContext;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let start: int64 = PG_GETARG_INT64(fcinfo, 0);
        let finish: int64 = PG_GETARG_INT64(fcinfo, 1);
        let mut step: int64 = 1;

        /* see if we were given an explicit step size */
        if PG_NARGS(fcinfo) == 3 {
            step = PG_GETARG_INT64(fcinfo, 2);
        }
        if step == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("step size cannot equal zero")
            );
        }

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* allocate memory for user context */
        fctx = palloc_object::<generate_series_fctx>();

        /*
         * Use fctx to keep state from call to call. Seed current with the
         * original start value
         */
        (*fctx).current = start;
        (*fctx).finish = finish;
        (*fctx).step = step;

        (*funcctx).user_fctx = fctx as *mut c_void;
        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);

    /*
     * get the saved state and use current as the result for this iteration
     */
    fctx = (*funcctx).user_fctx as *mut generate_series_fctx;
    result = (*fctx).current;

    if ((*fctx).step > 0 && (*fctx).current <= (*fctx).finish)
        || ((*fctx).step < 0 && (*fctx).current >= (*fctx).finish)
    {
        /*
         * Increment current in preparation for next iteration. If next-value
         * computation overflows, this is the final result.
         */
        if pg_add_s64_overflow((*fctx).current, (*fctx).step, &raw mut (*fctx).current) {
            (*fctx).step = 0;
        }

        /* do when there is more left to send */
        SRF_RETURN_NEXT!(fcinfo, funcctx, Int64GetDatum(result));
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * Planner support function for generate_series(int8, int8 [, int8])
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_int8_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestRows) {
        /* Try to estimate the number of rows returned */
        let req: *mut SupportRequestRows = rawreq as *mut SupportRequestRows;

        if is_funcclause((*req).node) {
            /* be paranoid */
            let args: *mut List = (*((*req).node as *mut FuncExpr)).args;
            let arg1: *mut Node;
            let arg2: *mut Node;
            let arg3: *mut Node;

            /* We can use estimated argument values here */
            arg1 = estimate_expression_value((*req).root, *linitial(args) as *mut Node);
            arg2 = estimate_expression_value((*req).root, *lsecond(args) as *mut Node);
            if list_length(args) >= 3 {
                arg3 = estimate_expression_value((*req).root, *lthird(args) as *mut Node);
            } else {
                arg3 = null_mut();
            }

            /*
             * If any argument is constant NULL, we can safely assume that
             * zero rows are returned.  Otherwise, if they're all non-NULL
             * constants, we can calculate the number of rows that will be
             * returned.  Use double arithmetic to avoid overflow hazards.
             */
            if (IsA(arg1, T_Const) && (*(arg1 as *mut Const)).constisnull)
                || (IsA(arg2, T_Const) && (*(arg2 as *mut Const)).constisnull)
                || (!arg3.is_null() && IsA(arg3, T_Const) && (*(arg3 as *mut Const)).constisnull)
            {
                (*req).rows = 0 as c_double;
                ret = req as *mut Node;
            } else if IsA(arg1, T_Const)
                && IsA(arg2, T_Const)
                && (arg3.is_null() || IsA(arg3, T_Const))
            {
                let start: c_double;
                let finish: c_double;
                let step: c_double;

                start = DatumGetInt64((*(arg1 as *mut Const)).constvalue) as c_double;
                finish = DatumGetInt64((*(arg2 as *mut Const)).constvalue) as c_double;
                /* the conditional has type int64 (int64 and int), then double */
                step = (if !arg3.is_null() {
                    DatumGetInt64((*(arg3 as *mut Const)).constvalue)
                } else {
                    1 as int64
                }) as c_double;

                /* This equation works for either sign of step */
                if step != 0 as c_double {
                    (*req).rows = floor((finish - start + step) / step);
                    ret = req as *mut Node;
                }
            }
        }
    }

    PointerGetDatum(ret)
}
