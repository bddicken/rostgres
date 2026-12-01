/*-------------------------------------------------------------------------
 *
 * int.rs
 *	  Functions for the built-in integer types (except int8).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/int.rs
 *
 * Ported from int.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * OLD COMMENTS
 *		I/O routines:
 *		 int2in, int2out, int2recv, int2send
 *		 int4in, int4out, int4recv, int4send
 *		 int2vectorin, int2vectorout, int2vectorrecv, int2vectorsend
 *		Boolean operators:
 *		 inteq, intne, intlt, intle, intgt, intge
 *		Arithmetic operators:
 *		 intpl, intmi, int4mul, intdiv
 *
 *		Arithmetic operators:
 *		 intmod
 */

use core::ffi::{c_char, c_double, c_int, c_long, c_uchar, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{ERANGE, SHRT_MAX, SHRT_MIN, errno, floor, isspace, memcpy, strtol};
use pg_sys::*;

pg_check_decl!(int2in(_));
pg_check_decl!(int2out(_));
pg_check_decl!(int2recv(_));
pg_check_decl!(int2send(_));
pg_check_decl!(buildint2vector(_, _));
pg_check_decl!(int2vectorin(_));
pg_check_decl!(int2vectorout(_));
pg_check_decl!(int2vectorrecv(_));
pg_check_decl!(int2vectorsend(_));
pg_check_decl!(int4in(_));
pg_check_decl!(int4out(_));
pg_check_decl!(int4recv(_));
pg_check_decl!(int4send(_));
pg_check_decl!(i2toi4(_));
pg_check_decl!(i4toi2(_));
pg_check_decl!(int4_bool(_));
pg_check_decl!(bool_int4(_));
pg_check_decl!(int4eq(_));
pg_check_decl!(int4ne(_));
pg_check_decl!(int4lt(_));
pg_check_decl!(int4le(_));
pg_check_decl!(int4gt(_));
pg_check_decl!(int4ge(_));
pg_check_decl!(int2eq(_));
pg_check_decl!(int2ne(_));
pg_check_decl!(int2lt(_));
pg_check_decl!(int2le(_));
pg_check_decl!(int2gt(_));
pg_check_decl!(int2ge(_));
pg_check_decl!(int24eq(_));
pg_check_decl!(int24ne(_));
pg_check_decl!(int24lt(_));
pg_check_decl!(int24le(_));
pg_check_decl!(int24gt(_));
pg_check_decl!(int24ge(_));
pg_check_decl!(int42eq(_));
pg_check_decl!(int42ne(_));
pg_check_decl!(int42lt(_));
pg_check_decl!(int42le(_));
pg_check_decl!(int42gt(_));
pg_check_decl!(int42ge(_));
pg_check_decl!(in_range_int4_int4(_));
pg_check_decl!(in_range_int4_int2(_));
pg_check_decl!(in_range_int4_int8(_));
pg_check_decl!(in_range_int2_int4(_));
pg_check_decl!(in_range_int2_int2(_));
pg_check_decl!(in_range_int2_int8(_));
pg_check_decl!(int4um(_));
pg_check_decl!(int4up(_));
pg_check_decl!(int4pl(_));
pg_check_decl!(int4mi(_));
pg_check_decl!(int4mul(_));
pg_check_decl!(int4div(_));
pg_check_decl!(int4inc(_));
pg_check_decl!(int2um(_));
pg_check_decl!(int2up(_));
pg_check_decl!(int2pl(_));
pg_check_decl!(int2mi(_));
pg_check_decl!(int2mul(_));
pg_check_decl!(int2div(_));
pg_check_decl!(int24pl(_));
pg_check_decl!(int24mi(_));
pg_check_decl!(int24mul(_));
pg_check_decl!(int24div(_));
pg_check_decl!(int42pl(_));
pg_check_decl!(int42mi(_));
pg_check_decl!(int42mul(_));
pg_check_decl!(int42div(_));
pg_check_decl!(int4mod(_));
pg_check_decl!(int2mod(_));
pg_check_decl!(int4abs(_));
pg_check_decl!(int2abs(_));
pg_check_decl!(int4gcd(_));
pg_check_decl!(int4lcm(_));
pg_check_decl!(int2larger(_));
pg_check_decl!(int2smaller(_));
pg_check_decl!(int4larger(_));
pg_check_decl!(int4smaller(_));
pg_check_decl!(int4and(_));
pg_check_decl!(int4or(_));
pg_check_decl!(int4xor(_));
pg_check_decl!(int4shl(_));
pg_check_decl!(int4shr(_));
pg_check_decl!(int4not(_));
pg_check_decl!(int2and(_));
pg_check_decl!(int2or(_));
pg_check_decl!(int2xor(_));
pg_check_decl!(int2not(_));
pg_check_decl!(int2shl(_));
pg_check_decl!(int2shr(_));
pg_check_decl!(generate_series_int4(_));
pg_check_decl!(generate_series_step_int4(_));
pg_check_decl!(generate_series_int4_support(_));

/*
 * #define Int2VectorSize(n)	(offsetof(int2vector, values) + (n) * sizeof(int16))
 *
 * n is an int at every use; the multiplication converts it to size_t, and
 * the sum is a size_t, wrapping.
 */
fn Int2VectorSize(n: c_int) -> usize {
    offset_of!(int2vector, values).wrapping_add((n as usize).wrapping_mul(size_of::<int16>()))
}

/* Address of int2Array->values[n], through the flexible array member. */
unsafe fn values(int2Array: *const int2vector, n: c_int) -> *mut int16 {
    (&raw const (*int2Array).values)
        .cast::<int16>()
        .cast_mut()
        .offset(n as isize)
}

#[repr(C)]
struct generate_series_fctx {
    current: int32,
    finish: int32,
    step: int32,
}

/*****************************************************************************
 *	 USER I/O ROUTINES														 *
 *****************************************************************************/

/*
 *		int2in			- converts "num" to short
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2in(fcinfo: FunctionCallInfo) -> Datum {
    let num: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    Int16GetDatum(pg_strtoint16_safe(num, (*fcinfo).context))
}

/*
 *		int2out			- converts short to "num"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2out(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let result: *mut c_char = palloc(7) as *mut c_char; /* sign, 5 digits, '\0' */

    pg_itoa(arg1, result);
    CStringGetDatum(result)
}

/*
 *		int2recv			- converts external binary format to int2
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    Int16GetDatum(pq_getmsgint(buf, size_of::<int16>() as c_int) as int16)
}

/*
 *		int2send			- converts int2 to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2send(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint16(buf.as_mut_ptr(), arg1 as uint16);
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * construct int2vector given a raw array of int2s
 *
 * If int2s is NULL then caller must fill values[] afterward
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buildint2vector(int2s: *const int16, n: c_int) -> *mut int2vector {
    let result: *mut int2vector;

    result = palloc0(Int2VectorSize(n)) as *mut int2vector;

    if n > 0 && !int2s.is_null() {
        memcpy(
            values(result, 0) as *mut c_void,
            int2s as *const c_void,
            (n as usize).wrapping_mul(size_of::<int16>()),
        );
    }

    /*
     * Attach standard array header.  For historical reasons, we set the index
     * lower bound to 0 not 1.
     */
    SET_VARSIZE(result, Int2VectorSize(n));
    (*result).ndim = 1;
    (*result).dataoffset = 0; /* never any nulls */
    (*result).elemtype = INT2OID as Oid;
    (*result).dim1 = n;
    (*result).lbound1 = 0;

    result
}

/*
 * validate that an array object meets the restrictions of int2vector
 *
 * We need this because there are pathways by which a general int2[] array can
 * be cast to int2vector, allowing the type's restrictions to be violated.
 * All code that receives an int2vector as a SQL parameter should check this.
 */
unsafe fn check_valid_int2vector(int2Array: *const int2vector) {
    pg_func!(check_valid_int2vector);

    /*
     * We insist on ndim == 1 and dataoffset == 0 (that is, no nulls) because
     * otherwise the array's layout will not be what calling code expects.  We
     * needn't be picky about the index lower bound though.  Checking elemtype
     * is just paranoia.
     */
    if (*int2Array).ndim != 1
        || (*int2Array).dataoffset != 0
        || (*int2Array).elemtype != INT2OID as Oid
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("array is not a valid int2vector")
        );
    }
}

/*
 *		int2vectorin			- converts "num num ..." to internal form
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2vectorin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2vectorin);
    let mut intString: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let mut result: *mut int2vector;
    let mut nalloc: c_int;
    let mut n: c_int;

    nalloc = 32; /* arbitrary initial size guess */
    result = palloc0(Int2VectorSize(nalloc)) as *mut int2vector;

    /* for (n = 0;; n++) */
    n = 0;
    loop {
        let l: c_long;
        let mut endp: *mut c_char = null_mut();

        while *intString != 0 && isspace(*intString as c_uchar as c_int) != 0 {
            intString = intString.add(1);
        }
        if *intString == b'\0' as c_char {
            break;
        }

        if n >= nalloc {
            nalloc = nalloc.wrapping_mul(2);
            result = repalloc(result as *mut c_void, Int2VectorSize(nalloc)) as *mut int2vector;
        }

        *errno() = 0;
        l = strtol(intString, &raw mut endp, 10);

        if intString == endp {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid input syntax for type %s: \"%s\"",
                    c"smallint".as_ptr(),
                    intString
                )
            );
        }

        if *errno() == ERANGE || l < SHRT_MIN as c_long || l > SHRT_MAX as c_long {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!(
                    "value \"%s\" is out of range for type %s",
                    intString,
                    c"smallint".as_ptr()
                )
            );
        }

        if *endp != 0 && *endp != b' ' as c_char {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid input syntax for type %s: \"%s\"",
                    c"smallint".as_ptr(),
                    intString
                )
            );
        }

        *values(result, n) = l as int16;
        intString = endp;
        n += 1;
    }

    SET_VARSIZE(result, Int2VectorSize(n));
    (*result).ndim = 1;
    (*result).dataoffset = 0; /* never any nulls */
    (*result).elemtype = INT2OID as Oid;
    (*result).dim1 = n;
    (*result).lbound1 = 0;

    PointerGetDatum(result)
}

/*
 *		int2vectorout		- converts internal form to "num num ..."
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2vectorout(fcinfo: FunctionCallInfo) -> Datum {
    let int2Array: *mut int2vector = PG_GETARG_POINTER(fcinfo, 0) as *mut int2vector;
    let mut num: c_int;
    let nnums: c_int;
    let mut rp: *mut c_char;
    let result: *mut c_char;

    /* validate input before fetching dim1 */
    check_valid_int2vector(int2Array);
    nnums = (*int2Array).dim1;

    /* assumes sign, 5 digits, ' ' */
    /* the size is computed in int, wrapping, and converted to Size */
    result = palloc(nnums.wrapping_mul(7).wrapping_add(1) as Size) as *mut c_char;
    rp = result;
    num = 0;
    while num < nnums {
        if num != 0 {
            /* *rp++ = ' '; */
            *rp = b' ' as c_char;
            rp = rp.add(1);
        }
        rp = rp.offset(pg_itoa(*values(int2Array, num), rp) as isize);
        num += 1;
    }
    *rp = b'\0' as c_char;
    CStringGetDatum(result)
}

/*
 *		int2vectorrecv			- converts external binary format to int2vector
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2vectorrecv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2vectorrecv);
    LOCAL_FCINFO!(locfcinfo, 3);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let result: *mut int2vector;

    /* Address of locfcinfo->args[n]. */
    let args = |n: usize| -> *mut NullableDatum {
        (&raw mut (*locfcinfo).args).cast::<NullableDatum>().add(n)
    };

    /*
     * Normally one would call array_recv() using DirectFunctionCall3, but
     * that does not work since array_recv wants to cache some data using
     * fcinfo->flinfo->fn_extra.  So we need to pass it our own flinfo
     * parameter.
     */
    InitFunctionCallInfoData(
        locfcinfo,
        (*fcinfo).flinfo,
        3,
        InvalidOid,
        null_mut(),
        null_mut(),
    );

    (*args(0)).value = PointerGetDatum(buf);
    (*args(0)).isnull = false;
    (*args(1)).value = ObjectIdGetDatum(INT2OID as Oid);
    (*args(1)).isnull = false;
    (*args(2)).value = Int32GetDatum(-1);
    (*args(2)).isnull = false;

    result = DatumGetPointer(array_recv(locfcinfo)) as *mut int2vector;

    Assert!(!(*locfcinfo).isnull);

    /* sanity checks: int2vector must be 1-D, 0-based, no nulls */
    /* the ARR_ macros are applied to the int2vector as to an ArrayType */
    if ARR_NDIM(result as *const ArrayType) != 1
        || ARR_HASNULL(result as *const ArrayType)
        || ARR_ELEMTYPE(result as *const ArrayType) != INT2OID as Oid
        || *ARR_LBOUND(result as *const ArrayType).add(0) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid int2vector data")
        );
    }

    PointerGetDatum(result)
}

/*
 *		int2vectorsend			- converts int2vector to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2vectorsend(fcinfo: FunctionCallInfo) -> Datum {
    /* We don't do check_valid_int2vector, since array_send won't care */
    array_send(fcinfo)
}

/*****************************************************************************
 *	 PUBLIC ROUTINES														 *
 *****************************************************************************/

/*
 *		int4in			- converts "num" to int4
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4in(fcinfo: FunctionCallInfo) -> Datum {
    let num: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    Int32GetDatum(pg_strtoint32_safe(num, (*fcinfo).context))
}

/*
 *		int4out			- converts int4 to "num"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4out(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let result: *mut c_char = palloc(12) as *mut c_char; /* sign, 10 digits, '\0' */

    pg_ltoa(arg1, result);
    CStringGetDatum(result)
}

/*
 *		int4recv			- converts external binary format to int4
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;

    Int32GetDatum(pq_getmsgint(buf, size_of::<int32>() as c_int) as int32)
}

/*
 *		int4send			- converts int4 to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4send(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), arg1 as uint32);
    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 *		===================
 *		CONVERSION ROUTINES
 *		===================
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn i2toi4(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);

    Int32GetDatum(arg1 as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn i4toi2(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(i4toi2);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);

    if unlikely(arg1 < SHRT_MIN) || unlikely(arg1 > SHRT_MAX) {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }

    Int16GetDatum(arg1 as int16)
}

/* Cast int4 -> bool */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4_bool(fcinfo: FunctionCallInfo) -> Datum {
    if PG_GETARG_INT32(fcinfo, 0) == 0 {
        BoolGetDatum(false)
    } else {
        BoolGetDatum(true)
    }
}

/* Cast bool -> int4 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bool_int4(fcinfo: FunctionCallInfo) -> Datum {
    if !PG_GETARG_BOOL(fcinfo, 0) {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(1)
    }
}

/*
 *		============================
 *		COMPARISON OPERATOR ROUTINES
 *		============================
 */

/*
 *		inteq			- returns 1 iff arg1 == arg2
 *		intne			- returns 1 iff arg1 != arg2
 *		intlt			- returns 1 iff arg1 < arg2
 *		intle			- returns 1 iff arg1 <= arg2
 *		intgt			- returns 1 iff arg1 > arg2
 *		intge			- returns 1 iff arg1 >= arg2
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 == arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 != arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 < arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 <= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 > arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 >= arg2)
}

/*
 * In the int2 functions below the operands are promoted to int, which does
 * not change the result of a comparison.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 == arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 != arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 < arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 <= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 > arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 >= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 as int32 == arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 as int32 != arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum((arg1 as int32) < arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 as int32 <= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 as int32 > arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    BoolGetDatum(arg1 as int32 >= arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42eq(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 == arg2 as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42ne(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 != arg2 as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42lt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 < arg2 as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42le(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 <= arg2 as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42gt(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 > arg2 as int32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42ge(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    BoolGetDatum(arg1 >= arg2 as int32)
}

/*----------------------------------------------------------
 *	in_range functions for int4 and int2,
 *	including cross-data-type comparisons.
 *
 *	Note: we provide separate intN_int8 functions for performance
 *	reasons.  This forces also providing intN_int2, else cases with a
 *	smallint offset value would fail to resolve which function to use.
 *	But that's an unlikely situation, so don't duplicate code for it.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_int4_int4(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_int4_int4);
    let val: int32 = PG_GETARG_INT32(fcinfo, 0);
    let base: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut offset: int32 = PG_GETARG_INT32(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let mut sum: int32 = 0;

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

    if unlikely(pg_add_s32_overflow(base, offset, &raw mut sum)) {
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_int4_int2(fcinfo: FunctionCallInfo) -> Datum {
    /* Doesn't seem worth duplicating code for, so just invoke int4_int4 */
    DirectFunctionCall5(
        in_range_int4_int4,
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        Int32GetDatum(PG_GETARG_INT16(fcinfo, 2) as int32),
        PG_GETARG_DATUM(fcinfo, 3),
        PG_GETARG_DATUM(fcinfo, 4),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_int4_int8(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_int4_int8);
    /* We must do all the math in int64 */
    let val: int64 = PG_GETARG_INT32(fcinfo, 0) as int64;
    let base: int64 = PG_GETARG_INT32(fcinfo, 1) as int64;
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_int2_int4(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(in_range_int2_int4);
    /* We must do all the math in int32 */
    let val: int32 = PG_GETARG_INT16(fcinfo, 0) as int32;
    let base: int32 = PG_GETARG_INT16(fcinfo, 1) as int32;
    let mut offset: int32 = PG_GETARG_INT32(fcinfo, 2);
    let sub: bool = PG_GETARG_BOOL(fcinfo, 3);
    let less: bool = PG_GETARG_BOOL(fcinfo, 4);
    let mut sum: int32 = 0;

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

    if unlikely(pg_add_s32_overflow(base, offset, &raw mut sum)) {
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_int2_int2(fcinfo: FunctionCallInfo) -> Datum {
    /* Doesn't seem worth duplicating code for, so just invoke int2_int4 */
    DirectFunctionCall5(
        in_range_int2_int4,
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
        Int32GetDatum(PG_GETARG_INT16(fcinfo, 2) as int32),
        PG_GETARG_DATUM(fcinfo, 3),
        PG_GETARG_DATUM(fcinfo, 4),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_range_int2_int8(fcinfo: FunctionCallInfo) -> Datum {
    /* Doesn't seem worth duplicating code for, so just invoke int4_int8 */
    DirectFunctionCall5(
        in_range_int4_int8,
        Int32GetDatum(PG_GETARG_INT16(fcinfo, 0) as int32),
        Int32GetDatum(PG_GETARG_INT16(fcinfo, 1) as int32),
        PG_GETARG_DATUM(fcinfo, 2),
        PG_GETARG_DATUM(fcinfo, 3),
        PG_GETARG_DATUM(fcinfo, 4),
    )
}

/*
 *		int[24]pl		- returns arg1 + arg2
 *		int[24]mi		- returns arg1 - arg2
 *		int[24]mul		- returns arg1 * arg2
 *		int[24]div		- returns arg1 / arg2
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4um(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4um);
    let arg: int32 = PG_GETARG_INT32(fcinfo, 0);

    if unlikely(arg == PG_INT32_MIN) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(arg.wrapping_neg())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4up(fcinfo: FunctionCallInfo) -> Datum {
    let arg: int32 = PG_GETARG_INT32(fcinfo, 0);

    Int32GetDatum(arg)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4pl);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_add_s32_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4mi);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_sub_s32_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4mul);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_mul_s32_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4div);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: int32;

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
     * INT_MIN / -1 is problematic, since the result can't be represented on a
     * two's-complement machine.  Some machines produce INT_MIN, some produce
     * zero, some throw an exception.  We can dodge the problem by recognizing
     * that division by -1 is the same as negation.
     */
    if arg2 == -1 {
        if unlikely(arg1 == PG_INT32_MIN) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("integer out of range")
            );
        }
        result = arg1.wrapping_neg();
        return Int32GetDatum(result);
    }

    /* No overflow is possible */

    result = arg1.wrapping_div(arg2);

    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4inc(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4inc);
    let arg: int32 = PG_GETARG_INT32(fcinfo, 0);
    let mut result: int32 = 0;

    if unlikely(pg_add_s32_overflow(arg, 1, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2um(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2um);
    let arg: int16 = PG_GETARG_INT16(fcinfo, 0);

    if unlikely(arg as c_int == PG_INT16_MIN) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }
    /* -arg is computed in int and converted to int16 by the return */
    Int16GetDatum((arg as c_int).wrapping_neg() as int16)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2up(fcinfo: FunctionCallInfo) -> Datum {
    let arg: int16 = PG_GETARG_INT16(fcinfo, 0);

    Int16GetDatum(arg)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2pl);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int16 = 0;

    if unlikely(pg_add_s16_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }
    Int16GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2mi);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int16 = 0;

    if unlikely(pg_sub_s16_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }
    Int16GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2mul);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int16 = 0;

    if unlikely(pg_mul_s16_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }

    Int16GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2div);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let result: int16;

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
     * SHRT_MIN / -1 is problematic, since the result can't be represented on
     * a two's-complement machine.  Some machines produce SHRT_MIN, some
     * produce zero, some throw an exception.  We can dodge the problem by
     * recognizing that division by -1 is the same as negation.
     */
    if arg2 == -1 {
        if unlikely(arg1 as c_int == PG_INT16_MIN) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("smallint out of range")
            );
        }
        /* -arg1 is computed in int and converted to int16 by the assignment */
        result = (arg1 as c_int).wrapping_neg() as int16;
        return Int16GetDatum(result);
    }

    /* No overflow is possible */

    /* computed in int, and converted to int16 by the assignment */
    result = (arg1 as c_int).wrapping_div(arg2 as c_int) as int16;

    Int16GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int24pl);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_add_s32_overflow(arg1 as int32, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int24mi);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_sub_s32_overflow(arg1 as int32, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int24mul);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_mul_s32_overflow(arg1 as int32, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int24div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int24div);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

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
    Int32GetDatum((arg1 as int32).wrapping_div(arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42pl(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int42pl);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_add_s32_overflow(arg1, arg2 as int32, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42mi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int42mi);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_sub_s32_overflow(arg1, arg2 as int32, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42mul(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int42mul);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let mut result: int32 = 0;

    if unlikely(pg_mul_s32_overflow(arg1, arg2 as int32, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int42div(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int42div);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);
    let result: int32;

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
     * INT_MIN / -1 is problematic, since the result can't be represented on a
     * two's-complement machine.  Some machines produce INT_MIN, some produce
     * zero, some throw an exception.  We can dodge the problem by recognizing
     * that division by -1 is the same as negation.
     */
    if arg2 == -1 {
        if unlikely(arg1 == PG_INT32_MIN) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("integer out of range")
            );
        }
        result = arg1.wrapping_neg();
        return Int32GetDatum(result);
    }

    /* No overflow is possible */

    result = arg1.wrapping_div(arg2 as int32);

    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4mod(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4mod);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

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
     * Some machines throw a floating-point exception for INT_MIN % -1, which
     * is a bit silly since the correct answer is perfectly well-defined,
     * namely zero.
     */
    if arg2 == -1 {
        return Int32GetDatum(0);
    }

    /* No overflow is possible */

    Int32GetDatum(arg1.wrapping_rem(arg2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2mod(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2mod);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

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
     * Some machines throw a floating-point exception for INT_MIN % -1, which
     * is a bit silly since the correct answer is perfectly well-defined,
     * namely zero.  (It's not clear this ever happens when dealing with
     * int16, but we might as well have the test for safety.)
     */
    if arg2 == -1 {
        return Int16GetDatum(0);
    }

    /* No overflow is possible */

    /* computed in int, and converted to int16 by the return */
    Int16GetDatum((arg1 as c_int).wrapping_rem(arg2 as c_int) as int16)
}

/*
 * int[24]abs()
 * Absolute value
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4abs(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4abs);
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let result: int32;

    if unlikely(arg1 == PG_INT32_MIN) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }
    result = if arg1 < 0 { arg1.wrapping_neg() } else { arg1 };
    Int32GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2abs(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int2abs);
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let result: int16;

    if unlikely(arg1 as c_int == PG_INT16_MIN) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("smallint out of range")
        );
    }
    /* the conditional has type int, converted to int16 by the assignment */
    result = (if arg1 < 0 {
        (arg1 as c_int).wrapping_neg()
    } else {
        arg1 as c_int
    }) as int16;
    Int16GetDatum(result)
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
 * Special care must be taken if either input is INT_MIN --- gcd(0, INT_MIN),
 * gcd(INT_MIN, 0) and gcd(INT_MIN, INT_MIN) are all equal to abs(INT_MIN),
 * which cannot be represented as a 32-bit signed integer.
 */
unsafe fn int4gcd_internal(mut arg1: int32, mut arg2: int32) -> int32 {
    pg_func!(int4gcd_internal);
    let mut swap: int32;
    let a1: int32;
    let a2: int32;

    /*
     * Put the greater absolute value in arg1.
     *
     * This would happen automatically in the loop below, but avoids an
     * expensive modulo operation, and simplifies the special-case handling
     * for INT_MIN below.
     *
     * We do this in negative space in order to handle INT_MIN.
     */
    a1 = if arg1 < 0 { arg1 } else { arg1.wrapping_neg() };
    a2 = if arg2 < 0 { arg2 } else { arg2.wrapping_neg() };
    if a1 > a2 {
        swap = arg1;
        arg1 = arg2;
        arg2 = swap;
    }

    /* Special care needs to be taken with INT_MIN.  See comments above. */
    if arg1 == PG_INT32_MIN {
        if arg2 == 0 || arg2 == PG_INT32_MIN {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("integer out of range")
            );
        }

        /*
         * Some machines throw a floating-point exception for INT_MIN % -1,
         * which is a bit silly since the correct answer is perfectly
         * well-defined, namely zero.  Guard against this and just return the
         * result, gcd(INT_MIN, -1) = 1.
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
     * Make sure the result is positive. (We know we don't have INT_MIN
     * anymore).
     */
    if arg1 < 0 {
        arg1 = arg1.wrapping_neg();
    }

    arg1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4gcd(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let result: int32;

    result = int4gcd_internal(arg1, arg2);

    Int32GetDatum(result)
}

/*
 * Least Common Multiple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4lcm(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4lcm);
    let mut arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);
    let gcd: int32;
    let mut result: int32 = 0;

    /*
     * Handle lcm(x, 0) = lcm(0, x) = 0 as a special case.  This prevents a
     * division-by-zero error below when x is zero, and an overflow error from
     * the GCD computation when x = INT_MIN.
     */
    if arg1 == 0 || arg2 == 0 {
        return Int32GetDatum(0);
    }

    /* lcm(x, y) = abs(x / gcd(x, y) * y) */
    gcd = int4gcd_internal(arg1, arg2);
    arg1 = arg1.wrapping_div(gcd);

    if unlikely(pg_mul_s32_overflow(arg1, arg2, &raw mut result)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    /* If the result is INT_MIN, it cannot be represented. */
    if unlikely(result == PG_INT32_MIN) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("integer out of range")
        );
    }

    if result < 0 {
        result = result.wrapping_neg();
    }

    Int32GetDatum(result)
}

/*
 * In int2larger and int2smaller the conditional has type int (the operands
 * are promoted), converted back to int16 by the return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    Int16GetDatum(if arg1 > arg2 { arg1 } else { arg2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    Int16GetDatum(if arg1 < arg2 { arg1 } else { arg2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4larger(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int32GetDatum(if arg1 > arg2 { arg1 } else { arg2 })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4smaller(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int32GetDatum(if arg1 < arg2 { arg1 } else { arg2 })
}

/*
 * Bit-pushing operators
 *
 *		int[24]and		- returns arg1 & arg2
 *		int[24]or		- returns arg1 | arg2
 *		int[24]xor		- returns arg1 # arg2
 *		int[24]not		- returns ~arg1
 *		int[24]shl		- returns arg1 << arg2
 *		int[24]shr		- returns arg1 >> arg2
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4and(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int32GetDatum(arg1 & arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4or(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int32GetDatum(arg1 | arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4xor(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int32GetDatum(arg1 ^ arg2)
}

/*
 * The shift count is any int32.  A count outside 0..31 is undefined in C;
 * the compiled C shifts with the CPU's 32-bit shift instruction, which on
 * both x86-64 (shl/sar) and arm64 (lslv/asrv) uses the count modulo 32.
 * wrapping_shl and wrapping_shr do the same.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4shl(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int32GetDatum(arg1.wrapping_shl(arg2 as u32))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4shr(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int32GetDatum(arg1.wrapping_shr(arg2 as u32))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4not(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int32 = PG_GETARG_INT32(fcinfo, 0);

    Int32GetDatum(!arg1)
}

/*
 * In the int2 bit operators the operands are promoted to int, and the int
 * result is converted back to int16 by the return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2and(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    Int16GetDatum((arg1 as c_int & arg2 as c_int) as int16)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2or(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    Int16GetDatum((arg1 as c_int | arg2 as c_int) as int16)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2xor(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int16 = PG_GETARG_INT16(fcinfo, 1);

    Int16GetDatum((arg1 as c_int ^ arg2 as c_int) as int16)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2not(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);

    Int16GetDatum(!(arg1 as c_int) as int16)
}

/*
 * arg1 is promoted to int and shifted as an int, so the count is taken
 * modulo 32 as in int4shl, and the result is truncated to int16.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2shl(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int16GetDatum((arg1 as c_int).wrapping_shl(arg2 as u32) as int16)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int2shr(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: int16 = PG_GETARG_INT16(fcinfo, 0);
    let arg2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Int16GetDatum((arg1 as c_int).wrapping_shr(arg2 as u32) as int16)
}

/*
 * non-persistent numeric series generator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_int4(fcinfo: FunctionCallInfo) -> Datum {
    generate_series_step_int4(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_step_int4(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(generate_series_step_int4);
    let mut funcctx: *mut FuncCallContext;
    let mut fctx: *mut generate_series_fctx;
    let result: int32;
    let oldcontext: MemoryContext;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let start: int32 = PG_GETARG_INT32(fcinfo, 0);
        let finish: int32 = PG_GETARG_INT32(fcinfo, 1);
        let mut step: int32 = 1;

        /* see if we were given an explicit step size */
        if PG_NARGS(fcinfo) == 3 {
            step = PG_GETARG_INT32(fcinfo, 2);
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
        if pg_add_s32_overflow((*fctx).current, (*fctx).step, &raw mut (*fctx).current) {
            (*fctx).step = 0;
        }

        /* do when there is more left to send */
        SRF_RETURN_NEXT!(fcinfo, funcctx, Int32GetDatum(result));
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * Planner support function for generate_series(int4, int4 [, int4])
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_series_int4_support(fcinfo: FunctionCallInfo) -> Datum {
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

                start = DatumGetInt32((*(arg1 as *mut Const)).constvalue) as c_double;
                finish = DatumGetInt32((*(arg2 as *mut Const)).constvalue) as c_double;
                /* the conditional has type int32, then double */
                step = (if !arg3.is_null() {
                    DatumGetInt32((*(arg3 as *mut Const)).constvalue)
                } else {
                    1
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
