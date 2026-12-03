/*
 * brin_minmax.c
 *		Implementation of Min/Max opclass for BRIN
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/brin/brin_minmax.rs
 *
 * Ported from brin_minmax.c.
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of};

use pg_sys::*;

pg_check_decl!(brin_minmax_opcinfo(_));
pg_check_decl!(brin_minmax_add_value(_));
pg_check_decl!(brin_minmax_consistent(_));
pg_check_decl!(brin_minmax_union(_));

#[repr(C)]
struct MinmaxOpaque {
    cached_subtype: Oid,
    strategy_procinfos: [FmgrInfo; BTMaxStrategyNumber as usize],
}

/* layout of the C struct (sizeof/offsetof compiled against the headers) */
const _: () = {
    assert!(size_of::<MinmaxOpaque>() == 248);
    assert!(offset_of!(MinmaxOpaque, cached_subtype) == 0);
    assert!(offset_of!(MinmaxOpaque, strategy_procinfos) == 8);
};

/* &opaque->strategy_procinfos[i] */
#[inline(always)]
unsafe fn strategy_procinfo(opaque: *mut MinmaxOpaque, i: c_int) -> *mut FmgrInfo {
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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_minmax_opcinfo(fcinfo: FunctionCallInfo) -> Datum {
    let typoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut BrinOpcInfo;

    /*
     * opaque->strategy_procinfos is initialized lazily; here it is set to
     * all-uninitialized by palloc0 which sets fn_oid to InvalidOid.
     */

    result =
        palloc0(MAXALIGN(SizeofBrinOpcInfo(2)) + size_of::<MinmaxOpaque>()) as *mut BrinOpcInfo;
    (*result).oi_nstored = 2;
    (*result).oi_regular_nulls = true;
    /* MAXALIGN of the pointer, as a uintptr_t, put back as a pointer */
    let p: *mut c_char = (result as *mut c_char).wrapping_add(SizeofBrinOpcInfo(2));
    (*result).oi_opaque = p.with_addr(MAXALIGN(p.addr())) as *mut MinmaxOpaque as *mut c_void;
    *oi_typcache(result, 1) = lookup_type_cache(typoid, 0);
    *oi_typcache(result, 0) = *oi_typcache(result, 1);

    PointerGetDatum(result)
}

/*
 * Examine the given index tuple (which contains partial status of a certain
 * page range) by comparing it to the given value that comes from another heap
 * tuple.  If the new value is outside the min/max range specified by the
 * existing tuple values, update the index tuple and return true.  Otherwise,
 * return false and do not modify in this case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_minmax_add_value(fcinfo: FunctionCallInfo) -> Datum {
    let bdesc: *mut BrinDesc = PG_GETARG_POINTER(fcinfo, 0) as *mut BrinDesc;
    let column: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let newval: Datum = PG_GETARG_DATUM(fcinfo, 2);
    #[allow(unused_variables)]
    let isnull: bool = PG_GETARG_BOOL(fcinfo, 3); /* PG_USED_FOR_ASSERTS_ONLY */
    let colloid: Oid = PG_GET_COLLATION(fcinfo);
    let mut cmpFn: *mut FmgrInfo;
    let mut compar: Datum;
    let mut updated: bool = false;
    let attr: Form_pg_attribute;
    let attno: AttrNumber;

    Assert!(!isnull);

    attno = (*column).bv_attno;
    attr = TupleDescAttr((*bdesc).bd_tupdesc, attno as c_int - 1);

    /*
     * If the recorded value is null, store the new value (which we know to be
     * not null) as both minimum and maximum, and we're done.
     */
    if (*column).bv_allnulls {
        *(*column).bv_values.add(0) = datumCopy(newval, (*attr).attbyval, (*attr).attlen as c_int);
        *(*column).bv_values.add(1) = datumCopy(newval, (*attr).attbyval, (*attr).attlen as c_int);
        (*column).bv_allnulls = false;
        return BoolGetDatum(true);
    }

    /*
     * Otherwise, need to compare the new value with the existing boundaries
     * and update them accordingly.  First check if it's less than the
     * existing minimum.
     */
    cmpFn = minmax_get_strategy_procinfo(
        bdesc,
        attno as uint16,
        (*attr).atttypid,
        BTLessStrategyNumber as uint16,
    );
    compar = FunctionCall2Coll(cmpFn, colloid, newval, *(*column).bv_values.add(0));
    if DatumGetBool(compar) {
        if !(*attr).attbyval {
            pfree(DatumGetPointer(*(*column).bv_values.add(0)));
        }
        *(*column).bv_values.add(0) = datumCopy(newval, (*attr).attbyval, (*attr).attlen as c_int);
        updated = true;
    }

    /*
     * And now compare it to the existing maximum.
     */
    cmpFn = minmax_get_strategy_procinfo(
        bdesc,
        attno as uint16,
        (*attr).atttypid,
        BTGreaterStrategyNumber as uint16,
    );
    compar = FunctionCall2Coll(cmpFn, colloid, newval, *(*column).bv_values.add(1));
    if DatumGetBool(compar) {
        if !(*attr).attbyval {
            pfree(DatumGetPointer(*(*column).bv_values.add(1)));
        }
        *(*column).bv_values.add(1) = datumCopy(newval, (*attr).attbyval, (*attr).attlen as c_int);
        updated = true;
    }

    BoolGetDatum(updated)
}

/*
 * Given an index tuple corresponding to a certain page range and a scan key,
 * return whether the scan key is consistent with the index tuple's min/max
 * values.  Return true if so, false otherwise.
 *
 * We're no longer dealing with NULL keys in the consistent function, that is
 * now handled by the AM code. That means we should not get any all-NULL ranges
 * either, because those can't be consistent with regular (not [IS] NULL) keys.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_minmax_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(brin_minmax_consistent);

    let bdesc: *mut BrinDesc = PG_GETARG_POINTER(fcinfo, 0) as *mut BrinDesc;
    let column: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let key: ScanKey = PG_GETARG_POINTER(fcinfo, 2) as ScanKey;
    let colloid: Oid = PG_GET_COLLATION(fcinfo);
    let subtype: Oid;
    let attno: AttrNumber;
    let value: Datum;
    let mut matches: Datum;
    let mut finfo: *mut FmgrInfo;

    /* This opclass uses the old signature with only three arguments. */
    Assert!(PG_NARGS(fcinfo) == 3);

    /* Should not be dealing with all-NULL ranges. */
    Assert!(!(*column).bv_allnulls);

    attno = (*key).sk_attno;
    subtype = (*key).sk_subtype;
    value = (*key).sk_argument;
    match (*key).sk_strategy as c_int {
        BTLessStrategyNumber | BTLessEqualStrategyNumber => {
            finfo =
                minmax_get_strategy_procinfo(bdesc, attno as uint16, subtype, (*key).sk_strategy);
            matches = FunctionCall2Coll(finfo, colloid, *(*column).bv_values.add(0), value);
        }
        BTEqualStrategyNumber => 'case: {
            /*
             * In the equality case (WHERE col = someval), we want to return
             * the current page range if the minimum value in the range <=
             * scan key, and the maximum value >= scan key.
             */
            finfo = minmax_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                BTLessEqualStrategyNumber as uint16,
            );
            matches = FunctionCall2Coll(finfo, colloid, *(*column).bv_values.add(0), value);
            if !DatumGetBool(matches) {
                break 'case;
            }
            /* max() >= scankey */
            finfo = minmax_get_strategy_procinfo(
                bdesc,
                attno as uint16,
                subtype,
                BTGreaterEqualStrategyNumber as uint16,
            );
            matches = FunctionCall2Coll(finfo, colloid, *(*column).bv_values.add(1), value);
        }
        BTGreaterEqualStrategyNumber | BTGreaterStrategyNumber => {
            finfo =
                minmax_get_strategy_procinfo(bdesc, attno as uint16, subtype, (*key).sk_strategy);
            matches = FunctionCall2Coll(finfo, colloid, *(*column).bv_values.add(1), value);
        }
        _ => {
            /* shouldn't happen */
            /* the uint16 is promoted to int for %d */
            elog!(
                ERROR,
                "invalid strategy number %d",
                (*key).sk_strategy as c_int
            );
            /* matches = 0; break; -- not reached */
        }
    }

    matches
}

/*
 * Given two BrinValues, update the first of them as a union of the summary
 * values contained in both.  The second one is untouched.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brin_minmax_union(fcinfo: FunctionCallInfo) -> Datum {
    let bdesc: *mut BrinDesc = PG_GETARG_POINTER(fcinfo, 0) as *mut BrinDesc;
    let col_a: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 1) as *mut BrinValues;
    let col_b: *mut BrinValues = PG_GETARG_POINTER(fcinfo, 2) as *mut BrinValues;
    let colloid: Oid = PG_GET_COLLATION(fcinfo);
    let attno: AttrNumber;
    let attr: Form_pg_attribute;
    let mut finfo: *mut FmgrInfo;
    let mut needsadj: bool;

    Assert!((*col_a).bv_attno == (*col_b).bv_attno);
    Assert!(!(*col_a).bv_allnulls && !(*col_b).bv_allnulls);

    attno = (*col_a).bv_attno;
    attr = TupleDescAttr((*bdesc).bd_tupdesc, attno as c_int - 1);

    /* Adjust minimum, if B's min is less than A's min */
    finfo = minmax_get_strategy_procinfo(
        bdesc,
        attno as uint16,
        (*attr).atttypid,
        BTLessStrategyNumber as uint16,
    );
    needsadj = DatumGetBool(FunctionCall2Coll(
        finfo,
        colloid,
        *(*col_b).bv_values.add(0),
        *(*col_a).bv_values.add(0),
    ));
    if needsadj {
        if !(*attr).attbyval {
            pfree(DatumGetPointer(*(*col_a).bv_values.add(0)));
        }
        *(*col_a).bv_values.add(0) = datumCopy(
            *(*col_b).bv_values.add(0),
            (*attr).attbyval,
            (*attr).attlen as c_int,
        );
    }

    /* Adjust maximum, if B's max is greater than A's max */
    finfo = minmax_get_strategy_procinfo(
        bdesc,
        attno as uint16,
        (*attr).atttypid,
        BTGreaterStrategyNumber as uint16,
    );
    needsadj = DatumGetBool(FunctionCall2Coll(
        finfo,
        colloid,
        *(*col_b).bv_values.add(1),
        *(*col_a).bv_values.add(1),
    ));
    if needsadj {
        if !(*attr).attbyval {
            pfree(DatumGetPointer(*(*col_a).bv_values.add(1)));
        }
        *(*col_a).bv_values.add(1) = datumCopy(
            *(*col_b).bv_values.add(1),
            (*attr).attbyval,
            (*attr).attlen as c_int,
        );
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Cache and return the procedure for the given strategy.
 *
 * Note: this function mirrors inclusion_get_strategy_procinfo; see notes
 * there.  If changes are made here, see that function too.
 */
unsafe fn minmax_get_strategy_procinfo(
    bdesc: *mut BrinDesc,
    attno: uint16,
    subtype: Oid,
    strategynum: uint16,
) -> *mut FmgrInfo {
    pg_func!(minmax_get_strategy_procinfo);

    let opaque: *mut MinmaxOpaque;

    Assert!(strategynum as c_int >= 1 && strategynum as c_int <= BTMaxStrategyNumber as c_int);

    /* uint16 - int is computed in int */
    opaque = (*bd_info(bdesc, attno as c_int - 1)).oi_opaque as *mut MinmaxOpaque;

    /*
     * We cache the procedures for the previous subtype in the opaque struct,
     * to avoid repetitive syscache lookups.  If the subtype changed,
     * invalidate all the cached entries.
     */
    if (*opaque).cached_subtype != subtype {
        let mut i: uint16;

        i = 1;
        while i as c_int <= BTMaxStrategyNumber as c_int {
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
