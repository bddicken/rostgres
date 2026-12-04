/*-------------------------------------------------------------------------
 *
 * nbtcompare.rs
 *	  Comparison functions for btree access method.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/nbtree/nbtcompare.rs
 *
 * Ported from nbtcompare.c.
 *
 * NOTES
 *
 *	These functions are stored in pg_amproc.  For each operator class
 *	defined on btrees, they compute
 *
 *				compare(a, b):
 *						< 0 if a < b,
 *						= 0 if a == b,
 *						> 0 if a > b.
 *
 *	The result is always an int32 regardless of the input datatype.
 *
 *	Although any negative int32 is acceptable for reporting "<",
 *	and any positive int32 is acceptable for reporting ">", routines
 *	that work on 32-bit or wider datatypes can't just return "a - b".
 *	That could overflow and give the wrong answer.
 *
 *	NOTE: it is critical that the comparison function impose a total order
 *	on all non-NULL values of the data type, and that the datatype's
 *	boolean comparison operators (= < >= etc) yield results consistent
 *	with the comparison routine.  Otherwise bad behavior may ensue.
 *	(For example, the comparison operators must NOT punt when faced with
 *	NAN or other funny values; you must devise some collation sequence for
 *	all such values.)  If the datatype is not trivial, this is most
 *	reliably done by having the boolean operators invoke the same
 *	three-way comparison code that the btree function does.  Therefore,
 *	this file contains only btree support for "trivial" datatypes ---
 *	all others are in the /utils/adt/ files that implement their datatypes.
 *
 *	NOTE: these routines must not leak memory, since memory allocated
 *	during an index access won't be recovered till end of query.  This
 *	primarily affects comparison routines for toastable datatypes;
 *	they have to be careful to free any detoasted copy of an input datum.
 *
 *	NOTE: we used to forbid comparison functions from returning INT_MIN,
 *	but that proves to be too error-prone because some platforms' versions
 *	of memcmp() etc can return INT_MIN.  As a means of stress-testing
 *	callers, this file can be compiled with STRESS_SORT_INT_MIN defined
 *	to cause many of these functions to return INT_MIN or INT_MAX instead of
 *	their customary -1/+1.  For production, though, that's not a good idea
 *	since users or third-party code might expect the traditional results.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};

use pg_sys::libc::UCHAR_MAX;
#[cfg(STRESS_SORT_INT_MIN)]
use pg_sys::libc::{INT_MAX, INT_MIN};
use pg_sys::*;

pg_check_decl!(btboolcmp(_));
pg_check_decl!(btboolskipsupport(_));
pg_check_decl!(btint2cmp(_));
pg_check_decl!(btint2sortsupport(_));
pg_check_decl!(btint2skipsupport(_));
pg_check_decl!(btint4cmp(_));
pg_check_decl!(btint4sortsupport(_));
pg_check_decl!(btint4skipsupport(_));
pg_check_decl!(btint8cmp(_));
pg_check_decl!(btint8sortsupport(_));
pg_check_decl!(btint8skipsupport(_));
pg_check_decl!(btint48cmp(_));
pg_check_decl!(btint84cmp(_));
pg_check_decl!(btint24cmp(_));
pg_check_decl!(btint42cmp(_));
pg_check_decl!(btint28cmp(_));
pg_check_decl!(btint82cmp(_));
pg_check_decl!(btoidcmp(_));
pg_check_decl!(btoidsortsupport(_));
pg_check_decl!(btoidskipsupport(_));
pg_check_decl!(btoid8cmp(_));
pg_check_decl!(btoid8sortsupport(_));
pg_check_decl!(btoid8skipsupport(_));
pg_check_decl!(btoidvectorcmp(_));
pg_check_decl!(btcharcmp(_));
pg_check_decl!(btcharskipsupport(_));

#[cfg(STRESS_SORT_INT_MIN)]
const A_LESS_THAN_B: c_int = INT_MIN;
#[cfg(STRESS_SORT_INT_MIN)]
const A_GREATER_THAN_B: c_int = INT_MAX;
/* #else */
#[cfg(not(STRESS_SORT_INT_MIN))]
const A_LESS_THAN_B: c_int = -1;
#[cfg(not(STRESS_SORT_INT_MIN))]
const A_GREATER_THAN_B: c_int = 1;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btboolcmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: bool = PG_GETARG_BOOL(fcinfo, 0);
    let b: bool = PG_GETARG_BOOL(fcinfo, 1);

    Int32GetDatum((a as int32).wrapping_sub(b as int32))
}

#[allow(unused_variables)]
unsafe extern "C" fn bool_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let bexisting: bool = DatumGetBool(existing);

    if !bexisting {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    /* bool - 1 is an int, converted to bool by the call */
    BoolGetDatum((bexisting as c_int - 1) != 0)
}

#[allow(unused_variables)]
unsafe extern "C" fn bool_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let bexisting: bool = DatumGetBool(existing);

    if bexisting {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    /* bool + 1 is an int, converted to bool by the call */
    BoolGetDatum((bexisting as c_int + 1) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btboolskipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(bool_decrement);
    (*sksup).increment = Some(bool_increment);
    (*sksup).low_elem = BoolGetDatum(false);
    (*sksup).high_elem = BoolGetDatum(true);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint2cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int16 = PG_GETARG_INT16(fcinfo, 0);
    let b: int16 = PG_GETARG_INT16(fcinfo, 1);

    Int32GetDatum((a as int32).wrapping_sub(b as int32))
}

#[allow(unused_variables)]
unsafe extern "C" fn btint2fastcmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let a: int16 = DatumGetInt16(x);
    let b: int16 = DatumGetInt16(y);

    (a as c_int).wrapping_sub(b as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint2sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(btint2fastcmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[allow(unused_variables)]
unsafe extern "C" fn int2_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let iexisting: int16 = DatumGetInt16(existing);

    if iexisting == PG_INT16_MIN as int16 {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    /* int16 - 1, in int; not PG_INT16_MIN here */
    Int16GetDatum((iexisting as c_int - 1) as int16)
}

#[allow(unused_variables)]
unsafe extern "C" fn int2_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let iexisting: int16 = DatumGetInt16(existing);

    if iexisting == PG_INT16_MAX as int16 {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    /* int16 + 1, in int; not PG_INT16_MAX here */
    Int16GetDatum((iexisting as c_int + 1) as int16)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint2skipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(int2_decrement);
    (*sksup).increment = Some(int2_increment);
    (*sksup).low_elem = Int16GetDatum(PG_INT16_MIN as int16);
    (*sksup).high_elem = Int16GetDatum(PG_INT16_MAX as int16);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint4cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int32 = PG_GETARG_INT32(fcinfo, 0);
    let b: int32 = PG_GETARG_INT32(fcinfo, 1);

    if a > b {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a == b {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint4sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(ssup_datum_int32_cmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[allow(unused_variables)]
unsafe extern "C" fn int4_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let iexisting: int32 = DatumGetInt32(existing);

    if iexisting == PG_INT32_MIN {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    /* not PG_INT32_MIN here */
    Int32GetDatum(iexisting - 1)
}

#[allow(unused_variables)]
unsafe extern "C" fn int4_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let iexisting: int32 = DatumGetInt32(existing);

    if iexisting == PG_INT32_MAX {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    /* not PG_INT32_MAX here */
    Int32GetDatum(iexisting + 1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint4skipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(int4_decrement);
    (*sksup).increment = Some(int4_increment);
    (*sksup).low_elem = Int32GetDatum(PG_INT32_MIN);
    (*sksup).high_elem = Int32GetDatum(PG_INT32_MAX);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint8cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int64 = PG_GETARG_INT64(fcinfo, 0);
    let b: int64 = PG_GETARG_INT64(fcinfo, 1);

    if a > b {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a == b {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint8sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(ssup_datum_signed_cmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[allow(unused_variables)]
unsafe extern "C" fn int8_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let iexisting: int64 = DatumGetInt64(existing);

    if iexisting == PG_INT64_MIN {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    /* not PG_INT64_MIN here */
    Int64GetDatum(iexisting - 1)
}

#[allow(unused_variables)]
unsafe extern "C" fn int8_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let iexisting: int64 = DatumGetInt64(existing);

    if iexisting == PG_INT64_MAX {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    /* not PG_INT64_MAX here */
    Int64GetDatum(iexisting + 1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint8skipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(int8_decrement);
    (*sksup).increment = Some(int8_increment);
    (*sksup).low_elem = Int64GetDatum(PG_INT64_MIN);
    (*sksup).high_elem = Int64GetDatum(PG_INT64_MAX);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint48cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int32 = PG_GETARG_INT32(fcinfo, 0);
    let b: int64 = PG_GETARG_INT64(fcinfo, 1);

    /* the comparison is made in int64 */
    if a as int64 > b {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a as int64 == b {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint84cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int64 = PG_GETARG_INT64(fcinfo, 0);
    let b: int32 = PG_GETARG_INT32(fcinfo, 1);

    /* the comparison is made in int64 */
    if a > b as int64 {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a == b as int64 {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint24cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int16 = PG_GETARG_INT16(fcinfo, 0);
    let b: int32 = PG_GETARG_INT32(fcinfo, 1);

    /* the comparison is made in int */
    if (a as c_int) > (b as c_int) {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a as c_int == b as c_int {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint42cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int32 = PG_GETARG_INT32(fcinfo, 0);
    let b: int16 = PG_GETARG_INT16(fcinfo, 1);

    /* the comparison is made in int */
    if (a as c_int) > (b as c_int) {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a as c_int == b as c_int {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint28cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int16 = PG_GETARG_INT16(fcinfo, 0);
    let b: int64 = PG_GETARG_INT64(fcinfo, 1);

    /* the comparison is made in int64 */
    if a as int64 > b {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a as int64 == b {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btint82cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: int64 = PG_GETARG_INT64(fcinfo, 0);
    let b: int16 = PG_GETARG_INT16(fcinfo, 1);

    /* the comparison is made in int64 */
    if a > b as int64 {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a == b as int64 {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btoidcmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    if a > b {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a == b {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

#[allow(unused_variables)]
unsafe extern "C" fn btoidfastcmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let a: Oid = DatumGetObjectId(x);
    let b: Oid = DatumGetObjectId(y);

    if a > b {
        A_GREATER_THAN_B
    } else if a == b {
        0
    } else {
        A_LESS_THAN_B
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btoidsortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(btoidfastcmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[allow(unused_variables)]
unsafe extern "C" fn oid_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let oexisting: Oid = DatumGetObjectId(existing);

    if oexisting == InvalidOid {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    /* not InvalidOid here */
    ObjectIdGetDatum(oexisting - 1)
}

#[allow(unused_variables)]
unsafe extern "C" fn oid_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let oexisting: Oid = DatumGetObjectId(existing);

    if oexisting == OID_MAX {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    /* not OID_MAX here */
    ObjectIdGetDatum(oexisting + 1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btoidskipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(oid_decrement);
    (*sksup).increment = Some(oid_increment);
    (*sksup).low_elem = ObjectIdGetDatum(InvalidOid);
    (*sksup).high_elem = ObjectIdGetDatum(OID_MAX);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btoid8cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid8 = PG_GETARG_OID8(fcinfo, 0);
    let b: Oid8 = PG_GETARG_OID8(fcinfo, 1);

    if a > b {
        Int32GetDatum(A_GREATER_THAN_B)
    } else if a == b {
        Int32GetDatum(0)
    } else {
        Int32GetDatum(A_LESS_THAN_B)
    }
}

/*
 * The same code as tuplesort.c's ssup_datum_unsigned_cmp, whose address
 * tuplesort compares; it stays in this crate (port/RULES.md, section 3).
 */
#[allow(unused_variables)]
unsafe extern "C" fn btoid8fastcmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let a: Oid8 = DatumGetObjectId8(x);
    let b: Oid8 = DatumGetObjectId8(y);

    if a > b {
        A_GREATER_THAN_B
    } else if a == b {
        0
    } else {
        A_LESS_THAN_B
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btoid8sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(btoid8fastcmp);
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[allow(unused_variables)]
unsafe extern "C" fn oid8_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let oexisting: Oid8 = DatumGetObjectId8(existing);

    if oexisting == InvalidOid8 {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    /* not InvalidOid8 here */
    ObjectId8GetDatum(oexisting - 1)
}

#[allow(unused_variables)]
unsafe extern "C" fn oid8_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let oexisting: Oid8 = DatumGetObjectId8(existing);

    if oexisting == OID8_MAX {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    /* not OID8_MAX here */
    ObjectId8GetDatum(oexisting + 1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btoid8skipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(oid8_decrement);
    (*sksup).increment = Some(oid8_increment);
    (*sksup).low_elem = ObjectId8GetDatum(InvalidOid8);
    (*sksup).high_elem = ObjectId8GetDatum(OID8_MAX);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btoidvectorcmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: *mut oidvector = PG_GETARG_POINTER(fcinfo, 0) as *mut oidvector;
    let b: *mut oidvector = PG_GETARG_POINTER(fcinfo, 1) as *mut oidvector;
    let mut i: c_int;
    let avalues: *const Oid = &raw const (*a).values as *const Oid;
    let bvalues: *const Oid = &raw const (*b).values as *const Oid;

    check_valid_oidvector(a);
    check_valid_oidvector(b);

    /* We arbitrarily choose to sort first by vector length */
    if (*a).dim1 != (*b).dim1 {
        return Int32GetDatum((*a).dim1.wrapping_sub((*b).dim1));
    }

    i = 0;
    while i < (*a).dim1 {
        if *avalues.offset(i as isize) != *bvalues.offset(i as isize) {
            if *avalues.offset(i as isize) > *bvalues.offset(i as isize) {
                return Int32GetDatum(A_GREATER_THAN_B);
            } else {
                return Int32GetDatum(A_LESS_THAN_B);
            }
        }
        i += 1;
    }
    Int32GetDatum(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btcharcmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: c_char = PG_GETARG_CHAR(fcinfo, 0);
    let b: c_char = PG_GETARG_CHAR(fcinfo, 1);

    /* Be careful to compare chars as unsigned */
    Int32GetDatum((a as uint8 as int32).wrapping_sub(b as uint8 as int32))
}

#[allow(unused_variables)]
unsafe extern "C" fn char_decrement(rel: Relation, existing: Datum, underflow: *mut bool) -> Datum {
    let cexisting: uint8 = DatumGetUInt8(existing);

    if cexisting == 0 {
        /* return value is undefined */
        *underflow = true;
        return 0 as Datum;
    }

    *underflow = false;
    /* (uint8) cexisting - 1 is an int, converted to char by the call */
    CharGetDatum((cexisting as c_int - 1) as c_char)
}

#[allow(unused_variables)]
unsafe extern "C" fn char_increment(rel: Relation, existing: Datum, overflow: *mut bool) -> Datum {
    let cexisting: uint8 = DatumGetUInt8(existing);

    if cexisting as c_int == UCHAR_MAX {
        /* return value is undefined */
        *overflow = true;
        return 0 as Datum;
    }

    *overflow = false;
    /* (uint8) cexisting + 1 is an int, converted to char by the call */
    CharGetDatum((cexisting as c_int + 1) as c_char)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btcharskipsupport(fcinfo: FunctionCallInfo) -> Datum {
    let sksup: SkipSupport = PG_GETARG_POINTER(fcinfo, 0) as SkipSupport;

    (*sksup).decrement = Some(char_decrement);
    (*sksup).increment = Some(char_increment);

    /* btcharcmp compares chars as unsigned */
    (*sksup).low_elem = UInt8GetDatum(0);
    /* UCHAR_MAX, an int, is converted to uint8 by the call */
    (*sksup).high_elem = UInt8GetDatum(UCHAR_MAX as uint8);

    /* PG_RETURN_VOID() */
    0 as Datum
}
