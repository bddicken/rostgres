/*-------------------------------------------------------------------------
 *
 * rangetypes.rs
 *	  I/O functions, operators, and support functions for range types.
 *
 * The stored (serialized) format of a range value is:
 *
 *	4 bytes: varlena header
 *	4 bytes: range type's OID
 *	Lower boundary value, if any, aligned according to subtype's typalign
 *	Upper boundary value, if any, aligned according to subtype's typalign
 *	1 byte for flags
 *
 * This representation is chosen to avoid needing any padding before the
 * lower boundary value, even when it requires double alignment.  We can
 * expect that the varlena header is presented to us on a suitably aligned
 * boundary (possibly after detoasting), and then the lower boundary is too.
 * Note that this means we can't work with a packed (short varlena header)
 * value; we must detoast it first.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/rangetypes.rs
 *
 * Ported from rangetypes.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_double, c_int, c_short, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{isspace, memcpy, strlen};
use pg_sys::*;

pg_check_decl!(range_in(_));
pg_check_decl!(range_out(_));
pg_check_decl!(range_recv(_));
pg_check_decl!(range_send(_));
pg_check_decl!(range_constructor2(_));
pg_check_decl!(range_constructor3(_));
pg_check_decl!(range_lower(_));
pg_check_decl!(range_upper(_));
pg_check_decl!(range_empty(_));
pg_check_decl!(range_lower_inc(_));
pg_check_decl!(range_upper_inc(_));
pg_check_decl!(range_lower_inf(_));
pg_check_decl!(range_upper_inf(_));
pg_check_decl!(range_contains_elem(_));
pg_check_decl!(elem_contained_by_range(_));
pg_check_decl!(range_eq_internal(_, _, _));
pg_check_decl!(range_eq(_));
pg_check_decl!(range_ne_internal(_, _, _));
pg_check_decl!(range_ne(_));
pg_check_decl!(range_contains(_));
pg_check_decl!(range_contained_by(_));
pg_check_decl!(range_before_internal(_, _, _));
pg_check_decl!(range_before(_));
pg_check_decl!(range_after_internal(_, _, _));
pg_check_decl!(range_after(_));
pg_check_decl!(bounds_adjacent(_, _, _));
pg_check_decl!(range_adjacent_internal(_, _, _));
pg_check_decl!(range_adjacent(_));
pg_check_decl!(range_overlaps_internal(_, _, _));
pg_check_decl!(range_overlaps(_));
pg_check_decl!(range_overleft_internal(_, _, _));
pg_check_decl!(range_overleft(_));
pg_check_decl!(range_overright_internal(_, _, _));
pg_check_decl!(range_overright(_));
pg_check_decl!(range_minus(_));
pg_check_decl!(range_minus_internal(_, _, _));
pg_check_decl!(range_union_internal(_, _, _, _));
pg_check_decl!(range_union(_));
pg_check_decl!(range_merge(_));
pg_check_decl!(range_intersect(_));
pg_check_decl!(range_intersect_internal(_, _, _));
pg_check_decl!(range_split_internal(_, _, _, _, _));
pg_check_decl!(range_minus_multi(_));
pg_check_decl!(range_minus_multi_internal(_, _, _, _, _));
pg_check_decl!(range_intersect_agg_transfn(_));
pg_check_decl!(range_cmp(_));
pg_check_decl!(range_sortsupport(_));
pg_check_decl!(range_lt(_));
pg_check_decl!(range_le(_));
pg_check_decl!(range_ge(_));
pg_check_decl!(range_gt(_));
pg_check_decl!(hash_range(_));
pg_check_decl!(hash_range_extended(_));
pg_check_decl!(int4range_canonical(_));
pg_check_decl!(int8range_canonical(_));
pg_check_decl!(daterange_canonical(_));
pg_check_decl!(int4range_subdiff(_));
pg_check_decl!(int8range_subdiff(_));
pg_check_decl!(numrange_subdiff(_));
pg_check_decl!(daterange_subdiff(_));
pg_check_decl!(tsrange_subdiff(_));
pg_check_decl!(tstzrange_subdiff(_));
pg_check_decl!(range_get_typcache(_, _));
pg_check_decl!(range_serialize(_, _, _, _, _));
pg_check_decl!(range_deserialize(_, _, _, _, _));
pg_check_decl!(range_get_flags(_));
pg_check_decl!(range_set_contain_empty(_));
pg_check_decl!(make_range(_, _, _, _, _));
pg_check_decl!(range_cmp_bounds(_, _, _));
pg_check_decl!(range_cmp_bound_values(_, _, _));
pg_check_decl!(range_compare(_, _, _));
pg_check_decl!(make_empty_range(_));
pg_check_decl!(elem_contained_by_range_support(_));
pg_check_decl!(range_contains_elem_support(_));
pg_check_decl!(range_contains_internal(_, _, _));
pg_check_decl!(range_contained_by_internal(_, _, _));
pg_check_decl!(range_contains_elem_internal(_, _, _));

/* fn_extra cache entry for one of the range I/O functions */
#[repr(C)]
struct RangeIOData {
    typcache: *mut TypeCacheEntry, /* range type's typcache entry */
    typioproc: FmgrInfo,           /* element type's I/O function */
    typioparam: Oid,               /* element type's I/O parameter */
}

/*
 * The C's forward declarations of the static functions (get_range_io_data,
 * range_fast_cmp, range_parse_flags, range_parse, range_parse_bound,
 * range_deparse, range_bound_escape, datum_compute_size, datum_write,
 * find_simplified_clause, build_bound_expr) have no counterpart.
 */

/*
 *----------------------------------------------------------
 * I/O FUNCTIONS
 *----------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_in(fcinfo: FunctionCallInfo) -> Datum {
    let input_str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let rngtypoid: Oid = PG_GETARG_OID(fcinfo, 1);
    /* the int32 argument is converted to Oid, as in the C */
    let typmod: Oid = PG_GETARG_INT32(fcinfo, 2) as Oid;
    let escontext: *mut Node = (*fcinfo).context;
    let range: *mut RangeType;
    let cache: *mut RangeIOData;
    /* filled in by range_parse */
    let mut flags: c_char = 0;
    let mut lbound_str: *mut c_char = null_mut();
    let mut ubound_str: *mut c_char = null_mut();
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    check_stack_depth(); /* recurses when subtype is a range type */

    cache = get_range_io_data(fcinfo, rngtypoid, IOFunc_input);

    /* parse */
    if !range_parse(
        input_str,
        &raw mut flags,
        &raw mut lbound_str,
        &raw mut ubound_str,
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* call element type's input function */
    /* the char flags are promoted to int for the & */
    if RANGE_HAS_LBOUND(flags as c_int) {
        if !InputFunctionCallSafe(
            &raw mut (*cache).typioproc,
            lbound_str,
            (*cache).typioparam,
            typmod as int32,
            escontext,
            &raw mut (*lower).val,
        ) {
            PG_RETURN_NULL!(fcinfo);
        }
    }
    if RANGE_HAS_UBOUND(flags as c_int) {
        if !InputFunctionCallSafe(
            &raw mut (*cache).typioproc,
            ubound_str,
            (*cache).typioparam,
            typmod as int32,
            escontext,
            &raw mut (*upper).val,
        ) {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    (*lower).infinite = (flags as c_int & RANGE_LB_INF) != 0;
    (*lower).inclusive = (flags as c_int & RANGE_LB_INC) != 0;
    (*lower).lower = true;
    (*upper).infinite = (flags as c_int & RANGE_UB_INF) != 0;
    (*upper).inclusive = (flags as c_int & RANGE_UB_INC) != 0;
    (*upper).lower = false;

    /* serialize and canonicalize */
    range = make_range(
        (*cache).typcache,
        lower,
        upper,
        (flags as c_int & RANGE_EMPTY) != 0,
        escontext,
    );

    RangeTypePGetDatum(range)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_out(fcinfo: FunctionCallInfo) -> Datum {
    let range: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let output_str: *mut c_char;
    let cache: *mut RangeIOData;
    let flags: c_char;
    let mut lbound_str: *mut c_char = null_mut();
    let mut ubound_str: *mut c_char = null_mut();
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;

    check_stack_depth(); /* recurses when subtype is a range type */

    cache = get_range_io_data(fcinfo, RangeTypeGetOid(range), IOFunc_output);

    /* deserialize */
    range_deserialize((*cache).typcache, range, lower, upper, &raw mut empty);
    flags = range_get_flags(range);

    /* call element type's output function */
    /* the char flags are promoted to int for the & */
    if RANGE_HAS_LBOUND(flags as c_int) {
        lbound_str = OutputFunctionCall(&raw mut (*cache).typioproc, (*lower).val);
    }
    if RANGE_HAS_UBOUND(flags as c_int) {
        ubound_str = OutputFunctionCall(&raw mut (*cache).typioproc, (*upper).val);
    }

    /* construct result string */
    output_str = range_deparse(flags, lbound_str, ubound_str);

    CStringGetDatum(output_str)
}

/*
 * Binary representation: The first byte is the flags, then the lower bound
 * (if present), then the upper bound (if present).  Each bound is represented
 * by a 4-byte length header and the binary representation of that bound (as
 * returned by a call to the send function for the subtype).
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let rngtypoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let range: *mut RangeType;
    let cache: *mut RangeIOData;
    let mut flags: c_char;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    check_stack_depth(); /* recurses when subtype is a range type */

    cache = get_range_io_data(fcinfo, rngtypoid, IOFunc_receive);

    /* receive the flags... */
    flags = pq_getmsgbyte(buf) as c_uchar as c_char;

    /*
     * Mask out any unsupported flags, particularly RANGE_xB_NULL which would
     * confuse following tests.  Note that range_serialize will take care of
     * cleaning up any inconsistencies in the remaining flags.
     */
    flags = (flags as c_int
        & (RANGE_EMPTY | RANGE_LB_INC | RANGE_LB_INF | RANGE_UB_INC | RANGE_UB_INF))
        as c_char;

    /* receive the bounds ... */
    if RANGE_HAS_LBOUND(flags as c_int) {
        let bound_len: uint32 = pq_getmsgint(buf, 4);
        let bound_data: *const c_char = pq_getmsgbytes(buf, bound_len as c_int);
        let mut bound_buf = MaybeUninit::<StringInfoData>::uninit();
        let bound_buf: StringInfo = bound_buf.as_mut_ptr();

        initStringInfo(bound_buf);
        appendBinaryStringInfo(bound_buf, bound_data as *const c_void, bound_len as c_int);

        (*lower).val = ReceiveFunctionCall(
            &raw mut (*cache).typioproc,
            bound_buf,
            (*cache).typioparam,
            typmod,
        );
        pfree((*bound_buf).data as *mut c_void);
    } else {
        (*lower).val = 0 as Datum;
    }

    if RANGE_HAS_UBOUND(flags as c_int) {
        let bound_len: uint32 = pq_getmsgint(buf, 4);
        let bound_data: *const c_char = pq_getmsgbytes(buf, bound_len as c_int);
        let mut bound_buf = MaybeUninit::<StringInfoData>::uninit();
        let bound_buf: StringInfo = bound_buf.as_mut_ptr();

        initStringInfo(bound_buf);
        appendBinaryStringInfo(bound_buf, bound_data as *const c_void, bound_len as c_int);

        (*upper).val = ReceiveFunctionCall(
            &raw mut (*cache).typioproc,
            bound_buf,
            (*cache).typioparam,
            typmod,
        );
        pfree((*bound_buf).data as *mut c_void);
    } else {
        (*upper).val = 0 as Datum;
    }

    pq_getmsgend(buf);

    /* finish constructing RangeBound representation */
    (*lower).infinite = (flags as c_int & RANGE_LB_INF) != 0;
    (*lower).inclusive = (flags as c_int & RANGE_LB_INC) != 0;
    (*lower).lower = true;
    (*upper).infinite = (flags as c_int & RANGE_UB_INF) != 0;
    (*upper).inclusive = (flags as c_int & RANGE_UB_INC) != 0;
    (*upper).lower = false;

    /* serialize and canonicalize */
    range = make_range(
        (*cache).typcache,
        lower,
        upper,
        (flags as c_int & RANGE_EMPTY) != 0,
        null_mut(),
    );

    RangeTypePGetDatum(range)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_send(fcinfo: FunctionCallInfo) -> Datum {
    let range: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();
    let cache: *mut RangeIOData;
    let flags: c_char;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;

    check_stack_depth(); /* recurses when subtype is a range type */

    initStringInfo(buf);

    cache = get_range_io_data(fcinfo, RangeTypeGetOid(range), IOFunc_send);

    /* deserialize */
    range_deserialize((*cache).typcache, range, lower, upper, &raw mut empty);
    flags = range_get_flags(range);

    /* construct output */
    pq_begintypsend(buf);

    pq_sendbyte(buf, flags as uint8);

    if RANGE_HAS_LBOUND(flags as c_int) {
        let bound: *mut bytea = SendFunctionCall(&raw mut (*cache).typioproc, (*lower).val);
        /* Size - int32 is computed in Size, then converted to uint32 */
        let bound_len: uint32 = VARSIZE(bound).wrapping_sub(VARHDRSZ as Size) as uint32;
        let bound_data: *mut c_char = VARDATA(bound);

        pq_sendint32(buf, bound_len);
        pq_sendbytes(buf, bound_data as *const c_void, bound_len as c_int);
    }

    if RANGE_HAS_UBOUND(flags as c_int) {
        let bound: *mut bytea = SendFunctionCall(&raw mut (*cache).typioproc, (*upper).val);
        /* Size - int32 is computed in Size, then converted to uint32 */
        let bound_len: uint32 = VARSIZE(bound).wrapping_sub(VARHDRSZ as Size) as uint32;
        let bound_data: *mut c_char = VARDATA(bound);

        pq_sendint32(buf, bound_len);
        pq_sendbytes(buf, bound_data as *const c_void, bound_len as c_int);
    }

    PointerGetDatum(pq_endtypsend(buf))
}

/*
 * get_range_io_data: get cached information needed for range type I/O
 *
 * The range I/O functions need a bit more cached info than other range
 * functions, so they store a RangeIOData struct in fn_extra, not just a
 * pointer to a type cache entry.
 */
unsafe fn get_range_io_data(
    fcinfo: FunctionCallInfo,
    rngtypid: Oid,
    func: IOFuncSelector,
) -> *mut RangeIOData {
    pg_func!(get_range_io_data);
    let mut cache: *mut RangeIOData = (*(*fcinfo).flinfo).fn_extra as *mut RangeIOData;

    if cache.is_null() || (*(*cache).typcache).type_id != rngtypid {
        /* filled in by get_type_io_data */
        let mut typlen: int16 = 0;
        let mut typbyval: bool = false;
        let mut typalign: c_char = 0;
        let mut typdelim: c_char = 0;
        let mut typiofunc: Oid = InvalidOid;

        cache = MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<RangeIOData>())
            as *mut RangeIOData;
        (*cache).typcache = lookup_type_cache(rngtypid, TYPECACHE_RANGE_INFO);
        if (*(*cache).typcache).rngelemtype.is_null() {
            elog!(ERROR, "type %u is not a range type", rngtypid);
        }

        /* get_type_io_data does more than we need, but is convenient */
        get_type_io_data(
            (*(*(*cache).typcache).rngelemtype).type_id,
            func,
            &raw mut typlen,
            &raw mut typbyval,
            &raw mut typalign,
            &raw mut typdelim,
            &raw mut (*cache).typioparam,
            &raw mut typiofunc,
        );

        if !OidIsValid(typiofunc) {
            /* this could only happen for receive or send */
            if func == IOFunc_receive {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "no binary input function available for type %s",
                        format_type_be((*(*(*cache).typcache).rngelemtype).type_id)
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "no binary output function available for type %s",
                        format_type_be((*(*(*cache).typcache).rngelemtype).type_id)
                    )
                );
            }
        }
        fmgr_info_cxt(
            typiofunc,
            &raw mut (*cache).typioproc,
            (*(*fcinfo).flinfo).fn_mcxt,
        );

        (*(*fcinfo).flinfo).fn_extra = cache as *mut c_void;
    }

    cache
}

/*
 *----------------------------------------------------------
 * GENERIC FUNCTIONS
 *----------------------------------------------------------
 */

/* Construct standard-form range value from two arguments */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_constructor2(fcinfo: FunctionCallInfo) -> Datum {
    let arg1: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let arg2: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let rngtypid: Oid = get_fn_expr_rettype((*fcinfo).flinfo);
    let range: *mut RangeType;
    let typcache: *mut TypeCacheEntry;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    typcache = range_get_typcache(fcinfo, rngtypid);

    (*lower).val = if PG_ARGISNULL(fcinfo, 0) {
        0 as Datum
    } else {
        arg1
    };
    (*lower).infinite = PG_ARGISNULL(fcinfo, 0);
    (*lower).inclusive = true;
    (*lower).lower = true;

    (*upper).val = if PG_ARGISNULL(fcinfo, 1) {
        0 as Datum
    } else {
        arg2
    };
    (*upper).infinite = PG_ARGISNULL(fcinfo, 1);
    (*upper).inclusive = false;
    (*upper).lower = false;

    range = make_range(typcache, lower, upper, false, null_mut());

    RangeTypePGetDatum(range)
}

/* Construct general range value from three arguments */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_constructor3(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_constructor3);
    let arg1: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let arg2: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let rngtypid: Oid = get_fn_expr_rettype((*fcinfo).flinfo);
    let range: *mut RangeType;
    let typcache: *mut TypeCacheEntry;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let flags: c_char;

    typcache = range_get_typcache(fcinfo, rngtypid);

    if PG_ARGISNULL(fcinfo, 2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_EXCEPTION),
            errmsg!("range constructor flags argument must not be null")
        );
    }

    flags = range_parse_flags(text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 2)));

    /* the char flags are promoted to int for the & */
    (*lower).val = if PG_ARGISNULL(fcinfo, 0) {
        0 as Datum
    } else {
        arg1
    };
    (*lower).infinite = PG_ARGISNULL(fcinfo, 0);
    (*lower).inclusive = (flags as c_int & RANGE_LB_INC) != 0;
    (*lower).lower = true;

    (*upper).val = if PG_ARGISNULL(fcinfo, 1) {
        0 as Datum
    } else {
        arg2
    };
    (*upper).infinite = PG_ARGISNULL(fcinfo, 1);
    (*upper).inclusive = (flags as c_int & RANGE_UB_INC) != 0;
    (*upper).lower = false;

    range = make_range(typcache, lower, upper, false, null_mut());

    RangeTypePGetDatum(range)
}

/* range -> subtype functions */

/* extract lower bound value */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_lower(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let typcache: *mut TypeCacheEntry;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    range_deserialize(typcache, r1, lower, upper, &raw mut empty);

    /* Return NULL if there's no finite lower bound */
    if empty || (*lower).infinite {
        PG_RETURN_NULL!(fcinfo);
    }

    (*lower).val
}

/* extract upper bound value */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_upper(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let typcache: *mut TypeCacheEntry;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    range_deserialize(typcache, r1, lower, upper, &raw mut empty);

    /* Return NULL if there's no finite upper bound */
    if empty || (*upper).infinite {
        PG_RETURN_NULL!(fcinfo);
    }

    (*upper).val
}

/* range -> bool functions */

/* the char flags are promoted to int for the & in each of these */

/* is range empty? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_empty(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let flags: c_char = range_get_flags(r1);

    BoolGetDatum((flags as c_int & RANGE_EMPTY) != 0)
}

/* is lower bound inclusive? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_lower_inc(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let flags: c_char = range_get_flags(r1);

    BoolGetDatum((flags as c_int & RANGE_LB_INC) != 0)
}

/* is upper bound inclusive? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_upper_inc(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let flags: c_char = range_get_flags(r1);

    BoolGetDatum((flags as c_int & RANGE_UB_INC) != 0)
}

/* is lower bound infinite? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_lower_inf(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let flags: c_char = range_get_flags(r1);

    BoolGetDatum((flags as c_int & RANGE_LB_INF) != 0)
}

/* is upper bound infinite? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_upper_inf(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let flags: c_char = range_get_flags(r1);

    BoolGetDatum((flags as c_int & RANGE_UB_INF) != 0)
}

/* range, element -> bool functions */

/* contains? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contains_elem(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let val: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r));

    BoolGetDatum(range_contains_elem_internal(typcache, r, val))
}

/* contained by? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn elem_contained_by_range(fcinfo: FunctionCallInfo) -> Datum {
    let val: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r));

    BoolGetDatum(range_contains_elem_internal(typcache, r, val))
}

/* range, range -> bool functions */

/* equality (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_eq_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    pg_func!(range_eq_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    if empty1 && empty2 {
        return true;
    }
    if empty1 != empty2 {
        return false;
    }

    if range_cmp_bounds(typcache, lower1, lower2) != 0 {
        return false;
    }

    if range_cmp_bounds(typcache, upper1, upper2) != 0 {
        return false;
    }

    true
}

/* equality */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_eq(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_eq_internal(typcache, r1, r2))
}

/* inequality (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_ne_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    !range_eq_internal(typcache, r1, r2)
}

/* inequality */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_ne(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_ne_internal(typcache, r1, r2))
}

/* contains? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contains(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_contains_internal(typcache, r1, r2))
}

/* contained by? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contained_by(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_contained_by_internal(typcache, r1, r2))
}

/* strictly left of? (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_before_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    pg_func!(range_before_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* An empty range is neither before nor after any other range */
    if empty1 || empty2 {
        return false;
    }

    range_cmp_bounds(typcache, upper1, lower2) < 0
}

/* strictly left of? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_before(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_before_internal(typcache, r1, r2))
}

/* strictly right of? (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_after_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    pg_func!(range_after_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* An empty range is neither before nor after any other range */
    if empty1 || empty2 {
        return false;
    }

    range_cmp_bounds(typcache, lower1, upper2) > 0
}

/* strictly right of? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_after(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_after_internal(typcache, r1, r2))
}

/*
 * Check if two bounds A and B are "adjacent", where A is an upper bound and B
 * is a lower bound. For the bounds to be adjacent, each subtype value must
 * satisfy strictly one of the bounds: there are no values which satisfy both
 * bounds (i.e. less than A and greater than B); and there are no values which
 * satisfy neither bound (i.e. greater than A and less than B).
 *
 * For discrete ranges, we rely on the canonicalization function to see if A..B
 * normalizes to empty. (If there is no canonicalization function, it's
 * impossible for such a range to normalize to empty, so we needn't bother to
 * try.)
 *
 * If A == B, the ranges are adjacent only if the bounds have different
 * inclusive flags (i.e., exactly one of the ranges includes the common
 * boundary point).
 *
 * And if A > B then the ranges are not adjacent in this order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bounds_adjacent(
    typcache: *mut TypeCacheEntry,
    mut boundA: RangeBound,
    mut boundB: RangeBound,
) -> bool {
    let cmp: c_int;

    Assert!(!boundA.lower && boundB.lower);

    cmp = range_cmp_bound_values(typcache, &raw const boundA, &raw const boundB);
    if cmp < 0 {
        let r: *mut RangeType;

        /*
         * Bounds do not overlap; see if there are points in between.
         */

        /* in a continuous subtype, there are assumed to be points between */
        if !OidIsValid((*typcache).rng_canonical_finfo.fn_oid) {
            return false;
        }

        /*
         * The bounds are of a discrete range type; so make a range A..B and
         * see if it's empty.
         */

        /* flip the inclusion flags */
        boundA.inclusive = !boundA.inclusive;
        boundB.inclusive = !boundB.inclusive;
        /* change upper/lower labels to avoid Assert failures */
        boundA.lower = true;
        boundB.lower = false;
        r = make_range(
            typcache,
            &raw mut boundA,
            &raw mut boundB,
            false,
            null_mut(),
        );
        return RangeIsEmpty(r);
    } else if cmp == 0 {
        return boundA.inclusive != boundB.inclusive;
    } else {
        return false; /* bounds overlap */
    }
}

/* adjacent to (but not overlapping)? (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_adjacent_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    pg_func!(range_adjacent_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* An empty range is not adjacent to any other range */
    if empty1 || empty2 {
        return false;
    }

    /*
     * Given two ranges A..B and C..D, the ranges are adjacent if and only if
     * B is adjacent to C, or D is adjacent to A.
     */
    bounds_adjacent(typcache, *upper1, *lower2) || bounds_adjacent(typcache, *upper2, *lower1)
}

/* adjacent to (but not overlapping)? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_adjacent(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_adjacent_internal(typcache, r1, r2))
}

/* overlaps? (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overlaps_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    pg_func!(range_overlaps_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* An empty range does not overlap any other range */
    if empty1 || empty2 {
        return false;
    }

    if range_cmp_bounds(typcache, lower1, lower2) >= 0
        && range_cmp_bounds(typcache, lower1, upper2) <= 0
    {
        return true;
    }

    if range_cmp_bounds(typcache, lower2, lower1) >= 0
        && range_cmp_bounds(typcache, lower2, upper1) <= 0
    {
        return true;
    }

    false
}

/* overlaps? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overlaps(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_overlaps_internal(typcache, r1, r2))
}

/* does not extend to right of? (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overleft_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    pg_func!(range_overleft_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* An empty range is neither before nor after any other range */
    if empty1 || empty2 {
        return false;
    }

    if range_cmp_bounds(typcache, upper1, upper2) <= 0 {
        return true;
    }

    false
}

/* does not extend to right of? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overleft(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_overleft_internal(typcache, r1, r2))
}

/* does not extend to left of? (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overright_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    pg_func!(range_overright_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* An empty range is neither before nor after any other range */
    if empty1 || empty2 {
        return false;
    }

    if range_cmp_bounds(typcache, lower1, lower2) >= 0 {
        return true;
    }

    false
}

/* does not extend to left of? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overright(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    BoolGetDatum(range_overright_internal(typcache, r1, r2))
}

/* range, range -> range functions */

/* set difference */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_minus(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_minus);
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let ret: *mut RangeType;
    let typcache: *mut TypeCacheEntry;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    ret = range_minus_internal(typcache, r1, r2);
    if !ret.is_null() {
        return RangeTypePGetDatum(ret);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_minus_internal(
    typcache: *mut TypeCacheEntry,
    r1: *mut RangeType,
    r2: *mut RangeType,
) -> *mut RangeType {
    pg_func!(range_minus_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;
    let cmp_l1l2: c_int;
    let cmp_l1u2: c_int;
    let cmp_u1l2: c_int;
    let cmp_u1u2: c_int;

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* if either is empty, r1 is the correct answer */
    if empty1 || empty2 {
        return r1;
    }

    cmp_l1l2 = range_cmp_bounds(typcache, lower1, lower2);
    cmp_l1u2 = range_cmp_bounds(typcache, lower1, upper2);
    cmp_u1l2 = range_cmp_bounds(typcache, upper1, lower2);
    cmp_u1u2 = range_cmp_bounds(typcache, upper1, upper2);

    if cmp_l1l2 < 0 && cmp_u1u2 > 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_EXCEPTION),
            errmsg!("result of range difference would not be contiguous")
        );
    }

    if cmp_l1u2 > 0 || cmp_u1l2 < 0 {
        return r1;
    }

    if cmp_l1l2 >= 0 && cmp_u1u2 <= 0 {
        return make_empty_range(typcache);
    }

    if cmp_l1l2 <= 0 && cmp_u1l2 >= 0 && cmp_u1u2 <= 0 {
        (*lower2).inclusive = !(*lower2).inclusive;
        (*lower2).lower = false; /* it will become the upper bound */
        return make_range(typcache, lower1, lower2, false, null_mut());
    }

    if cmp_l1l2 >= 0 && cmp_u1u2 >= 0 && cmp_l1u2 <= 0 {
        (*upper2).inclusive = !(*upper2).inclusive;
        (*upper2).lower = true; /* it will become the lower bound */
        return make_range(typcache, upper2, upper1, false, null_mut());
    }

    elog!(ERROR, "unexpected case in range_minus");
    /* the C's "return NULL;" here is unreachable after elog(ERROR) */
}

/*
 * Set union.  If strict is true, it is an error that the two input ranges
 * are not adjacent or overlapping.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_union_internal(
    typcache: *mut TypeCacheEntry,
    r1: *mut RangeType,
    r2: *mut RangeType,
    strict: bool,
) -> *mut RangeType {
    pg_func!(range_union_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;
    let result_lower: *mut RangeBound;
    let result_upper: *mut RangeBound;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* if either is empty, the other is the correct answer */
    if empty1 {
        return r2;
    }
    if empty2 {
        return r1;
    }

    if strict
        && !range_overlaps_internal(typcache, r1, r2)
        && !range_adjacent_internal(typcache, r1, r2)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_EXCEPTION),
            errmsg!("result of range union would not be contiguous")
        );
    }

    if range_cmp_bounds(typcache, lower1, lower2) < 0 {
        result_lower = lower1;
    } else {
        result_lower = lower2;
    }

    if range_cmp_bounds(typcache, upper1, upper2) > 0 {
        result_upper = upper1;
    } else {
        result_upper = upper2;
    }

    make_range(typcache, result_lower, result_upper, false, null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_union(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    RangeTypePGetDatum(range_union_internal(typcache, r1, r2, true))
}

/*
 * range merge: like set union, except also allow and account for non-adjacent
 * input ranges.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_merge(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    RangeTypePGetDatum(range_union_internal(typcache, r1, r2, false))
}

/* set intersection */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_intersect(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_intersect);
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    RangeTypePGetDatum(range_intersect_internal(typcache, r1, r2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_intersect_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> *mut RangeType {
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;
    let result_lower: *mut RangeBound;
    let result_upper: *mut RangeBound;

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    if empty1 || empty2 || !range_overlaps_internal(typcache, r1, r2) {
        return make_empty_range(typcache);
    }

    if range_cmp_bounds(typcache, lower1, lower2) >= 0 {
        result_lower = lower1;
    } else {
        result_lower = lower2;
    }

    if range_cmp_bounds(typcache, upper1, upper2) <= 0 {
        result_upper = upper1;
    } else {
        result_upper = upper2;
    }

    make_range(typcache, result_lower, result_upper, false, null_mut())
}

/* range, range -> range, range functions */

/*
 * range_split_internal - if r2 intersects the middle of r1, leaving non-empty
 * ranges on both sides, then return true and set output1 and output2 to the
 * results of r1 - r2 (in order). Otherwise return false and don't set output1
 * or output2. Neither input range should be empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_split_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
    output1: *mut *mut RangeType,
    output2: *mut *mut RangeType,
) -> bool {
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    if range_cmp_bounds(typcache, lower1, lower2) < 0
        && range_cmp_bounds(typcache, upper1, upper2) > 0
    {
        /*
         * Need to invert inclusive/exclusive for the lower2 and upper2
         * points. They can't be infinite though. We're allowed to overwrite
         * these RangeBounds since they only exist locally.
         */
        (*lower2).inclusive = !(*lower2).inclusive;
        (*lower2).lower = false;
        (*upper2).inclusive = !(*upper2).inclusive;
        (*upper2).lower = true;

        *output1 = make_range(typcache, lower1, lower2, false, null_mut());
        *output2 = make_range(typcache, upper2, upper1, false, null_mut());
        return true;
    }

    false
}

/*
 * range_minus_multi - like range_minus but as a SRF to accommodate splits,
 * with no result rows if the result would be empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_minus_multi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_minus_multi);
    #[repr(C)]
    struct range_minus_multi_fctx {
        rs: [*mut RangeType; 2],
        n: c_int,
    }

    let mut funcctx: *mut FuncCallContext;
    let mut fctx: *mut range_minus_multi_fctx;
    let oldcontext: MemoryContext;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let r1: *mut RangeType;
        let r2: *mut RangeType;
        let rngtypid: Oid;
        let typcache: *mut TypeCacheEntry;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        r1 = PG_GETARG_RANGE_P(fcinfo, 0);
        r2 = PG_GETARG_RANGE_P(fcinfo, 1);

        /* Different types should be prevented by ANYRANGE matching rules */
        if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
            elog!(ERROR, "range types do not match");
        }

        /* allocate memory for user context */
        fctx = palloc_object::<range_minus_multi_fctx>();

        /*
         * Initialize state. We can't store the range typcache in fn_extra
         * because the caller uses that for the SRF state.
         */
        rngtypid = RangeTypeGetOid(r1);
        typcache = lookup_type_cache(rngtypid, TYPECACHE_RANGE_INFO);
        if (*typcache).rngelemtype.is_null() {
            elog!(ERROR, "type %u is not a range type", rngtypid);
        }
        /* the array fctx->rs decays to a pointer to its first element */
        range_minus_multi_internal(
            typcache,
            r1,
            r2,
            (&raw mut (*fctx).rs) as *mut *mut RangeType,
            &raw mut (*fctx).n,
        );

        (*funcctx).user_fctx = fctx as *mut c_void;
        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    fctx = (*funcctx).user_fctx as *mut range_minus_multi_fctx;

    /* the int n is converted to uint64 for the comparison */
    if (*funcctx).call_cntr < (*fctx).n as uint64 {
        /*
         * We must keep these on separate lines because SRF_RETURN_NEXT does
         * call_cntr++:
         */
        let ret: *mut RangeType =
            *((&raw mut (*fctx).rs) as *mut *mut RangeType).add((*funcctx).call_cntr as usize);

        SRF_RETURN_NEXT!(fcinfo, funcctx, RangeTypePGetDatum(ret));
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * range_minus_multi_internal - Subtracts r2 from r1
 *
 * The subtraction can produce zero, one, or two resulting ranges. We return
 * the results by setting outputs and outputn to the ranges remaining and their
 * count (respectively). The results will never contain empty ranges and will
 * be ordered. Caller should set outputs to a two-element array of RangeType
 * pointers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_minus_multi_internal(
    typcache: *mut TypeCacheEntry,
    r1: *mut RangeType,
    r2: *mut RangeType,
    outputs: *mut *mut RangeType,
    outputn: *mut c_int,
) {
    pg_func!(range_minus_multi_internal);
    let cmp_l1l2: c_int;
    let cmp_l1u2: c_int;
    let cmp_u1l2: c_int;
    let cmp_u1u2: c_int;
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    if empty1 {
        /* if r1 is empty then r1 - r2 is empty, so return zero results */
        *outputn = 0;
        return;
    } else if empty2 {
        /* r2 is empty so the result is just r1 (which we know is not empty) */
        *outputs.add(0) = r1;
        *outputn = 1;
        return;
    }

    /*
     * Use the same logic as range_minus_internal, but support the split case
     */
    cmp_l1l2 = range_cmp_bounds(typcache, lower1, lower2);
    cmp_l1u2 = range_cmp_bounds(typcache, lower1, upper2);
    cmp_u1l2 = range_cmp_bounds(typcache, upper1, lower2);
    cmp_u1u2 = range_cmp_bounds(typcache, upper1, upper2);

    if cmp_l1l2 < 0 && cmp_u1u2 > 0 {
        (*lower2).inclusive = !(*lower2).inclusive;
        (*lower2).lower = false; /* it will become the upper bound */
        *outputs.add(0) = make_range(typcache, lower1, lower2, false, null_mut());

        (*upper2).inclusive = !(*upper2).inclusive;
        (*upper2).lower = true; /* it will become the lower bound */
        *outputs.add(1) = make_range(typcache, upper2, upper1, false, null_mut());

        *outputn = 2;
    } else if cmp_l1u2 > 0 || cmp_u1l2 < 0 {
        *outputs.add(0) = r1;
        *outputn = 1;
    } else if cmp_l1l2 >= 0 && cmp_u1u2 <= 0 {
        *outputn = 0;
    } else if cmp_l1l2 <= 0 && cmp_u1l2 >= 0 && cmp_u1u2 <= 0 {
        (*lower2).inclusive = !(*lower2).inclusive;
        (*lower2).lower = false; /* it will become the upper bound */
        *outputs.add(0) = make_range(typcache, lower1, lower2, false, null_mut());
        *outputn = 1;
    } else if cmp_l1l2 >= 0 && cmp_u1u2 >= 0 && cmp_l1u2 <= 0 {
        (*upper2).inclusive = !(*upper2).inclusive;
        (*upper2).lower = true; /* it will become the lower bound */
        *outputs.add(0) = make_range(typcache, upper2, upper1, false, null_mut());
        *outputn = 1;
    } else {
        elog!(ERROR, "unexpected case in range_minus_multi");
    }
}

/* range -> range aggregate functions */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_intersect_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_intersect_agg_transfn);
    /* filled in by AggCheckCallContext */
    let mut aggContext: MemoryContext = null_mut();
    let rngtypoid: Oid;
    let typcache: *mut TypeCacheEntry;
    let mut result: *mut RangeType;
    let current: *mut RangeType;

    if AggCheckCallContext(fcinfo, &raw mut aggContext) == 0 {
        elog!(
            ERROR,
            "range_intersect_agg_transfn called in non-aggregate context"
        );
    }

    rngtypoid = get_fn_expr_argtype((*fcinfo).flinfo, 1);
    if !type_is_range(rngtypoid) {
        elog!(ERROR, "range_intersect_agg must be called with a range");
    }

    typcache = range_get_typcache(fcinfo, rngtypoid);

    /* strictness ensures these are non-null */
    result = PG_GETARG_RANGE_P(fcinfo, 0);
    current = PG_GETARG_RANGE_P(fcinfo, 1);

    result = range_intersect_internal(typcache, result, current);
    RangeTypePGetDatum(result)
}

/* Btree support */

/* btree comparator */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_cmp(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_cmp);
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;
    let mut cmp: c_int;

    check_stack_depth(); /* recurses when subtype is a range type */

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* For b-tree use, empty ranges sort before all else */
    if empty1 && empty2 {
        cmp = 0;
    } else if empty1 {
        cmp = -1;
    } else if empty2 {
        cmp = 1;
    } else {
        cmp = range_cmp_bounds(typcache, lower1, lower2);
        if cmp == 0 {
            cmp = range_cmp_bounds(typcache, upper1, upper2);
        }
    }

    PG_FREE_IF_COPY(fcinfo, r1, 0);
    PG_FREE_IF_COPY(fcinfo, r2, 1);

    Int32GetDatum(cmp)
}

/* Sort support strategy routine */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    (*ssup).comparator = Some(range_fast_cmp);
    (*ssup).ssup_extra = null_mut();

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * like range_cmp, but uses the new sortsupport interface
 *
 * Static in the C, but stored in a C function pointer, so it has the C ABI.
 */
unsafe extern "C" fn range_fast_cmp(a: Datum, b: Datum, ssup: SortSupport) -> c_int {
    let range_a: *mut RangeType = DatumGetRangeTypeP(a);
    let range_b: *mut RangeType = DatumGetRangeTypeP(b);
    let typcache: *mut TypeCacheEntry;
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;
    let mut cmp: c_int;

    /* cache the range info between calls */
    if (*ssup).ssup_extra.is_null() {
        Assert!(RangeTypeGetOid(range_a) == RangeTypeGetOid(range_b));
        (*ssup).ssup_extra =
            lookup_type_cache(RangeTypeGetOid(range_a), TYPECACHE_RANGE_INFO) as *mut c_void;
    }
    typcache = (*ssup).ssup_extra as *mut TypeCacheEntry;

    range_deserialize(typcache, range_a, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, range_b, lower2, upper2, &raw mut empty2);

    /* For b-tree use, empty ranges sort before all else */
    if empty1 && empty2 {
        cmp = 0;
    } else if empty1 {
        cmp = -1;
    } else if empty2 {
        cmp = 1;
    } else {
        cmp = range_cmp_bounds(typcache, lower1, lower2);
        if cmp == 0 {
            cmp = range_cmp_bounds(typcache, upper1, upper2);
        }
    }

    if range_a as Pointer != DatumGetPointer(a) {
        pfree(range_a as *mut c_void);
    }
    if range_b as Pointer != DatumGetPointer(b) {
        pfree(range_b as *mut c_void);
    }

    cmp
}

/* inequality operators using the range_cmp function */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_lt(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: c_int = DatumGetInt32(range_cmp(fcinfo));

    BoolGetDatum(cmp < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_le(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: c_int = DatumGetInt32(range_cmp(fcinfo));

    BoolGetDatum(cmp <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_ge(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: c_int = DatumGetInt32(range_cmp(fcinfo));

    BoolGetDatum(cmp >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_gt(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: c_int = DatumGetInt32(range_cmp(fcinfo));

    BoolGetDatum(cmp > 0)
}

/* Hash support */

/* hash a range value */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_range(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hash_range);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mut result: uint32;
    let typcache: *mut TypeCacheEntry;
    let mut scache: *mut TypeCacheEntry;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;
    let flags: c_char;
    let lower_hash: uint32;
    let upper_hash: uint32;

    check_stack_depth(); /* recurses when subtype is a range type */

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r));

    /* deserialize */
    range_deserialize(typcache, r, lower, upper, &raw mut empty);
    flags = range_get_flags(r);

    /*
     * Look up the element type's hash function, if not done already.
     */
    scache = (*typcache).rngelemtype;
    if !OidIsValid((*scache).hash_proc_finfo.fn_oid) {
        scache = lookup_type_cache((*scache).type_id, TYPECACHE_HASH_PROC_FINFO);
        if !OidIsValid((*scache).hash_proc_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify a hash function for type %s",
                    format_type_be((*scache).type_id)
                )
            );
        }
    }

    /*
     * Apply the hash function to each bound.
     */
    /* the char flags are promoted to int for the & */
    if RANGE_HAS_LBOUND(flags as c_int) {
        lower_hash = DatumGetUInt32(FunctionCall1Coll(
            &raw mut (*scache).hash_proc_finfo,
            (*typcache).rng_collation,
            (*lower).val,
        ));
    } else {
        lower_hash = 0;
    }

    if RANGE_HAS_UBOUND(flags as c_int) {
        upper_hash = DatumGetUInt32(FunctionCall1Coll(
            &raw mut (*scache).hash_proc_finfo,
            (*typcache).rng_collation,
            (*upper).val,
        ));
    } else {
        upper_hash = 0;
    }

    /* Merge hashes of flags and bounds */
    /* (uint32) of the char flags sign-extends where char is signed, as in C */
    result = hash_bytes_uint32(flags as uint32);
    result ^= lower_hash;
    result = pg_rotate_left32(result, 1);
    result ^= upper_hash;

    /* PG_RETURN_INT32 converts the uint32 to int32 */
    Int32GetDatum(result as int32)
}

/*
 * Returns 64-bit value by hashing a value to a 64-bit value, with a seed.
 * Otherwise, similar to hash_range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_range_extended(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hash_range_extended);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let seed: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let mut result: uint64;
    let typcache: *mut TypeCacheEntry;
    let mut scache: *mut TypeCacheEntry;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;
    let flags: c_char;
    let lower_hash: uint64;
    let upper_hash: uint64;

    check_stack_depth();

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r));

    range_deserialize(typcache, r, lower, upper, &raw mut empty);
    flags = range_get_flags(r);

    scache = (*typcache).rngelemtype;
    if !OidIsValid((*scache).hash_extended_proc_finfo.fn_oid) {
        scache = lookup_type_cache((*scache).type_id, TYPECACHE_HASH_EXTENDED_PROC_FINFO);
        if !OidIsValid((*scache).hash_extended_proc_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify a hash function for type %s",
                    format_type_be((*scache).type_id)
                )
            );
        }
    }

    /* the char flags are promoted to int for the & */
    if RANGE_HAS_LBOUND(flags as c_int) {
        lower_hash = DatumGetUInt64(FunctionCall2Coll(
            &raw mut (*scache).hash_extended_proc_finfo,
            (*typcache).rng_collation,
            (*lower).val,
            seed,
        ));
    } else {
        lower_hash = 0;
    }

    if RANGE_HAS_UBOUND(flags as c_int) {
        upper_hash = DatumGetUInt64(FunctionCall2Coll(
            &raw mut (*scache).hash_extended_proc_finfo,
            (*typcache).rng_collation,
            (*upper).val,
            seed,
        ));
    } else {
        upper_hash = 0;
    }

    /* Merge hashes of flags and bounds */
    /*
     * (uint32) of the char flags sign-extends where char is signed, as in C;
     * the int64 seed is converted to the uint64 parameter.
     */
    result = DatumGetUInt64(hash_uint32_extended(
        flags as uint32,
        DatumGetInt64(seed) as uint64,
    ));
    result ^= lower_hash;
    result = ROTATE_HIGH_AND_LOW_32BITS(result);
    result ^= upper_hash;

    UInt64GetDatum(result)
}

/*
 *----------------------------------------------------------
 * CANONICAL FUNCTIONS
 *
 *	 Functions for specific built-in range types.
 *----------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4range_canonical(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int4range_canonical);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let typcache: *mut TypeCacheEntry;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r));

    range_deserialize(typcache, r, lower, upper, &raw mut empty);

    if empty {
        return RangeTypePGetDatum(r);
    }

    if !(*lower).infinite && !(*lower).inclusive {
        let bnd: int32 = DatumGetInt32((*lower).val);

        /* Handle possible overflow manually */
        if unlikely(bnd == PG_INT32_MAX) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("integer out of range")
            );
        }
        (*lower).val = Int32GetDatum(bnd.wrapping_add(1));
        (*lower).inclusive = true;
    }

    if !(*upper).infinite && (*upper).inclusive {
        let bnd: int32 = DatumGetInt32((*upper).val);

        /* Handle possible overflow manually */
        if unlikely(bnd == PG_INT32_MAX) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("integer out of range")
            );
        }
        (*upper).val = Int32GetDatum(bnd.wrapping_add(1));
        (*upper).inclusive = false;
    }

    RangeTypePGetDatum(range_serialize(typcache, lower, upper, false, escontext))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8range_canonical(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(int8range_canonical);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let typcache: *mut TypeCacheEntry;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r));

    range_deserialize(typcache, r, lower, upper, &raw mut empty);

    if empty {
        return RangeTypePGetDatum(r);
    }

    if !(*lower).infinite && !(*lower).inclusive {
        let bnd: int64 = DatumGetInt64((*lower).val);

        /* Handle possible overflow manually */
        if unlikely(bnd == PG_INT64_MAX) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("bigint out of range")
            );
        }
        (*lower).val = Int64GetDatum(bnd.wrapping_add(1));
        (*lower).inclusive = true;
    }

    if !(*upper).infinite && (*upper).inclusive {
        let bnd: int64 = DatumGetInt64((*upper).val);

        /* Handle possible overflow manually */
        if unlikely(bnd == PG_INT64_MAX) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("bigint out of range")
            );
        }
        (*upper).val = Int64GetDatum(bnd.wrapping_add(1));
        (*upper).inclusive = false;
    }

    RangeTypePGetDatum(range_serialize(typcache, lower, upper, false, escontext))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn daterange_canonical(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(daterange_canonical);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let typcache: *mut TypeCacheEntry;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r));

    range_deserialize(typcache, r, lower, upper, &raw mut empty);

    if empty {
        return RangeTypePGetDatum(r);
    }

    if !(*lower).infinite && !DATE_NOT_FINITE(DatumGetDateADT((*lower).val)) && !(*lower).inclusive
    {
        let mut bnd: DateADT = DatumGetDateADT((*lower).val);

        /* Check for overflow -- note we already eliminated PG_INT32_MAX */
        bnd = bnd.wrapping_add(1);
        if unlikely(!IS_VALID_DATE(bnd)) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("date out of range")
            );
        }
        (*lower).val = DateADTGetDatum(bnd);
        (*lower).inclusive = true;
    }

    if !(*upper).infinite && !DATE_NOT_FINITE(DatumGetDateADT((*upper).val)) && (*upper).inclusive {
        let mut bnd: DateADT = DatumGetDateADT((*upper).val);

        /* Check for overflow -- note we already eliminated PG_INT32_MAX */
        bnd = bnd.wrapping_add(1);
        if unlikely(!IS_VALID_DATE(bnd)) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_DATETIME_VALUE_OUT_OF_RANGE),
                errmsg!("date out of range")
            );
        }
        (*upper).val = DateADTGetDatum(bnd);
        (*upper).inclusive = false;
    }

    RangeTypePGetDatum(range_serialize(typcache, lower, upper, false, escontext))
}

/*
 *----------------------------------------------------------
 * SUBTYPE_DIFF FUNCTIONS
 *
 * Functions for specific built-in range types.
 *
 * Note that subtype_diff does return the difference, not the absolute value
 * of the difference, and it must take care to avoid overflow.
 *----------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int4range_subdiff(fcinfo: FunctionCallInfo) -> Datum {
    let v1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let v2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Float8GetDatum(v1 as float8 - v2 as float8)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn int8range_subdiff(fcinfo: FunctionCallInfo) -> Datum {
    let v1: int64 = PG_GETARG_INT64(fcinfo, 0);
    let v2: int64 = PG_GETARG_INT64(fcinfo, 1);

    Float8GetDatum(v1 as float8 - v2 as float8)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn numrange_subdiff(fcinfo: FunctionCallInfo) -> Datum {
    let v1: Numeric = PG_GETARG_NUMERIC(fcinfo, 0);
    let v2: Numeric = PG_GETARG_NUMERIC(fcinfo, 1);
    let numresult: Numeric;
    let floatresult: float8;
    /* {T_ErrorSaveContext}: the other members are zero-initialized */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    /*
     * The difference can exceed numeric's range, or be unrepresentable in
     * float8.  None of the callers is prepared to handle an error, so
     * saturate to infinity (or round to zero) instead.
     */
    numresult = numeric_sub_safe(v1, v2, &raw mut escontext as *mut Node);
    if escontext.error_occurred {
        /* The values v1 and v2 may be in arbitrary order. */
        if DatumGetBool(DirectFunctionCall2(
            numeric_lt,
            NumericGetDatum(v1),
            NumericGetDatum(v2),
        )) {
            floatresult = -get_float8_infinity();
        } else {
            floatresult = get_float8_infinity();
        }
    } else {
        floatresult = DatumGetFloat8(DirectFunctionCall1(
            numeric_float8_no_overflow,
            NumericGetDatum(numresult),
        ));
        pfree(numresult as *mut c_void);
    }

    PG_FREE_IF_COPY(fcinfo, v1, 0);
    PG_FREE_IF_COPY(fcinfo, v2, 1);

    Float8GetDatum(floatresult)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn daterange_subdiff(fcinfo: FunctionCallInfo) -> Datum {
    let v1: int32 = PG_GETARG_INT32(fcinfo, 0);
    let v2: int32 = PG_GETARG_INT32(fcinfo, 1);

    Float8GetDatum(v1 as float8 - v2 as float8)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsrange_subdiff(fcinfo: FunctionCallInfo) -> Datum {
    let v1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let v2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let result: float8;

    /* the int64 USECS_PER_SEC is converted to double for the division */
    result = (v1 as float8 - v2 as float8) / USECS_PER_SEC as float8;
    Float8GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tstzrange_subdiff(fcinfo: FunctionCallInfo) -> Datum {
    let v1: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 0);
    let v2: Timestamp = PG_GETARG_TIMESTAMP(fcinfo, 1);
    let result: float8;

    /* the int64 USECS_PER_SEC is converted to double for the division */
    result = (v1 as float8 - v2 as float8) / USECS_PER_SEC as float8;
    Float8GetDatum(result)
}

/*
 *----------------------------------------------------------
 * SUPPORT FUNCTIONS
 *
 *	 These functions aren't in pg_proc, but are useful for
 *	 defining new generic range functions in C.
 *----------------------------------------------------------
 */

/*
 * range_get_typcache: get cached information about a range type
 *
 * This is for use by range-related functions that follow the convention
 * of using the fn_extra field as a pointer to the type cache entry for
 * the range type.  Functions that need to cache more information than
 * that must fend for themselves.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_get_typcache(
    fcinfo: FunctionCallInfo,
    rngtypid: Oid,
) -> *mut TypeCacheEntry {
    pg_func!(range_get_typcache);
    let mut typcache: *mut TypeCacheEntry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;

    if typcache.is_null() || (*typcache).type_id != rngtypid {
        typcache = lookup_type_cache(rngtypid, TYPECACHE_RANGE_INFO);
        if (*typcache).rngelemtype.is_null() {
            elog!(ERROR, "type %u is not a range type", rngtypid);
        }
        (*(*fcinfo).flinfo).fn_extra = typcache as *mut c_void;
    }

    typcache
}

/*
 * range_serialize: construct a range value from bounds and empty-flag
 *
 * This does not force canonicalization of the range value.  In most cases,
 * external callers should only be canonicalization functions.  Note that
 * we perform some datatype-independent canonicalization checks anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_serialize(
    typcache: *mut TypeCacheEntry,
    lower: *mut RangeBound,
    upper: *mut RangeBound,
    empty: bool,
    escontext: *mut Node,
) -> *mut RangeType {
    pg_func!(range_serialize);
    let range: *mut RangeType;
    let cmp: c_int;
    let mut msize: Size;
    let mut ptr: Pointer;
    let typlen: int16;
    let typbyval: bool;
    let typalign: c_char;
    let typstorage: c_char;
    let mut flags: c_char = 0;

    /*
     * Verify range is not invalid on its face, and construct flags value,
     * preventing any non-canonical combinations such as infinite+inclusive.
     */
    Assert!((*lower).lower);
    Assert!(!(*upper).lower);

    /* the char flags are promoted to int for each |=, and the result stored back */
    if empty {
        flags = (flags as c_int | RANGE_EMPTY) as c_char;
    } else {
        cmp = range_cmp_bound_values(typcache, lower, upper);

        /* error check: if lower bound value is above upper, it's wrong */
        if cmp > 0 {
            ereturn!(
                escontext,
                null_mut(),
                errcode(ERRCODE_DATA_EXCEPTION),
                errmsg!("range lower bound must be less than or equal to range upper bound")
            );
        }

        /* if bounds are equal, and not both inclusive, range is empty */
        if cmp == 0 && !((*lower).inclusive && (*upper).inclusive) {
            flags = (flags as c_int | RANGE_EMPTY) as c_char;
        } else {
            /* infinite boundaries are never inclusive */
            if (*lower).infinite {
                flags = (flags as c_int | RANGE_LB_INF) as c_char;
            } else if (*lower).inclusive {
                flags = (flags as c_int | RANGE_LB_INC) as c_char;
            }
            if (*upper).infinite {
                flags = (flags as c_int | RANGE_UB_INF) as c_char;
            } else if (*upper).inclusive {
                flags = (flags as c_int | RANGE_UB_INC) as c_char;
            }
        }
    }

    /* Fetch information about range's element type */
    typlen = (*(*typcache).rngelemtype).typlen;
    typbyval = (*(*typcache).rngelemtype).typbyval;
    typalign = (*(*typcache).rngelemtype).typalign;
    typstorage = (*(*typcache).rngelemtype).typstorage;

    /* Count space for varlena header and range type's OID */
    msize = size_of::<RangeType>();
    Assert!(msize == MAXALIGN(msize));

    /* Count space for bounds */
    if RANGE_HAS_LBOUND(flags as c_int) {
        /*
         * Make sure item to be inserted is not toasted.  It is essential that
         * we not insert an out-of-line toast value pointer into a range
         * object, for the same reasons that arrays and records can't contain
         * them.  It would work to store a compressed-in-line value, but we
         * prefer to decompress and then let compression be applied to the
         * whole range object if necessary.  But, unlike arrays, we do allow
         * short-header varlena objects to stay as-is.
         */
        if typlen == -1 {
            (*lower).val = PointerGetDatum(PG_DETOAST_DATUM_PACKED((*lower).val));
        }

        msize = datum_compute_size(msize, (*lower).val, typbyval, typalign, typlen, typstorage);
    }

    if RANGE_HAS_UBOUND(flags as c_int) {
        /* Make sure item to be inserted is not toasted */
        if typlen == -1 {
            (*upper).val = PointerGetDatum(PG_DETOAST_DATUM_PACKED((*upper).val));
        }

        msize = datum_compute_size(msize, (*upper).val, typbyval, typalign, typlen, typstorage);
    }

    /* Add space for flag byte */
    msize = msize.wrapping_add(size_of::<c_char>());

    /* Note: zero-fill is required here, just as in heap tuples */
    range = palloc0(msize) as *mut RangeType;
    SET_VARSIZE(range, msize);

    /* Now fill in the datum */
    (*range).rangetypid = (*typcache).type_id;

    ptr = range.add(1) as *mut c_char as Pointer;

    if RANGE_HAS_LBOUND(flags as c_int) {
        Assert!((*lower).lower);
        /* the void * is converted to the char * parameter, and the result back */
        ptr = datum_write(
            ptr as *mut c_char,
            (*lower).val,
            typbyval,
            typalign,
            typlen,
            typstorage,
        ) as Pointer;
    }

    if RANGE_HAS_UBOUND(flags as c_int) {
        Assert!(!(*upper).lower);
        ptr = datum_write(
            ptr as *mut c_char,
            (*upper).val,
            typbyval,
            typalign,
            typlen,
            typstorage,
        ) as Pointer;
    }

    *(ptr as *mut c_char) = flags;

    range
}

/*
 * range_deserialize: deconstruct a range value
 *
 * NB: the given range object must be fully detoasted; it cannot have a
 * short varlena header.
 *
 * Note that if the element type is pass-by-reference, the datums in the
 * RangeBound structs will be pointers into the given range object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_deserialize(
    typcache: *mut TypeCacheEntry,
    range: *const RangeType,
    lower: *mut RangeBound,
    upper: *mut RangeBound,
    empty: *mut bool,
) {
    let flags: c_char;
    let typlen: int16;
    let typbyval: bool;
    let typalign: c_char;
    let mut ptr: *const c_char;
    let lbound: Datum;
    let ubound: Datum;

    /* assert caller passed the right typcache entry */
    Assert!(RangeTypeGetOid(range) == (*typcache).type_id);

    /* fetch the flag byte from datum's last byte */
    flags = *(range as *const c_char).add(VARSIZE(range)).sub(1);

    /* fetch information about range's element type */
    typlen = (*(*typcache).rngelemtype).typlen;
    typbyval = (*(*typcache).rngelemtype).typbyval;
    typalign = (*(*typcache).rngelemtype).typalign;

    /* initialize data pointer just after the range OID */
    ptr = range.add(1) as *const c_char;

    /* fetch lower bound, if any */
    /* the char flags are promoted to int for the & */
    if RANGE_HAS_LBOUND(flags as c_int) {
        /* att_align_pointer cannot be necessary here */
        lbound = fetch_att(ptr, typbyval, typlen as c_int);
        /* the macro adds to the char * itself: computed on its address */
        ptr = ptr.with_addr(att_addlength_pointer(ptr.addr(), typlen as c_int, ptr));
    } else {
        lbound = 0 as Datum;
    }

    /* fetch upper bound, if any */
    if RANGE_HAS_UBOUND(flags as c_int) {
        /* the macro takes the char * as a uintptr_t, converted back */
        ptr = ptr.with_addr(att_align_pointer(
            ptr.addr(),
            typalign,
            typlen as c_int,
            ptr,
        ));
        ubound = fetch_att(ptr, typbyval, typlen as c_int);
        /* no need for att_addlength_pointer */
    } else {
        ubound = 0 as Datum;
    }

    /* emit results */

    *empty = (flags as c_int & RANGE_EMPTY) != 0;

    (*lower).val = lbound;
    (*lower).infinite = (flags as c_int & RANGE_LB_INF) != 0;
    (*lower).inclusive = (flags as c_int & RANGE_LB_INC) != 0;
    (*lower).lower = true;

    (*upper).val = ubound;
    (*upper).infinite = (flags as c_int & RANGE_UB_INF) != 0;
    (*upper).inclusive = (flags as c_int & RANGE_UB_INC) != 0;
    (*upper).lower = false;
}

/*
 * range_get_flags: just get the flags from a RangeType value.
 *
 * This is frequently useful in places that only need the flags and not
 * the full results of range_deserialize.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_get_flags(range: *const RangeType) -> c_char {
    /* fetch the flag byte from datum's last byte */
    *(range as *const c_char).add(VARSIZE(range)).sub(1)
}

/*
 * range_set_contain_empty: set the RANGE_CONTAIN_EMPTY bit in the value.
 *
 * This is only needed in GiST operations, so we don't include a provision
 * for setting it in range_serialize; rather, this function must be applied
 * afterwards.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_set_contain_empty(range: *mut RangeType) {
    let flagsp: *mut c_char;

    /* flag byte is datum's last byte */
    flagsp = (range as *mut c_char).add(VARSIZE(range)).sub(1);

    /* the char is promoted to int for the |=, and the result stored back */
    *flagsp = (*flagsp as c_int | RANGE_CONTAIN_EMPTY) as c_char;
}

/*
 * This both serializes and canonicalizes (if applicable) the range.
 * This should be used by most callers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_range(
    typcache: *mut TypeCacheEntry,
    lower: *mut RangeBound,
    upper: *mut RangeBound,
    empty: bool,
    escontext: *mut Node,
) -> *mut RangeType {
    pg_func!(make_range);
    let mut range: *mut RangeType;

    range = range_serialize(typcache, lower, upper, empty, escontext);

    if SOFT_ERROR_OCCURRED(escontext) {
        return null_mut();
    }

    /* no need to call canonical on empty ranges ... */
    if OidIsValid((*typcache).rng_canonical_finfo.fn_oid) && !RangeIsEmpty(range) {
        /* Do this the hard way so that we can pass escontext */
        LOCAL_FCINFO!(fcinfo, 1);
        let result: Datum;

        InitFunctionCallInfoData(
            fcinfo,
            &raw mut (*typcache).rng_canonical_finfo,
            1 as c_short,
            InvalidOid,
            escontext,
            null_mut(),
        );

        /* fcinfo->args[0], through the flexible array member */
        (*(&raw mut (*fcinfo).args).cast::<NullableDatum>().add(0)).value =
            RangeTypePGetDatum(range);
        (*(&raw mut (*fcinfo).args).cast::<NullableDatum>().add(0)).isnull = false;

        result = FunctionCallInvoke(fcinfo);

        if SOFT_ERROR_OCCURRED(escontext) {
            return null_mut();
        }

        /* Should not get a null result if there was no error */
        if (*fcinfo).isnull {
            elog!(
                ERROR,
                "function %u returned NULL",
                (*typcache).rng_canonical_finfo.fn_oid
            );
        }

        range = DatumGetRangeTypeP(result);
    }

    range
}

/*
 * Compare two range boundary points, returning <0, 0, or >0 according to
 * whether b1 is less than, equal to, or greater than b2.
 *
 * The boundaries can be any combination of upper and lower; so it's useful
 * for a variety of operators.
 *
 * The simple case is when b1 and b2 are both finite and inclusive, in which
 * case the result is just a comparison of the values held in b1 and b2.
 *
 * If a bound is exclusive, then we need to know whether it's a lower bound,
 * in which case we treat the boundary point as "just greater than" the held
 * value; or an upper bound, in which case we treat the boundary point as
 * "just less than" the held value.
 *
 * If a bound is infinite, it represents minus infinity (less than every other
 * point) if it's a lower bound; or plus infinity (greater than every other
 * point) if it's an upper bound.
 *
 * There is only one case where two boundaries compare equal but are not
 * identical: when both bounds are inclusive and hold the same finite value,
 * but one is an upper bound and the other a lower bound.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_cmp_bounds(
    typcache: *mut TypeCacheEntry,
    b1: *const RangeBound,
    b2: *const RangeBound,
) -> c_int {
    let result: int32;

    /*
     * First, handle cases involving infinity, which don't require invoking
     * the comparison proc.
     */
    if (*b1).infinite && (*b2).infinite {
        /*
         * Both are infinity, so they are equal unless one is lower and the
         * other not.
         */
        if (*b1).lower == (*b2).lower {
            return 0;
        } else {
            return if (*b1).lower { -1 } else { 1 };
        }
    } else if (*b1).infinite {
        return if (*b1).lower { -1 } else { 1 };
    } else if (*b2).infinite {
        return if (*b2).lower { 1 } else { -1 };
    }

    /*
     * Both boundaries are finite, so compare the held values.
     */
    result = DatumGetInt32(FunctionCall2Coll(
        &raw mut (*typcache).rng_cmp_proc_finfo,
        (*typcache).rng_collation,
        (*b1).val,
        (*b2).val,
    ));

    /*
     * If the comparison is anything other than equal, we're done. If they
     * compare equal though, we still have to consider whether the boundaries
     * are inclusive or exclusive.
     */
    if result == 0 {
        if !(*b1).inclusive && !(*b2).inclusive {
            /* both are exclusive */
            if (*b1).lower == (*b2).lower {
                return 0;
            } else {
                return if (*b1).lower { 1 } else { -1 };
            }
        } else if !(*b1).inclusive {
            return if (*b1).lower { 1 } else { -1 };
        } else if !(*b2).inclusive {
            return if (*b2).lower { -1 } else { 1 };
        } else {
            /*
             * Both are inclusive and the values held are equal, so they are
             * equal regardless of whether they are upper or lower boundaries,
             * or a mix.
             */
            return 0;
        }
    }

    result
}

/*
 * Compare two range boundary point values, returning <0, 0, or >0 according
 * to whether b1 is less than, equal to, or greater than b2.
 *
 * This is similar to but simpler than range_cmp_bounds().  We just compare
 * the values held in b1 and b2, ignoring inclusive/exclusive flags.  The
 * lower/upper flags only matter for infinities, where they tell us if the
 * infinity is plus or minus.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_cmp_bound_values(
    typcache: *mut TypeCacheEntry,
    b1: *const RangeBound,
    b2: *const RangeBound,
) -> c_int {
    /*
     * First, handle cases involving infinity, which don't require invoking
     * the comparison proc.
     */
    if (*b1).infinite && (*b2).infinite {
        /*
         * Both are infinity, so they are equal unless one is lower and the
         * other not.
         */
        if (*b1).lower == (*b2).lower {
            return 0;
        } else {
            return if (*b1).lower { -1 } else { 1 };
        }
    } else if (*b1).infinite {
        return if (*b1).lower { -1 } else { 1 };
    } else if (*b2).infinite {
        return if (*b2).lower { 1 } else { -1 };
    }

    /*
     * Both boundaries are finite, so compare the held values.
     */
    DatumGetInt32(FunctionCall2Coll(
        &raw mut (*typcache).rng_cmp_proc_finfo,
        (*typcache).rng_collation,
        (*b1).val,
        (*b2).val,
    ))
}

/*
 * qsort callback for sorting ranges.
 *
 * Two empty ranges compare equal; an empty range sorts to the left of any
 * non-empty range.  Two non-empty ranges are sorted by lower bound first
 * and by upper bound next.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_compare(
    key1: *const c_void,
    key2: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let r1: *mut RangeType = *(key1 as *const *mut RangeType);
    let r2: *mut RangeType = *(key2 as *const *mut RangeType);
    let typcache: *mut TypeCacheEntry = arg as *mut TypeCacheEntry;
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty1: bool = false;
    let mut empty2: bool = false;
    let mut cmp: c_int;

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    if empty1 && empty2 {
        cmp = 0;
    } else if empty1 {
        cmp = -1;
    } else if empty2 {
        cmp = 1;
    } else {
        cmp = range_cmp_bounds(typcache, lower1, lower2);
        if cmp == 0 {
            cmp = range_cmp_bounds(typcache, upper1, upper2);
        }
    }

    cmp
}

/*
 * Build an empty range value of the type indicated by the typcache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_empty_range(typcache: *mut TypeCacheEntry) -> *mut RangeType {
    /* the fields are assigned one by one below */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    (*lower).val = 0 as Datum;
    (*lower).infinite = false;
    (*lower).inclusive = false;
    (*lower).lower = true;

    (*upper).val = 0 as Datum;
    (*upper).infinite = false;
    (*upper).inclusive = false;
    (*upper).lower = false;

    make_range(typcache, lower, upper, true, null_mut())
}

/*
 * Planner support function for elem_contained_by_range (<@ operator).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn elem_contained_by_range_support(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(elem_contained_by_range_support);
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSimplify) {
        let req: *mut SupportRequestSimplify = rawreq as *mut SupportRequestSimplify;
        let fexpr: *mut FuncExpr = (*req).fcall;
        let leftop: *mut Expr;
        let rightop: *mut Expr;

        Assert!(list_length((*fexpr).args) == 2);
        leftop = *linitial((*fexpr).args) as *mut Expr;
        rightop = *lsecond((*fexpr).args) as *mut Expr;

        ret = find_simplified_clause((*req).root, rightop, leftop);
    }

    PointerGetDatum(ret)
}

/*
 * Planner support function for range_contains_elem (@> operator).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contains_elem_support(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_contains_elem_support);
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSimplify) {
        let req: *mut SupportRequestSimplify = rawreq as *mut SupportRequestSimplify;
        let fexpr: *mut FuncExpr = (*req).fcall;
        let leftop: *mut Expr;
        let rightop: *mut Expr;

        Assert!(list_length((*fexpr).args) == 2);
        leftop = *linitial((*fexpr).args) as *mut Expr;
        rightop = *lsecond((*fexpr).args) as *mut Expr;

        ret = find_simplified_clause((*req).root, leftop, rightop);
    }

    PointerGetDatum(ret)
}

/*
 *----------------------------------------------------------
 * STATIC FUNCTIONS
 *----------------------------------------------------------
 */

/*
 * Given a string representing the flags for the range type, return the flags
 * represented as a char.
 */
unsafe fn range_parse_flags(flags_str: *const c_char) -> c_char {
    pg_func!(range_parse_flags);
    let mut flags: c_char = 0;

    if *flags_str.add(0) == b'\0' as c_char
        || *flags_str.add(1) == b'\0' as c_char
        || *flags_str.add(2) != b'\0' as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("invalid range bound flags"),
            errhint!("Valid values are \"[]\", \"[)\", \"(]\", and \"()\".")
        );
    }

    /*
     * The switches compare the promoted char with ASCII character constants,
     * so matching on the byte gives the same answer for either signedness of
     * char.  The char flags are promoted to int for each |=.
     */
    match *flags_str.add(0) as u8 {
        b'[' => {
            flags = (flags as c_int | RANGE_LB_INC) as c_char;
        }
        b'(' => {}
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("invalid range bound flags"),
                errhint!("Valid values are \"[]\", \"[)\", \"(]\", and \"()\".")
            );
        }
    }

    match *flags_str.add(1) as u8 {
        b']' => {
            flags = (flags as c_int | RANGE_UB_INC) as c_char;
        }
        b')' => {}
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("invalid range bound flags"),
                errhint!("Valid values are \"[]\", \"[)\", \"(]\", and \"()\".")
            );
        }
    }

    flags
}

/*
 * Parse range input.
 *
 * Input parameters:
 *	string: input string to be parsed
 * Output parameters:
 *	*flags: receives flags bitmask
 *	*lbound_str: receives palloc'd lower bound string, or NULL if none
 *	*ubound_str: receives palloc'd upper bound string, or NULL if none
 *
 * This is modeled somewhat after record_in in rowtypes.c.
 * The input syntax is:
 *	<range>   := EMPTY
 *			   | <lb-inc> <string>, <string> <ub-inc>
 *	<lb-inc>  := '[' | '('
 *	<ub-inc>  := ']' | ')'
 *
 * Whitespace before or after <range> is ignored.  Whitespace within a <string>
 * is taken literally and becomes part of the input string for that bound.
 *
 * A <string> of length zero is taken as "infinite" (i.e. no bound), unless it
 * is surrounded by double-quotes, in which case it is the literal empty
 * string.
 *
 * Within a <string>, special characters (such as comma, parenthesis, or
 * brackets) can be enclosed in double-quotes or escaped with backslash. Within
 * double-quotes, a double-quote can be escaped with double-quote or backslash.
 *
 * Returns true on success, false on failure (but failures will return only if
 * escontext is an ErrorSaveContext).
 */
unsafe fn range_parse(
    string: *const c_char,
    flags: *mut c_char,
    lbound_str: *mut *mut c_char,
    ubound_str: *mut *mut c_char,
    escontext: *mut Node,
) -> bool {
    pg_func!(range_parse);
    let mut ptr: *const c_char = string;
    /* filled in by range_parse_bound */
    let mut infinite: bool = false;

    *flags = 0;

    /* consume whitespace */
    while *ptr != b'\0' as c_char && isspace(*ptr as c_uchar as c_int) != 0 {
        ptr = ptr.add(1);
    }

    /* check for empty range */
    if pg_strncasecmp(
        ptr,
        RANGE_EMPTY_LITERAL.as_ptr(),
        strlen(RANGE_EMPTY_LITERAL.as_ptr()),
    ) == 0
    {
        *flags = RANGE_EMPTY as c_char;
        *lbound_str = null_mut();
        *ubound_str = null_mut();

        ptr = ptr.add(strlen(RANGE_EMPTY_LITERAL.as_ptr()));

        /* the rest should be whitespace */
        while *ptr != b'\0' as c_char && isspace(*ptr as c_uchar as c_int) != 0 {
            ptr = ptr.add(1);
        }

        /* should have consumed everything */
        if *ptr != b'\0' as c_char {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed range literal: \"%s\"", string),
                errdetail!("Junk after \"empty\" key word.")
            );
        }

        return true;
    }

    /* the char *flags is promoted to int for each |=, and the result stored back */
    if *ptr == b'[' as c_char {
        *flags = (*flags as c_int | RANGE_LB_INC) as c_char;
        ptr = ptr.add(1);
    } else if *ptr == b'(' as c_char {
        ptr = ptr.add(1);
    } else {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed range literal: \"%s\"", string),
            errdetail!("Missing left parenthesis or bracket.")
        );
    }

    ptr = range_parse_bound(string, ptr, lbound_str, &raw mut infinite, escontext);
    if ptr.is_null() {
        return false;
    }
    if infinite {
        *flags = (*flags as c_int | RANGE_LB_INF) as c_char;
    }

    if *ptr == b',' as c_char {
        ptr = ptr.add(1);
    } else {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed range literal: \"%s\"", string),
            errdetail!("Missing comma after lower bound.")
        );
    }

    ptr = range_parse_bound(string, ptr, ubound_str, &raw mut infinite, escontext);
    if ptr.is_null() {
        return false;
    }
    if infinite {
        *flags = (*flags as c_int | RANGE_UB_INF) as c_char;
    }

    if *ptr == b']' as c_char {
        *flags = (*flags as c_int | RANGE_UB_INC) as c_char;
        ptr = ptr.add(1);
    } else if *ptr == b')' as c_char {
        ptr = ptr.add(1);
    } else {
        /* must be a comma */
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed range literal: \"%s\"", string),
            errdetail!("Too many commas.")
        );
    }

    /* consume whitespace */
    while *ptr != b'\0' as c_char && isspace(*ptr as c_uchar as c_int) != 0 {
        ptr = ptr.add(1);
    }

    if *ptr != b'\0' as c_char {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed range literal: \"%s\"", string),
            errdetail!("Junk after right parenthesis or bracket.")
        );
    }

    true
}

/*
 * Helper for range_parse: parse and de-quote one bound string.
 *
 * We scan until finding comma, right parenthesis, or right bracket.
 *
 * Input parameters:
 *	string: entire input string (used only for error reports)
 *	ptr: where to start parsing bound
 * Output parameters:
 *	*bound_str: receives palloc'd bound string, or NULL if none
 *	*infinite: set true if no bound, else false
 *
 * The return value is the scan ptr, advanced past the bound string.
 * However, if escontext is an ErrorSaveContext, we return NULL on failure.
 */
unsafe fn range_parse_bound(
    string: *const c_char,
    mut ptr: *const c_char,
    bound_str: *mut *mut c_char,
    infinite: *mut bool,
    escontext: *mut Node,
) -> *const c_char {
    pg_func!(range_parse_bound);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();

    /* Check for null: completely empty input means null */
    if *ptr == b',' as c_char || *ptr == b')' as c_char || *ptr == b']' as c_char {
        *bound_str = null_mut();
        *infinite = true;
    } else {
        /* Extract string for this bound */
        let mut inquote: bool = false;

        initStringInfo(buf);
        while inquote
            || !(*ptr == b',' as c_char || *ptr == b')' as c_char || *ptr == b']' as c_char)
        {
            let ch: c_char = *ptr;
            ptr = ptr.add(1);

            if ch == b'\0' as c_char {
                ereturn!(
                    escontext,
                    null(),
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed range literal: \"%s\"", string),
                    errdetail!("Unexpected end of input.")
                );
            }
            if ch == b'\\' as c_char {
                if *ptr == b'\0' as c_char {
                    ereturn!(
                        escontext,
                        null(),
                        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                        errmsg!("malformed range literal: \"%s\"", string),
                        errdetail!("Unexpected end of input.")
                    );
                }
                appendStringInfoChar(buf, *ptr);
                ptr = ptr.add(1);
            } else if ch == b'"' as c_char {
                if !inquote {
                    inquote = true;
                } else if *ptr == b'"' as c_char {
                    /* doubled quote within quote sequence */
                    appendStringInfoChar(buf, *ptr);
                    ptr = ptr.add(1);
                } else {
                    inquote = false;
                }
            } else {
                appendStringInfoChar(buf, ch);
            }
        }

        *bound_str = (*buf).data;
        *infinite = false;
    }

    ptr
}

/*
 * Convert a deserialized range value to text form
 *
 * Inputs are the flags byte, and the two bound values already converted to
 * text (but not yet quoted).  If no bound value, pass NULL.
 *
 * Result is a palloc'd string
 */
unsafe fn range_deparse(
    flags: c_char,
    lbound_str: *const c_char,
    ubound_str: *const c_char,
) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();

    /* the char flags are promoted to int for each & */
    if (flags as c_int & RANGE_EMPTY) != 0 {
        return pstrdup(RANGE_EMPTY_LITERAL.as_ptr());
    }

    initStringInfo(buf);

    /* the conditional has type int, converted to char for the call */
    appendStringInfoChar(
        buf,
        (if (flags as c_int & RANGE_LB_INC) != 0 {
            b'[' as c_int
        } else {
            b'(' as c_int
        }) as c_char,
    );

    if RANGE_HAS_LBOUND(flags as c_int) {
        appendStringInfoString(buf, range_bound_escape(lbound_str));
    }

    appendStringInfoChar(buf, b',' as c_char);

    if RANGE_HAS_UBOUND(flags as c_int) {
        appendStringInfoString(buf, range_bound_escape(ubound_str));
    }

    appendStringInfoChar(
        buf,
        (if (flags as c_int & RANGE_UB_INC) != 0 {
            b']' as c_int
        } else {
            b')' as c_int
        }) as c_char,
    );

    (*buf).data
}

/*
 * Helper for range_deparse: quote a bound value as needed
 *
 * Result is a palloc'd string
 */
unsafe fn range_bound_escape(value: *const c_char) -> *mut c_char {
    let mut nq: bool;
    let mut ptr: *const c_char;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();

    initStringInfo(buf);

    /* Detect whether we need double quotes for this value */
    nq = *value.add(0) == b'\0' as c_char; /* force quotes for empty string */
    ptr = value;
    while *ptr != 0 {
        let ch: c_char = *ptr;

        if ch == b'"' as c_char
            || ch == b'\\' as c_char
            || ch == b'(' as c_char
            || ch == b')' as c_char
            || ch == b'[' as c_char
            || ch == b']' as c_char
            || ch == b',' as c_char
            || isspace(ch as c_uchar as c_int) != 0
        {
            nq = true;
            break;
        }
        ptr = ptr.add(1);
    }

    /* And emit the string */
    if nq {
        appendStringInfoChar(buf, b'"' as c_char);
    }
    ptr = value;
    while *ptr != 0 {
        let ch: c_char = *ptr;

        if ch == b'"' as c_char || ch == b'\\' as c_char {
            appendStringInfoChar(buf, ch);
        }
        appendStringInfoChar(buf, ch);
        ptr = ptr.add(1);
    }
    if nq {
        appendStringInfoChar(buf, b'"' as c_char);
    }

    (*buf).data
}

/*
 * Test whether range r1 contains range r2.
 *
 * Caller has already checked that they are the same range type, and looked up
 * the necessary typcache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contains_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    pg_func!(range_contains_internal);
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let mut empty1: bool = false;
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty2: bool = false;

    /* Different types should be prevented by ANYRANGE matching rules */
    if RangeTypeGetOid(r1) != RangeTypeGetOid(r2) {
        elog!(ERROR, "range types do not match");
    }

    range_deserialize(typcache, r1, lower1, upper1, &raw mut empty1);
    range_deserialize(typcache, r2, lower2, upper2, &raw mut empty2);

    /* If either range is empty, the answer is easy */
    if empty2 {
        return true;
    } else if empty1 {
        return false;
    }

    /* Else we must have lower1 <= lower2 and upper1 >= upper2 */
    if range_cmp_bounds(typcache, lower1, lower2) > 0 {
        return false;
    }
    if range_cmp_bounds(typcache, upper1, upper2) < 0 {
        return false;
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contained_by_internal(
    typcache: *mut TypeCacheEntry,
    r1: *const RangeType,
    r2: *const RangeType,
) -> bool {
    range_contains_internal(typcache, r2, r1)
}

/*
 * Test whether range r contains a specific element value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contains_elem_internal(
    typcache: *mut TypeCacheEntry,
    r: *const RangeType,
    val: Datum,
) -> bool {
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;
    let mut cmp: int32;

    range_deserialize(typcache, r, lower, upper, &raw mut empty);

    if empty {
        return false;
    }

    if !(*lower).infinite {
        cmp = DatumGetInt32(FunctionCall2Coll(
            &raw mut (*typcache).rng_cmp_proc_finfo,
            (*typcache).rng_collation,
            (*lower).val,
            val,
        ));
        if cmp > 0 {
            return false;
        }
        if cmp == 0 && !(*lower).inclusive {
            return false;
        }
    }

    if !(*upper).infinite {
        cmp = DatumGetInt32(FunctionCall2Coll(
            &raw mut (*typcache).rng_cmp_proc_finfo,
            (*typcache).rng_collation,
            (*upper).val,
            val,
        ));
        if cmp < 0 {
            return false;
        }
        if cmp == 0 && !(*upper).inclusive {
            return false;
        }
    }

    true
}

/*
 * datum_compute_size() and datum_write() are used to insert the bound
 * values into a range object.  They are modeled after heaptuple.c's
 * heap_compute_data_size() and heap_fill_tuple(), but we need not handle
 * null values here.  TYPE_IS_PACKABLE must test the same conditions as
 * heaptuple.c's ATT_IS_PACKABLE macro.  See the comments there for more
 * details.
 */

/* Does datatype allow packing into the 1-byte-header varlena format? */
/*
 * #define TYPE_IS_PACKABLE(typlen, typstorage) \
 *	((typlen) == -1 && (typstorage) != TYPSTORAGE_PLAIN)
 *
 * Both uses pass an int16 typlen and a char typstorage; each is promoted to
 * int for its comparison.
 */
#[allow(non_snake_case)]
fn TYPE_IS_PACKABLE(typlen: int16, typstorage: c_char) -> bool {
    typlen as c_int == -1 && typstorage as c_int != TYPSTORAGE_PLAIN as c_int
}

/*
 * Increment data_length by the space needed by the datum, including any
 * preceding alignment padding.
 */
unsafe fn datum_compute_size(
    mut data_length: Size,
    val: Datum,
    #[allow(unused_variables)] typbyval: bool,
    typalign: c_char,
    typlen: int16,
    typstorage: c_char,
) -> Size {
    if TYPE_IS_PACKABLE(typlen, typstorage) && VARATT_CAN_MAKE_SHORT(DatumGetPointer(val)) {
        /*
         * we're anticipating converting to a short varlena header, so adjust
         * length and don't count any alignment
         */
        data_length = data_length.wrapping_add(VARATT_CONVERTED_SHORT_SIZE(DatumGetPointer(val)));
    } else {
        data_length = att_align_datum(data_length, typalign, typlen as c_int, val);
        data_length = att_addlength_datum(data_length, typlen as c_int, val);
    }

    data_length
}

/*
 * Write the given datum beginning at ptr (after advancing to correct
 * alignment, if needed).  Return the pointer incremented by space used.
 */
unsafe fn datum_write(
    mut ptr: *mut c_char,
    datum: Datum,
    typbyval: bool,
    typalign: c_char,
    typlen: int16,
    typstorage: c_char,
) -> *mut c_char {
    pg_func!(datum_write);
    let data_length: Size;

    /* att_align_nominal takes the char * as a uintptr_t, converted back */
    if typbyval {
        /* pass-by-value */
        ptr = ptr.with_addr(att_align_nominal(ptr.addr(), typalign));
        store_att_byval(ptr, datum, typlen as c_int);
        /* the int16 is converted to Size */
        data_length = typlen as Size;
    } else if typlen == -1 {
        /* varlena */
        let val: Pointer = DatumGetPointer(datum);

        if VARATT_IS_EXTERNAL(val) {
            /*
             * Throw error, because we must never put a toast pointer inside a
             * range object.  Caller should have detoasted it.
             */
            elog!(ERROR, "cannot store a toast pointer inside a range");
            /* the C's "data_length = 0; keep compiler quiet" is unreachable */
        } else if VARATT_IS_SHORT(val) {
            /* no alignment for short varlenas */
            data_length = VARSIZE_SHORT(val);
            memcpy(ptr as *mut c_void, val as *const c_void, data_length);
        } else if TYPE_IS_PACKABLE(typlen, typstorage) && VARATT_CAN_MAKE_SHORT(val) {
            /* convert to short varlena -- no alignment */
            data_length = VARATT_CONVERTED_SHORT_SIZE(val);
            SET_VARSIZE_SHORT(ptr, data_length);
            memcpy(
                ptr.add(1) as *mut c_void,
                VARDATA(val) as *const c_void,
                data_length.wrapping_sub(1),
            );
        } else {
            /* full 4-byte header varlena */
            ptr = ptr.with_addr(att_align_nominal(ptr.addr(), typalign));
            data_length = VARSIZE(val);
            memcpy(ptr as *mut c_void, val as *const c_void, data_length);
        }
    } else if typlen == -2 {
        /* cstring ... never needs alignment */
        Assert!(typalign == TYPALIGN_CHAR as c_char);
        data_length = strlen(DatumGetCString(datum)).wrapping_add(1);
        memcpy(
            ptr as *mut c_void,
            DatumGetPointer(datum) as *const c_void,
            data_length,
        );
    } else {
        /* fixed-length pass-by-reference */
        ptr = ptr.with_addr(att_align_nominal(ptr.addr(), typalign));
        Assert!(typlen > 0);
        /* the int16 is converted to Size */
        data_length = typlen as Size;
        memcpy(
            ptr as *mut c_void,
            DatumGetPointer(datum) as *const c_void,
            data_length,
        );
    }

    ptr = ptr.add(data_length);

    ptr
}

/*
 * Common code for the elem_contained_by_range and range_contains_elem
 * support functions.  The caller has extracted the function argument
 * expressions, and swapped them if necessary to pass the range first.
 *
 * Returns a simplified replacement expression, or NULL if we can't simplify.
 */
unsafe fn find_simplified_clause(
    root: *mut PlannerInfo,
    rangeExpr: *mut Expr,
    mut elemExpr: *mut Expr,
) -> *mut Node {
    pg_func!(find_simplified_clause);
    let range: *mut RangeType;
    let rangetypcache: *mut TypeCacheEntry;
    /* the bounds and flag are filled in by range_deserialize */
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let upper: *mut RangeBound = upper.as_mut_ptr();
    let mut empty: bool = false;

    /* can't do anything unless the range is a non-null constant */
    if !IsA(rangeExpr, T_Const) || (*(rangeExpr as *mut Const)).constisnull {
        return null_mut();
    }
    range = DatumGetRangeTypeP((*(rangeExpr as *mut Const)).constvalue);

    rangetypcache = lookup_type_cache(RangeTypeGetOid(range), TYPECACHE_RANGE_INFO);
    if (*rangetypcache).rngelemtype.is_null() {
        elog!(ERROR, "type %u is not a range type", RangeTypeGetOid(range));
    }

    range_deserialize(rangetypcache, range, lower, upper, &raw mut empty);

    if empty {
        /* if the range is empty, then there can be no matches */
        makeBoolConst(false, false)
    } else if (*lower).infinite && (*upper).infinite {
        /* the range has infinite bounds, so it matches everything */
        makeBoolConst(true, false)
    } else {
        /* at least one bound is available, we have something to work with */
        let elemTypcache: *mut TypeCacheEntry = (*rangetypcache).rngelemtype;
        let opfamily: Oid = (*rangetypcache).rng_opfamily;
        let rng_collation: Oid = (*rangetypcache).rng_collation;
        let mut lowerExpr: *mut Expr = null_mut();
        let mut upperExpr: *mut Expr = null_mut();

        if !(*lower).infinite && !(*upper).infinite {
            /*
             * When both bounds are present, we have a problem: the
             * "simplified" clause would need to evaluate the elemExpr twice.
             * That's definitely not okay if the elemExpr is volatile, and
             * it's also unattractive if the elemExpr is expensive.
             */
            /* filled in by cost_qual_eval_node */
            let mut eval_cost = MaybeUninit::<QualCost>::uninit();
            let eval_cost: *mut QualCost = eval_cost.as_mut_ptr();

            if contain_volatile_functions(elemExpr as *mut Node) {
                return null_mut();
            }

            /*
             * We define "expensive" as "contains any subplan or more than 10
             * operators".  Note that the subplan search has to be done
             * explicitly, since cost_qual_eval() will barf on unplanned
             * subselects.
             */
            if contain_subplans(elemExpr as *mut Node) {
                return null_mut();
            }
            cost_qual_eval_node(eval_cost, elemExpr as *mut Node, root);
            /* the int 10 is converted to double for the multiplication */
            if (*eval_cost).startup + (*eval_cost).per_tuple > 10 as c_double * cpu_operator_cost {
                return null_mut();
            }
        }

        /* Okay, try to build boundary comparison expressions */
        if !(*lower).infinite {
            lowerExpr = build_bound_expr(
                elemExpr,
                (*lower).val,
                true,
                (*lower).inclusive,
                elemTypcache,
                opfamily,
                rng_collation,
            );
            if lowerExpr.is_null() {
                return null_mut();
            }
        }

        if !(*upper).infinite {
            /* Copy the elemExpr if we need two copies */
            if !(*lower).infinite {
                elemExpr = copyObject(elemExpr);
            }
            upperExpr = build_bound_expr(
                elemExpr,
                (*upper).val,
                false,
                (*upper).inclusive,
                elemTypcache,
                opfamily,
                rng_collation,
            );
            if upperExpr.is_null() {
                return null_mut();
            }
        }

        if !lowerExpr.is_null() && !upperExpr.is_null() {
            make_andclause(list_make2(lowerExpr, upperExpr)) as *mut Node
        } else if !lowerExpr.is_null() {
            lowerExpr as *mut Node
        } else if !upperExpr.is_null() {
            upperExpr as *mut Node
        } else {
            Assert!(false);
            null_mut()
        }
    }
}

/*
 * Helper function for find_simplified_clause().
 *
 * Build the expression (elemExpr Operator val), where the operator is
 * the appropriate member of the given opfamily depending on
 * isLowerBound and isInclusive.  typeCache is the typcache entry for
 * the "val" value (presently, this will be the same type as elemExpr).
 * rng_collation is the collation to use in the comparison.
 *
 * Return NULL on failure (if, for some reason, we can't find the operator).
 */
unsafe fn build_bound_expr(
    elemExpr: *mut Expr,
    val: Datum,
    isLowerBound: bool,
    isInclusive: bool,
    typeCache: *mut TypeCacheEntry,
    opfamily: Oid,
    rng_collation: Oid,
) -> *mut Expr {
    let elemType: Oid = (*typeCache).type_id;
    let elemTypeLen: int16 = (*typeCache).typlen;
    let elemByValue: bool = (*typeCache).typbyval;
    let elemCollation: Oid = (*typeCache).typcollation;
    let strategy: int16;
    let oproid: Oid;
    let constExpr: *mut Expr;

    /* Identify the comparison operator to use */
    /* each conditional has type int, converted to int16 */
    if isLowerBound {
        strategy = (if isInclusive {
            BTGreaterEqualStrategyNumber
        } else {
            BTGreaterStrategyNumber
        }) as int16;
    } else {
        strategy = (if isInclusive {
            BTLessEqualStrategyNumber
        } else {
            BTLessStrategyNumber
        }) as int16;
    }

    /*
     * We could use exprType(elemExpr) here, if it ever becomes possible that
     * elemExpr is not the exact same type as the range elements.
     */
    oproid = get_opfamily_member(opfamily, elemType, elemType, strategy);

    /* We don't really expect failure here, but just in case ... */
    if !OidIsValid(oproid) {
        return null_mut();
    }

    /* OK, convert "val" to a full-fledged Const node, and make the OpExpr */
    /* the int16 length is promoted to the int parameter */
    constExpr = makeConst(
        elemType,
        -1,
        elemCollation,
        elemTypeLen as c_int,
        val,
        false,
        elemByValue,
    ) as *mut Expr;

    /* BOOLOID is a plain int constant, converted to the Oid parameter */
    make_opclause(
        oproid,
        BOOLOID as Oid,
        false,
        elemExpr,
        constExpr,
        InvalidOid,
        rng_collation,
    )
}
