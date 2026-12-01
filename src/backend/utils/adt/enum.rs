/*-------------------------------------------------------------------------
 *
 * enum.rs
 *	  I/O functions, operators, aggregates etc for enum types
 *
 * Copyright (c) 2006-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/enum.rs
 *
 * Ported from enum.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(enum_in(_));
pg_check_decl!(enum_out(_));
pg_check_decl!(enum_recv(_));
pg_check_decl!(enum_send(_));
pg_check_decl!(enum_lt(_));
pg_check_decl!(enum_le(_));
pg_check_decl!(enum_eq(_));
pg_check_decl!(enum_ne(_));
pg_check_decl!(enum_ge(_));
pg_check_decl!(enum_gt(_));
pg_check_decl!(enum_smaller(_));
pg_check_decl!(enum_larger(_));
pg_check_decl!(enum_cmp(_));
pg_check_decl!(enum_first(_));
pg_check_decl!(enum_last(_));
pg_check_decl!(enum_range_bounds(_));
pg_check_decl!(enum_range_all(_));

/*
 * Disallow use of an uncommitted pg_enum tuple.
 *
 * We need to make sure that uncommitted enum values don't get into indexes.
 * If they did, and if we then rolled back the pg_enum addition, we'd have
 * broken the index because value comparisons will not work reliably without
 * an underlying pg_enum entry.  (Note that removal of the heap entry
 * containing an enum value is not sufficient to ensure that it doesn't appear
 * in upper levels of indexes.)  To do this we prevent an uncommitted row from
 * being used for any SQL-level purpose.  This is stronger than necessary,
 * since the value might not be getting inserted into a table or there might
 * be no index on its column, but it's easy to enforce centrally.
 *
 * However, it's okay to allow use of uncommitted values belonging to enum
 * types that were themselves created in the same transaction, because then
 * any such index would also be new and would go away altogether on rollback.
 * We don't implement that fully right now, but we do allow free use of enum
 * values created during CREATE TYPE AS ENUM, which are surely of the same
 * lifespan as the enum type.  (This case is required by "pg_restore -1".)
 * Values added by ALTER TYPE ADD VALUE are also allowed if the enum type
 * is known to have been created earlier in the same transaction.  (Note that
 * we have to track that explicitly; comparing tuple xmins is insufficient,
 * because the type tuple might have been updated in the current transaction.
 * Subtransactions also create hazards to be accounted for; currently,
 * pg_enum.c only handles ADD VALUE at the outermost transaction level.)
 *
 * This function needs to be called (directly or indirectly) in any of the
 * functions below that could return an enum value to SQL operations.
 */
unsafe fn check_safe_enum_use(enumval_tup: HeapTuple) {
    pg_func!(check_safe_enum_use);
    let xmin: TransactionId;
    let en: Form_pg_enum = GETSTRUCT(enumval_tup) as Form_pg_enum;

    /*
     * If the row is hinted as committed, it's surely safe.  This provides a
     * fast path for all normal use-cases.
     */
    if HeapTupleHeaderXminCommitted((*enumval_tup).t_data) {
        return;
    }

    /*
     * Usually, a row would get hinted as committed when it's read or loaded
     * into syscache; but just in case not, let's check the xmin directly.
     */
    xmin = HeapTupleHeaderGetXmin((*enumval_tup).t_data);
    if !TransactionIdIsInProgress(xmin) && TransactionIdDidCommit(xmin) {
        return;
    }

    /*
     * Check if the enum value is listed as uncommitted.  If not, it's safe,
     * because it can't be shorter-lived than its owning type.  (This'd also
     * be false for values made by other transactions; but the previous tests
     * should have handled all of those.)
     */
    if !EnumUncommitted((*en).oid) {
        return;
    }

    /*
     * There might well be other tests we could do here to narrow down the
     * unsafe conditions, but for now just raise an exception.
     */
    ereport!(
        ERROR,
        errcode(ERRCODE_UNSAFE_NEW_ENUM_VALUE_USAGE),
        errmsg!(
            "unsafe use of new value \"%s\" of enum type %s",
            NameStr(&raw const (*en).enumlabel),
            format_type_be((*en).enumtypid)
        ),
        errhint!("New enum values must be committed before they can be used.")
    );
}

/* Basic I/O support */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(enum_in);
    let name: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let enumtypoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let escontext: *mut Node = (*fcinfo).context;
    let enumoid: Oid;
    let tup: HeapTuple;

    /* must check length to prevent Assert failure within SearchSysCache */
    if strlen(name) >= NAMEDATALEN as usize {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input value for enum %s: \"%s\"",
                format_type_be(enumtypoid),
                name
            )
        );
    }

    tup = SearchSysCache2(
        ENUMTYPOIDNAME,
        ObjectIdGetDatum(enumtypoid),
        CStringGetDatum(name),
    );
    if !HeapTupleIsValid(tup) {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input value for enum %s: \"%s\"",
                format_type_be(enumtypoid),
                name
            )
        );
    }

    /*
     * Check it's safe to use in SQL.  Perhaps we should take the trouble to
     * report "unsafe use" softly; but it's unclear that it's worth the
     * trouble, or indeed that that is a legitimate bad-input case at all
     * rather than an implementation shortcoming.
     */
    check_safe_enum_use(tup);

    /*
     * This comes from pg_enum.oid and stores system oids in user tables. This
     * oid must be preserved by binary upgrades.
     */
    enumoid = (*(GETSTRUCT(tup) as Form_pg_enum)).oid;

    ReleaseSysCache(tup);

    ObjectIdGetDatum(enumoid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_out(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(enum_out);
    let enumval: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: *mut c_char;
    let tup: HeapTuple;
    let en: Form_pg_enum;

    tup = SearchSysCache1(ENUMOID, ObjectIdGetDatum(enumval));
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid internal value for enum: %u", enumval)
        );
    }
    en = GETSTRUCT(tup) as Form_pg_enum;

    result = pstrdup(NameStr(&raw const (*en).enumlabel));

    ReleaseSysCache(tup);

    CStringGetDatum(result)
}

/* Binary I/O support */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(enum_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let enumtypoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let enumoid: Oid;
    let tup: HeapTuple;
    let name: *mut c_char;
    let mut nbytes: c_int = 0;

    name = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);

    /* must check length to prevent Assert failure within SearchSysCache */
    if strlen(name) >= NAMEDATALEN as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input value for enum %s: \"%s\"",
                format_type_be(enumtypoid),
                name
            )
        );
    }

    tup = SearchSysCache2(
        ENUMTYPOIDNAME,
        ObjectIdGetDatum(enumtypoid),
        CStringGetDatum(name),
    );
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!(
                "invalid input value for enum %s: \"%s\"",
                format_type_be(enumtypoid),
                name
            )
        );
    }

    /* check it's safe to use in SQL */
    check_safe_enum_use(tup);

    enumoid = (*(GETSTRUCT(tup) as Form_pg_enum)).oid;

    ReleaseSysCache(tup);

    pfree(name as *mut c_void);

    ObjectIdGetDatum(enumoid)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_send(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(enum_send);
    let enumval: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let tup: HeapTuple;
    let en: Form_pg_enum;

    tup = SearchSysCache1(ENUMOID, ObjectIdGetDatum(enumval));
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid internal value for enum: %u", enumval)
        );
    }
    en = GETSTRUCT(tup) as Form_pg_enum;

    pq_begintypsend(buf.as_mut_ptr());
    /* strlen's size_t is converted to int for the argument */
    pq_sendtext(
        buf.as_mut_ptr(),
        NameStr(&raw const (*en).enumlabel),
        strlen(NameStr(&raw const (*en).enumlabel)) as c_int,
    );

    ReleaseSysCache(tup);

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/* Comparison functions and related */

/*
 * enum_cmp_internal is the common engine for all the visible comparison
 * functions, except for enum_eq and enum_ne which can just check for OID
 * equality directly.
 */
unsafe fn enum_cmp_internal(arg1: Oid, arg2: Oid, fcinfo: FunctionCallInfo) -> c_int {
    pg_func!(enum_cmp_internal);
    let mut tcache: *mut TypeCacheEntry;

    /*
     * We don't need the typcache except in the hopefully-uncommon case that
     * one or both Oids are odd.  This means that cursory testing of code that
     * fails to pass flinfo to an enum comparison function might not disclose
     * the oversight.  To make such errors more obvious, Assert that we have a
     * place to cache even when we take a fast-path exit.
     */
    Assert!(!(*fcinfo).flinfo.is_null());

    /* Equal OIDs are equal no matter what */
    if arg1 == arg2 {
        return 0;
    }

    /* Fast path: even-numbered Oids are known to compare correctly */
    if (arg1 & 1) == 0 && (arg2 & 1) == 0 {
        if arg1 < arg2 {
            return -1;
        } else {
            return 1;
        }
    }

    /* Locate the typcache entry for the enum type */
    tcache = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
    if tcache.is_null() {
        let enum_tup: HeapTuple;
        let en: Form_pg_enum;
        let typeoid: Oid;

        /* Get the OID of the enum type containing arg1 */
        enum_tup = SearchSysCache1(ENUMOID, ObjectIdGetDatum(arg1));
        if !HeapTupleIsValid(enum_tup) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                errmsg!("invalid internal value for enum: %u", arg1)
            );
        }
        en = GETSTRUCT(enum_tup) as Form_pg_enum;
        typeoid = (*en).enumtypid;
        ReleaseSysCache(enum_tup);
        /* Now locate and remember the typcache entry */
        tcache = lookup_type_cache(typeoid, 0);
        (*(*fcinfo).flinfo).fn_extra = tcache as *mut c_void;
    }

    /* The remaining comparison logic is in typcache.c */
    compare_values_of_enum(tcache, arg1, arg2)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_lt(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(enum_cmp_internal(a, b, fcinfo) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_le(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(enum_cmp_internal(a, b, fcinfo) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_eq(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(a == b)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_ne(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(a != b)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_ge(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(enum_cmp_internal(a, b, fcinfo) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_gt(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    BoolGetDatum(enum_cmp_internal(a, b, fcinfo) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_smaller(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    ObjectIdGetDatum(if enum_cmp_internal(a, b, fcinfo) < 0 {
        a
    } else {
        b
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_larger(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    ObjectIdGetDatum(if enum_cmp_internal(a, b, fcinfo) > 0 {
        a
    } else {
        b
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_cmp(fcinfo: FunctionCallInfo) -> Datum {
    let a: Oid = PG_GETARG_OID(fcinfo, 0);
    let b: Oid = PG_GETARG_OID(fcinfo, 1);

    Int32GetDatum(enum_cmp_internal(a, b, fcinfo))
}

/* Enum programming support functions */

/*
 * enum_endpoint: common code for enum_first/enum_last
 */
unsafe fn enum_endpoint(enumtypoid: Oid, direction: ScanDirection) -> Oid {
    let enum_rel: Relation;
    let enum_idx: Relation;
    let enum_scan: SysScanDesc;
    let enum_tuple: HeapTuple;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let minmax: Oid;

    /*
     * Find the first/last enum member using pg_enum_typid_sortorder_index.
     * Note we must not use the syscache.  See comments for RenumberEnumType
     * in catalog/pg_enum.c for more info.
     */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_enum_enumtypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(enumtypoid),
    );

    enum_rel = table_open(EnumRelationId as Oid, AccessShareLock);
    enum_idx = index_open(EnumTypIdSortOrderIndexId as Oid, AccessShareLock);
    enum_scan = systable_beginscan_ordered(enum_rel, enum_idx, null_mut(), 1, skey.as_mut_ptr());

    enum_tuple = systable_getnext_ordered(enum_scan, direction);
    if HeapTupleIsValid(enum_tuple) {
        /* check it's safe to use in SQL */
        check_safe_enum_use(enum_tuple);
        minmax = (*(GETSTRUCT(enum_tuple) as Form_pg_enum)).oid;
    } else {
        /* should only happen with an empty enum */
        minmax = InvalidOid;
    }

    systable_endscan_ordered(enum_scan);
    index_close(enum_idx, AccessShareLock);
    table_close(enum_rel, AccessShareLock);

    minmax
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_first(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(enum_first);
    let enumtypoid: Oid;
    let min: Oid;

    /*
     * We rely on being able to get the specific enum type from the calling
     * expression tree.  Notice that the actual value of the argument isn't
     * examined at all; in particular it might be NULL.
     */
    enumtypoid = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    if enumtypoid == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("could not determine actual enum type")
        );
    }

    /* Get the OID using the index */
    min = enum_endpoint(enumtypoid, ForwardScanDirection);

    if !OidIsValid(min) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("enum %s contains no values", format_type_be(enumtypoid))
        );
    }

    ObjectIdGetDatum(min)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_last(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(enum_last);
    let enumtypoid: Oid;
    let max: Oid;

    /*
     * We rely on being able to get the specific enum type from the calling
     * expression tree.  Notice that the actual value of the argument isn't
     * examined at all; in particular it might be NULL.
     */
    enumtypoid = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    if enumtypoid == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("could not determine actual enum type")
        );
    }

    /* Get the OID using the index */
    max = enum_endpoint(enumtypoid, BackwardScanDirection);

    if !OidIsValid(max) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("enum %s contains no values", format_type_be(enumtypoid))
        );
    }

    ObjectIdGetDatum(max)
}

/* 2-argument variant of enum_range */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_range_bounds(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(enum_range_bounds);
    let lower: Oid;
    let upper: Oid;
    let enumtypoid: Oid;

    if PG_ARGISNULL(fcinfo, 0) {
        lower = InvalidOid;
    } else {
        lower = PG_GETARG_OID(fcinfo, 0);
    }
    if PG_ARGISNULL(fcinfo, 1) {
        upper = InvalidOid;
    } else {
        upper = PG_GETARG_OID(fcinfo, 1);
    }

    /*
     * We rely on being able to get the specific enum type from the calling
     * expression tree.  The generic type mechanism should have ensured that
     * both are of the same type.
     */
    enumtypoid = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    if enumtypoid == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("could not determine actual enum type")
        );
    }

    /* PG_RETURN_ARRAYTYPE_P() */
    PointerGetDatum(enum_range_internal(enumtypoid, lower, upper))
}

/* 1-argument variant of enum_range */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enum_range_all(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(enum_range_all);
    let enumtypoid: Oid;

    /*
     * We rely on being able to get the specific enum type from the calling
     * expression tree.  Notice that the actual value of the argument isn't
     * examined at all; in particular it might be NULL.
     */
    enumtypoid = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    if enumtypoid == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("could not determine actual enum type")
        );
    }

    /* PG_RETURN_ARRAYTYPE_P() */
    PointerGetDatum(enum_range_internal(enumtypoid, InvalidOid, InvalidOid))
}

unsafe fn enum_range_internal(enumtypoid: Oid, lower: Oid, upper: Oid) -> *mut ArrayType {
    let result: *mut ArrayType;
    let enum_rel: Relation;
    let enum_idx: Relation;
    let enum_scan: SysScanDesc;
    let mut enum_tuple: HeapTuple;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let mut elems: *mut Datum;
    let mut max: c_int;
    let mut cnt: c_int;
    let mut left_found: bool;

    /*
     * Scan the enum members in order using pg_enum_typid_sortorder_index.
     * Note we must not use the syscache.  See comments for RenumberEnumType
     * in catalog/pg_enum.c for more info.
     */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_enum_enumtypid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(enumtypoid),
    );

    enum_rel = table_open(EnumRelationId as Oid, AccessShareLock);
    enum_idx = index_open(EnumTypIdSortOrderIndexId as Oid, AccessShareLock);
    enum_scan = systable_beginscan_ordered(enum_rel, enum_idx, null_mut(), 1, skey.as_mut_ptr());

    max = 64;
    /* int * size_t is computed in size_t */
    elems = palloc((max as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    cnt = 0;
    left_found = !OidIsValid(lower);

    loop {
        enum_tuple = systable_getnext_ordered(enum_scan, ForwardScanDirection);
        if !HeapTupleIsValid(enum_tuple) {
            break;
        }

        let enum_oid: Oid = (*(GETSTRUCT(enum_tuple) as Form_pg_enum)).oid;

        if !left_found && lower == enum_oid {
            left_found = true;
        }

        if left_found {
            /* check it's safe to use in SQL */
            check_safe_enum_use(enum_tuple);

            if cnt >= max {
                max = max.wrapping_mul(2);
                elems = repalloc(
                    elems as *mut c_void,
                    (max as Size).wrapping_mul(size_of::<Datum>()),
                ) as *mut Datum;
            }

            /* elems[cnt++] */
            *elems.offset(cnt as isize) = ObjectIdGetDatum(enum_oid);
            cnt += 1;
        }

        if OidIsValid(upper) && upper == enum_oid {
            break;
        }
    }

    systable_endscan_ordered(enum_scan);
    index_close(enum_idx, AccessShareLock);
    table_close(enum_rel, AccessShareLock);

    /* and build the result array */
    /* note this hardwires some details about the representation of Oid */
    result = construct_array(
        elems,
        cnt,
        enumtypoid,
        size_of::<Oid>() as c_int,
        true,
        TYPALIGN_INT as c_char,
    );

    pfree(elems as *mut c_void);

    result
}
