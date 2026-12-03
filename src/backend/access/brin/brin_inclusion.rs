/*
 * brin_inclusion.c
 *		Implementation of inclusion opclasses for BRIN
 *
 * This module provides framework BRIN support functions for the "inclusion"
 * operator classes.  A few SQL-level support functions are also required for
 * each opclass.
 *
 * The "inclusion" BRIN strategy is useful for types that support R-Tree
 * operations.  This implementation is a straight mapping of those operations
 * to the block-range nature of BRIN, with two exceptions: (a) we explicitly
 * support "empty" elements: at least with range types, we need to consider
 * emptiness separately from regular R-Tree strategies; and (b) we need to
 * consider "unmergeable" elements, that is, a set of elements for whose union
 * no representation exists.  The only case where that happens as of this
 * writing is the INET type, where IPv6 values cannot be merged with IPv4
 * values.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin_inclusion.rs
 *
 * Ported from brin_inclusion.c.
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(brin_inclusion_opcinfo(_));
pg_check_decl!(brin_inclusion_add_value(_));
pg_check_decl!(brin_inclusion_consistent(_));
pg_check_decl!(brin_inclusion_union(_));

/*
 * Additional SQL level support functions
 *
 * Procedure numbers must not use values reserved for BRIN itself; see
 * brin_internal.h.
 */
const INCLUSION_MAX_PROCNUMS: c_int = 4; /* maximum support procs we need */
const PROCNUM_MERGE: c_int = 11; /* required */
const PROCNUM_MERGEABLE: c_int = 12; /* optional */
const PROCNUM_CONTAINS: c_int = 13; /* optional */
const PROCNUM_EMPTY: c_int = 14; /* optional */

/*
 * Subtract this from procnum to obtain index in InclusionOpaque arrays
 * (Must be equal to minimum of private procnums).
 */
const PROCNUM_BASE: c_int = 11;

/*-
 * The values stored in the bv_values arrays correspond to:
 *
 * INCLUSION_UNION
 *		the union of the values in the block range
 * INCLUSION_UNMERGEABLE
 *		whether the values in the block range cannot be merged
 *		(e.g. an IPv6 address amidst IPv4 addresses)
 * INCLUSION_CONTAINS_EMPTY
 *		whether an empty value is present in any tuple
 *		in the block range
 */
const INCLUSION_UNION: c_int = 0;
const INCLUSION_UNMERGEABLE: c_int = 1;
const INCLUSION_CONTAINS_EMPTY: c_int = 2;

#[repr(C)]
struct InclusionOpaque {
    extra_procinfos: [FmgrInfo; INCLUSION_MAX_PROCNUMS as usize],
    extra_proc_missing: [bool; INCLUSION_MAX_PROCNUMS as usize],
    cached_subtype: Oid,
    strategy_procinfos: [FmgrInfo; RTMaxStrategyNumber as usize],
}

/* layout of the C struct (sizeof/offsetof compiled against the headers) */
const _: () = {
    assert!(size_of::<InclusionOpaque>() == 1640);
    assert!(offset_of!(InclusionOpaque, extra_procinfos) == 0);
    assert!(offset_of!(InclusionOpaque, extra_proc_missing) == 192);
    assert!(offset_of!(InclusionOpaque, cached_subtype) == 196);
    assert!(offset_of!(InclusionOpaque, strategy_procinfos) == 200);
};

/* &opaque->extra_procinfos[i] */
#[inline(always)]
unsafe fn extra_procinfo(opaque: *mut InclusionOpaque, i: c_int) -> *mut FmgrInfo {
    ((&raw mut (*opaque).extra_procinfos) as *mut FmgrInfo).offset(i as isize)
}

/* &opaque->extra_proc_missing[i] */
#[inline(always)]
unsafe fn extra_proc_missing(opaque: *mut InclusionOpaque, i: c_int) -> *mut bool {
    ((&raw mut (*opaque).extra_proc_missing) as *mut bool).offset(i as isize)
}

/* &opaque->strategy_procinfos[i] */
#[inline(always)]
unsafe fn strategy_procinfo(opaque: *mut InclusionOpaque, i: c_int) -> *mut FmgrInfo {
    ((&raw mut (*opaque).strategy_procinfos) as *mut FmgrInfo).offset(i as isize)
}

/* bdesc->bd_info[i] */
#[inline(always)]
unsafe fn bd_info(bdesc: *mut BrinDesc, i: c_int) -> *mut BrinOpcInfo {
    *((&raw mut (*bdesc).bd_info) as *mut *mut BrinOpcInfo).offset(i as isize)
}

/* &result->oi_typcache[i] */
#[inline(always)]
unsafe fn oi_typcache(info: *mut BrinOpcInfo, i: c_int) -> *mut *mut TypeCacheEntry {
    ((&raw mut (*info).oi_typcache) as *mut *mut TypeCacheEntry).offset(i as isize)
}

/* &column->bv_values[i] */
#[inline(always)]
unsafe fn bv_value(column: *mut BrinValues, i: c_int) -> *mut Datum {
    (*column).bv_values.offset(i as isize)
}

/*
 * BRIN inclusion OpcInfo function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_inclusion_opcinfo(fcinfo: FunctionCallInfo) -> Datum {
    let typoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut BrinOpcInfo;
    let bool_typcache: *mut TypeCacheEntry = lookup_type_cache(BOOLOID as Oid, 0);

    /*
     * All members of opaque are initialized lazily; both procinfo arrays
     * start out as non-initialized by having fn_oid be InvalidOid, and
     * "missing" to false, by zeroing here.  strategy_procinfos elements can
     * be invalidated when cached_subtype changes by zeroing fn_oid.
     * extra_procinfo entries are never invalidated, but if a lookup fails
     * (which is expected), extra_proc_missing is set to true, indicating not
     * to look it up again.
     */
    result =
        palloc0(MAXALIGN(SizeofBrinOpcInfo(3)) + size_of::<InclusionOpaque>()) as *mut BrinOpcInfo;
    (*result).oi_nstored = 3;
    (*result).oi_regular_nulls = true;
    /* MAXALIGN of the pointer, as a uintptr_t, put back as a pointer */
    let p: *mut c_char = (result as *mut c_char).wrapping_add(SizeofBrinOpcInfo(3));
    (*result).oi_opaque = p.with_addr(MAXALIGN(p.addr())) as *mut InclusionOpaque as *mut c_void;

    /* the union */
    *oi_typcache(result, INCLUSION_UNION) = lookup_type_cache(typoid, 0);

    /* includes elements that are not mergeable */
    *oi_typcache(result, INCLUSION_UNMERGEABLE) = bool_typcache;

    /* includes the empty element */
    *oi_typcache(result, INCLUSION_CONTAINS_EMPTY) = bool_typcache;

    PointerGetDatum(result)
}

/*
 * BRIN inclusion add value function
 *
 * Examine the given index tuple (which contains partial status of a certain
 * page range) by comparing it to the given value that comes from another heap
 * tuple.  If the new value is outside the union specified by the existing
 * tuple values, update the index tuple and return true.  Otherwise, return
 * false and do not modify in this case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_inclusion_add_value(fcinfo: FunctionCallInfo) -> Datum {
    let bdesc: *mut BrinDesc = PG_GETARG_POINTER(fcinfo, 0) as *mut BrinDesc;
    let column: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let newval: Datum = PG_GETARG_DATUM(fcinfo, 2);
    #[allow(unused_variables)]
    let isnull: bool = PG_GETARG_BOOL(fcinfo, 3); /* PG_USED_FOR_ASSERTS_ONLY */
    let colloid: Oid = PG_GET_COLLATION(fcinfo);
    let mut finfo: *mut FmgrInfo;
    let mut result: Datum;
    let mut new: bool = false;
    let attno: AttrNumber;
    let attr: *mut CompactAttribute;

    Assert!(!isnull);

    attno = (*column).bv_attno;
    attr = TupleDescCompactAttr((*bdesc).bd_tupdesc, attno as c_int - 1);

    /*
     * If the recorded value is null, copy the new value (which we know to be
     * not null), and we're almost done.
     */
    if (*column).bv_allnulls {
        *bv_value(column, INCLUSION_UNION) =
            datumCopy(newval, (*attr).attbyval, (*attr).attlen as c_int);
        *bv_value(column, INCLUSION_UNMERGEABLE) = BoolGetDatum(false);
        *bv_value(column, INCLUSION_CONTAINS_EMPTY) = BoolGetDatum(false);
        (*column).bv_allnulls = false;
        new = true;
    }

    /*
     * No need for further processing if the block range is marked as
     * containing unmergeable values.
     */
    if DatumGetBool(*bv_value(column, INCLUSION_UNMERGEABLE)) {
        return BoolGetDatum(false);
    }

    /*
     * If the opclass supports the concept of empty values, test the passed
     * new value for emptiness; if it returns true, we need to set the
     * "contains empty" flag in the element (unless already set).
     */
    finfo = inclusion_get_procinfo(bdesc, attno as uint16, PROCNUM_EMPTY as uint16, true);
    if !finfo.is_null() && DatumGetBool(FunctionCall1Coll(finfo, colloid, newval)) {
        if !DatumGetBool(*bv_value(column, INCLUSION_CONTAINS_EMPTY)) {
            *bv_value(column, INCLUSION_CONTAINS_EMPTY) = BoolGetDatum(true);
            return BoolGetDatum(true);
        }

        return BoolGetDatum(false);
    }

    if new {
        return BoolGetDatum(true);
    }

    /* Check if the new value is already contained. */
    finfo = inclusion_get_procinfo(bdesc, attno as uint16, PROCNUM_CONTAINS as uint16, true);
    if !finfo.is_null()
        && DatumGetBool(FunctionCall2Coll(
            finfo,
            colloid,
            *bv_value(column, INCLUSION_UNION),
            newval,
        ))
    {
        return BoolGetDatum(false);
    }

    /*
     * Check if the new value is mergeable to the existing union.  If it is
     * not, mark the value as containing unmergeable elements and get out.
     *
     * Note: at this point we could remove the value from the union, since
     * it's not going to be used any longer.  However, the BRIN framework
     * doesn't allow for the value not being present.  Improve someday.
     */
    finfo = inclusion_get_procinfo(bdesc, attno as uint16, PROCNUM_MERGEABLE as uint16, true);
    if !finfo.is_null()
        && !DatumGetBool(FunctionCall2Coll(
            finfo,
            colloid,
            *bv_value(column, INCLUSION_UNION),
            newval,
        ))
    {
        *bv_value(column, INCLUSION_UNMERGEABLE) = BoolGetDatum(true);
        return BoolGetDatum(true);
    }

    /* Finally, merge the new value to the existing union. */
    finfo = inclusion_get_procinfo(bdesc, attno as uint16, PROCNUM_MERGE as uint16, false);
    result = FunctionCall2Coll(finfo, colloid, *bv_value(column, INCLUSION_UNION), newval);
    if !(*attr).attbyval
        && DatumGetPointer(result) != DatumGetPointer(*bv_value(column, INCLUSION_UNION))
    {
        pfree(DatumGetPointer(*bv_value(column, INCLUSION_UNION)));

        if result == newval {
            result = datumCopy(result, (*attr).attbyval, (*attr).attlen as c_int);
        }
    }
    *bv_value(column, INCLUSION_UNION) = result;

    BoolGetDatum(true)
}

/*
 * BRIN inclusion consistent function
 *
 * We're no longer dealing with NULL keys in the consistent function, that is
 * now handled by the AM code. That means we should not get any all-NULL ranges
 * either, because those can't be consistent with regular (not [IS] NULL) keys.
 *
 * All of the strategies are optional.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_inclusion_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(brin_inclusion_consistent);

    let bdesc: *mut BrinDesc = PG_GETARG_POINTER(fcinfo, 0) as *mut BrinDesc;
    let column: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let key: ScanKey = PG_GETARG_POINTER(fcinfo, 2) as ScanKey;
    let colloid: Oid = PG_GET_COLLATION(fcinfo);
    let subtype: Oid;
    let unionval: Datum;
    let attno: AttrNumber;
    let query: Datum;
    let mut finfo: *mut FmgrInfo;
    let mut result: Datum;

    /* This opclass uses the old signature with only three arguments. */
    Assert!(PG_NARGS(fcinfo) == 3);

    /* Should not be dealing with all-NULL ranges. */
    Assert!(!(*column).bv_allnulls);

    /* It has to be checked, if it contains elements that are not mergeable. */
    if DatumGetBool(*bv_value(column, INCLUSION_UNMERGEABLE)) {
        return BoolGetDatum(true);
    }

    attno = (*key).sk_attno;
    subtype = (*key).sk_subtype;
    query = (*key).sk_argument;
    unionval = *bv_value(column, INCLUSION_UNION);
    match (*key).sk_strategy as c_int {
        /*
         * Placement strategies
         *
         * These are implemented by logically negating the result of the
         * converse placement operator; for this to work, the converse
         * operator must be part of the opclass.  An error will be thrown
         * by inclusion_get_strategy_procinfo() if the required strategy
         * is not part of the opclass.
         *
         * These all return false if either argument is empty, so there is
         * no need to check for empty elements.
         */
        RTLeftStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTOverRightStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        RTOverLeftStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTRightStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        RTOverRightStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTLeftStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        RTRightStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTOverLeftStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        RTBelowStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTOverAboveStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        RTOverBelowStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTAboveStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        RTOverAboveStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTBelowStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        RTAboveStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTOverBelowStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        /*
         * Overlap and contains strategies
         *
         * These strategies are simple enough that we can simply call the
         * operator and return its result.  Empty elements don't change
         * the result.
         */
        RTOverlapStrategyNumber
        | RTContainsStrategyNumber
        | RTContainsElemStrategyNumber
        | RTSubStrategyNumber
        | RTSubEqualStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                (*key).sk_strategy,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            result
        }

        /*
         * Contained by strategies
         *
         * We cannot just call the original operator for the contained by
         * strategies because some elements can be contained even though
         * the union is not; instead we use the overlap operator.
         *
         * We check for empty elements separately as they are not merged
         * to the union but contained by everything.
         */
        RTContainedByStrategyNumber | RTSuperStrategyNumber | RTSuperEqualStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTOverlapStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            if DatumGetBool(result) {
                return BoolGetDatum(true);
            }

            *bv_value(column, INCLUSION_CONTAINS_EMPTY)
        }

        /*
         * Adjacent strategy
         *
         * We test for overlap first but to be safe we need to call the
         * actual adjacent operator also.
         *
         * An empty element cannot be adjacent to any other, so there is
         * no need to check for it.
         */
        RTAdjacentStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTOverlapStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            if DatumGetBool(result) {
                return BoolGetDatum(true);
            }

            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTAdjacentStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            result
        }

        /*
         * Basic comparison strategies
         *
         * It is straightforward to support the equality strategies with
         * the contains operator.  Generally, inequality strategies do not
         * make much sense for the types which will be used with the
         * inclusion BRIN family of opclasses, but it is possible to
         * implement them with logical negation of the left-of and
         * right-of operators.
         *
         * NB: These strategies cannot be used with geometric datatypes
         * that use comparison of areas!  The only exception is the "same"
         * strategy.
         *
         * Empty elements are considered to be less than the others.  We
         * cannot use the empty support function to check the query is an
         * empty element, because the query can be another data type than
         * the empty support function argument.  So we will return true,
         * if there is a possibility that empty elements will change the
         * result.
         */
        RTLessStrategyNumber | RTLessEqualStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTRightStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            if !DatumGetBool(result) {
                return BoolGetDatum(true);
            }

            *bv_value(column, INCLUSION_CONTAINS_EMPTY)
        }

        RTSameStrategyNumber | RTEqualStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTContainsStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            if DatumGetBool(result) {
                return BoolGetDatum(true);
            }

            *bv_value(column, INCLUSION_CONTAINS_EMPTY)
        }

        RTGreaterEqualStrategyNumber => {
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTLeftStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            if !DatumGetBool(result) {
                return BoolGetDatum(true);
            }

            *bv_value(column, INCLUSION_CONTAINS_EMPTY)
        }

        RTGreaterStrategyNumber => {
            /* no need to check for empty elements */
            finfo = inclusion_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                RTLeftStrategyNumber as uint16,
            );
            result = FunctionCall2Coll(finfo, colloid, unionval, query);
            BoolGetDatum(!DatumGetBool(result))
        }

        _ => {
            /* shouldn't happen */
            /* the uint16 is promoted to int for %d */
            elog!(
                ERROR,
                "invalid strategy number %d",
                (*key).sk_strategy as c_int
            );
            /* PG_RETURN_BOOL(false); -- not reached */
        }
    }
}

/*
 * BRIN inclusion union function
 *
 * Given two BrinValues, update the first of them as a union of the summary
 * values contained in both.  The second one is untouched.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_inclusion_union(fcinfo: FunctionCallInfo) -> Datum {
    let bdesc: *mut BrinDesc = PG_GETARG_POINTER(fcinfo, 0) as *mut BrinDesc;
    let col_a: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let col_b: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 2) as *mut BrinValues;
    let colloid: Oid = PG_GET_COLLATION(fcinfo);
    let attno: AttrNumber;
    let attr: *mut CompactAttribute;
    let mut finfo: *mut FmgrInfo;
    let mut result: Datum;

    Assert!((*col_a).bv_attno == (*col_b).bv_attno);
    Assert!(!(*col_a).bv_allnulls && !(*col_b).bv_allnulls);

    attno = (*col_a).bv_attno;
    attr = TupleDescCompactAttr((*bdesc).bd_tupdesc, attno as c_int - 1);

    /* If B includes empty elements, mark A similarly, if needed. */
    if !DatumGetBool(*bv_value(col_a, INCLUSION_CONTAINS_EMPTY))
        && DatumGetBool(*bv_value(col_b, INCLUSION_CONTAINS_EMPTY))
    {
        *bv_value(col_a, INCLUSION_CONTAINS_EMPTY) = BoolGetDatum(true);
    }

    /* Check if A includes elements that are not mergeable. */
    if DatumGetBool(*bv_value(col_a, INCLUSION_UNMERGEABLE)) {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /* If B includes elements that are not mergeable, mark A similarly. */
    if DatumGetBool(*bv_value(col_b, INCLUSION_UNMERGEABLE)) {
        *bv_value(col_a, INCLUSION_UNMERGEABLE) = BoolGetDatum(true);
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /* Check if A and B are mergeable; if not, mark A unmergeable. */
    finfo = inclusion_get_procinfo(bdesc, attno as uint16, PROCNUM_MERGEABLE as uint16, true);
    if !finfo.is_null()
        && !DatumGetBool(FunctionCall2Coll(
            finfo,
            colloid,
            *bv_value(col_a, INCLUSION_UNION),
            *bv_value(col_b, INCLUSION_UNION),
        ))
    {
        *bv_value(col_a, INCLUSION_UNMERGEABLE) = BoolGetDatum(true);
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /* Finally, merge B to A. */
    finfo = inclusion_get_procinfo(bdesc, attno as uint16, PROCNUM_MERGE as uint16, false);
    result = FunctionCall2Coll(
        finfo,
        colloid,
        *bv_value(col_a, INCLUSION_UNION),
        *bv_value(col_b, INCLUSION_UNION),
    );
    if !(*attr).attbyval
        && DatumGetPointer(result) != DatumGetPointer(*bv_value(col_a, INCLUSION_UNION))
    {
        pfree(DatumGetPointer(*bv_value(col_a, INCLUSION_UNION)));

        if result == *bv_value(col_b, INCLUSION_UNION) {
            result = datumCopy(result, (*attr).attbyval, (*attr).attlen as c_int);
        }
    }
    *bv_value(col_a, INCLUSION_UNION) = result;

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Cache and return inclusion opclass support procedure
 *
 * Return the procedure corresponding to the given function support number
 * or null if it is not exists.  If missing_ok is true and the procedure
 * isn't set up for this opclass, return NULL instead of raising an error.
 */
unsafe fn inclusion_get_procinfo(
    bdesc: *mut BrinDesc,
    attno: uint16,
    procnum: uint16,
    missing_ok: bool,
) -> *mut FmgrInfo {
    pg_func!(inclusion_get_procinfo);

    let opaque: *mut InclusionOpaque;
    /* uint16 - int is computed in int, converted back to uint16 */
    let basenum: uint16 = (procnum as c_int - PROCNUM_BASE) as uint16;

    /*
     * We cache these in the opaque struct, to avoid repetitive syscache
     * lookups.
     */
    opaque = (*bd_info(bdesc, attno as c_int - 1)).oi_opaque as *mut InclusionOpaque;

    /*
     * If we already searched for this proc and didn't find it, don't bother
     * searching again.
     */
    if *extra_proc_missing(opaque, basenum as c_int) {
        return null_mut();
    }

    if (*extra_procinfo(opaque, basenum as c_int)).fn_oid == InvalidOid {
        /* the uint16 attno is converted to AttrNumber */
        if RegProcedureIsValid(index_getprocid(
            (*bdesc).bd_index,
            attno as AttrNumber,
            procnum,
        )) {
            fmgr_info_copy(
                extra_procinfo(opaque, basenum as c_int),
                index_getprocinfo((*bdesc).bd_index, attno as AttrNumber, procnum),
                (*bdesc).bd_context,
            );
        } else {
            if !missing_ok {
                /* the uint16s are promoted to int for %d */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg_internal!("invalid opclass definition"),
                    errdetail_internal!(
                        "The operator class is missing support function %d for column %d.",
                        procnum as c_int,
                        attno as c_int
                    )
                );
            }

            *extra_proc_missing(opaque, basenum as c_int) = true;
            return null_mut();
        }
    }

    extra_procinfo(opaque, basenum as c_int)
}

/*
 * Cache and return the procedure of the given strategy
 *
 * Return the procedure corresponding to the given sub-type and strategy
 * number.  The data type of the index will be used as the left hand side of
 * the operator and the given sub-type will be used as the right hand side.
 * Throws an error if the pg_amop row does not exist, but that should not
 * happen with a properly configured opclass.
 *
 * It always throws an error when the data type of the opclass is different
 * from the data type of the column or the expression.  That happens when the
 * column data type has implicit cast to the opclass data type.  We don't
 * bother casting types, because this situation can easily be avoided by
 * setting storage data type to that of the opclass.  The same problem does not
 * apply to the data type of the right hand side, because the type in the
 * ScanKey always matches the opclass' one.
 *
 * Note: this function mirrors minmax_get_strategy_procinfo; if changes are
 * made here, see that function too.
 */
unsafe fn inclusion_get_strategy_procinfo(
    bdesc: *mut BrinDesc,
    attno: uint16,
    subtype: Oid,
    strategynum: uint16,
) -> *mut FmgrInfo {
    pg_func!(inclusion_get_strategy_procinfo);

    let opaque: *mut InclusionOpaque;

    Assert!(strategynum as c_int >= 1 && strategynum as c_int <= RTMaxStrategyNumber as c_int);

    opaque = (*bd_info(bdesc, attno as c_int - 1)).oi_opaque as *mut InclusionOpaque;

    /*
     * We cache the procedures for the last sub-type in the opaque struct, to
     * avoid repetitive syscache lookups.  If the sub-type is changed,
     * invalidate all the cached entries.
     */
    if (*opaque).cached_subtype != subtype {
        let mut i: uint16;

        i = 1;
        while i as c_int <= RTMaxStrategyNumber as c_int {
            (*strategy_procinfo(opaque, i as c_int - 1)).fn_oid = InvalidOid;
            i += 1;
        }
        (*opaque).cached_subtype = subtype;
    }

    if (*strategy_procinfo(opaque, strategynum as c_int - 1)).fn_oid == InvalidOid {
        let attr: Form_pg_attribute;
        let tuple: HeapTuple;
        let opfamily: Oid;
        let oprid: Oid;

        opfamily = *(*(*bdesc).bd_index).rd_opfamily.offset(attno as isize - 1);
        attr = TupleDescAttr((*bdesc).bd_tupdesc, attno as c_int - 1);
        tuple = SearchSysCache4(
            AMOPSTRATEGY as c_int,
            ObjectIdGetDatum(opfamily),
            ObjectIdGetDatum((*attr).atttypid),
            ObjectIdGetDatum(subtype),
            UInt16GetDatum(strategynum),
        );

        if !HeapTupleIsValid(tuple) {
            /* the uint16 is promoted to int for %d */
            elog!(
                ERROR,
                "missing operator %d(%u,%u) in opfamily %u",
                strategynum as c_int,
                (*attr).atttypid as c_uint,
                subtype as c_uint,
                opfamily as c_uint
            );
        }

        oprid = DatumGetObjectId(SysCacheGetAttrNotNull(
            AMOPSTRATEGY as c_int,
            tuple,
            Anum_pg_amop_amopopr as AttrNumber,
        ));
        ReleaseSysCache(tuple);
        Assert!(RegProcedureIsValid(oprid));

        fmgr_info_cxt(
            get_opcode(oprid),
            strategy_procinfo(opaque, strategynum as c_int - 1),
            (*bdesc).bd_context,
        );
    }

    strategy_procinfo(opaque, strategynum as c_int - 1)
}
