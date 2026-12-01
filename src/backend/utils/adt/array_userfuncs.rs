/*-------------------------------------------------------------------------
 *
 * array_userfuncs.rs
 *	  Misc user-visible array support functions
 *
 * Copyright (c) 2003-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/array_userfuncs.rs
 *
 * Ported from array_userfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(array_append(_));
pg_check_decl!(array_append_support(_));
pg_check_decl!(array_prepend(_));
pg_check_decl!(array_prepend_support(_));
pg_check_decl!(array_cat(_));
pg_check_decl!(array_agg_transfn(_));
pg_check_decl!(array_agg_combine(_));
pg_check_decl!(array_agg_serialize(_));
pg_check_decl!(array_agg_deserialize(_));
pg_check_decl!(array_agg_finalfn(_));
pg_check_decl!(array_agg_array_transfn(_));
pg_check_decl!(array_agg_array_combine(_));
pg_check_decl!(array_agg_array_serialize(_));
pg_check_decl!(array_agg_array_deserialize(_));
pg_check_decl!(array_agg_array_finalfn(_));
pg_check_decl!(array_position(_));
pg_check_decl!(array_position_start(_));
pg_check_decl!(array_positions(_));
pg_check_decl!(array_shuffle(_));
pg_check_decl!(array_sample(_));
pg_check_decl!(array_reverse(_));
pg_check_decl!(array_sort(_));
pg_check_decl!(array_sort_order(_));
pg_check_decl!(array_sort_order_nulls_first(_));

/*
 * SerialIOData
 *		Used for caching element-type data in array_agg_serialize
 */
#[repr(C)]
struct SerialIOData {
    typsend: FmgrInfo,
}

/*
 * DeserialIOData
 *		Used for caching element-type data in array_agg_deserialize
 */
#[repr(C)]
struct DeserialIOData {
    typreceive: FmgrInfo,
    typioparam: Oid,
}

/*
 * ArraySortCachedInfo
 *		Used for caching catalog data in array_sort
 */
#[repr(C)]
struct ArraySortCachedInfo {
    array_meta: ArrayMetaState, /* metadata for array_create_iterator */
    elem_lt_opr: Oid,           /* "<" operator for element type */
    elem_gt_opr: Oid,           /* ">" operator for element type */
    array_type: Oid,            /* pg_type OID of array type */
}

/*
 * fetch_array_arg_replace_nulls
 *
 * Fetch an array-valued argument in expanded form; if it's null, construct an
 * empty array value of the proper data type.  Also cache basic element type
 * information in fn_extra.
 *
 * Caution: if the input is a read/write pointer, this returns the input
 * argument; so callers must be sure that their changes are "safe", that is
 * they cannot leave the array in a corrupt state.
 *
 * If we're being called as an aggregate function, make sure any newly-made
 * expanded array is allocated in the aggregate state context, so as to save
 * copying operations.
 */
unsafe fn fetch_array_arg_replace_nulls(
    fcinfo: FunctionCallInfo,
    argno: c_int,
) -> *mut ExpandedArrayHeader {
    pg_func!(fetch_array_arg_replace_nulls);
    let eah: *mut ExpandedArrayHeader;
    let element_type: Oid;
    let mut my_extra: *mut ArrayMetaState;
    let mut resultcxt: MemoryContext = null_mut();

    /* If first time through, create datatype cache struct */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        my_extra = MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>())
            as *mut ArrayMetaState;
        (*my_extra).element_type = InvalidOid;
        (*(*fcinfo).flinfo).fn_extra = my_extra as *mut c_void;
    }

    /* Figure out which context we want the result in */
    if AggCheckCallContext(fcinfo, &raw mut resultcxt) == 0 {
        resultcxt = CurrentMemoryContext;
    }

    /* Now collect the array value */
    if !PG_ARGISNULL(fcinfo, argno as usize) {
        let oldcxt: MemoryContext = MemoryContextSwitchTo(resultcxt);

        eah = PG_GETARG_EXPANDED_ARRAYX(fcinfo, argno as usize, my_extra);
        MemoryContextSwitchTo(oldcxt);
    } else {
        /* We have to look up the array type and element type */
        let arr_typeid: Oid = get_fn_expr_argtype((*fcinfo).flinfo, argno);

        if !OidIsValid(arr_typeid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not determine input data type")
            );
        }
        element_type = get_element_type(arr_typeid);
        if !OidIsValid(element_type) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("input data type is not an array")
            );
        }

        eah = construct_empty_expanded_array(element_type, resultcxt, my_extra);
    }

    eah
}

/*-----------------------------------------------------------------------------
 * array_append :
 *		push an element onto the end of a one-dimensional array
 *----------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_append(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_append);
    let eah: *mut ExpandedArrayHeader;
    let newelem: Datum;
    let isNull: bool;
    let result: Datum;
    let dimv: *mut c_int;
    let lb: *mut c_int;
    let mut indx: c_int = 0;
    let my_extra: *mut ArrayMetaState;

    eah = fetch_array_arg_replace_nulls(fcinfo, 0);
    isNull = PG_ARGISNULL(fcinfo, 1);
    if isNull {
        newelem = 0 as Datum;
    } else {
        newelem = PG_GETARG_DATUM(fcinfo, 1);
    }

    if (*eah).ndims == 1 {
        /* append newelem */
        lb = (*eah).lbound;
        dimv = (*eah).dims;

        /* index of added elem is at lb[0] + (dimv[0] - 1) + 1 */
        if pg_add_s32_overflow(*lb, *dimv, &raw mut indx) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("integer out of range")
            );
        }
    } else if (*eah).ndims == 0 {
        indx = 1;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_EXCEPTION),
            errmsg!("argument must be empty or one-dimensional array")
        );
    }

    /* Perform element insertion */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;

    result = array_set_element(
        EOHPGetRWDatum(&raw const (*eah).hdr),
        1,
        &raw mut indx,
        newelem,
        isNull,
        -1,
        (*my_extra).typlen as c_int,
        (*my_extra).typbyval,
        (*my_extra).typalign,
    );

    result
}

/*
 * array_append_support()
 *
 * Planner support function for array_append()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_append_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestModifyInPlace) {
        /*
         * We can optimize in-place appends if the function's array argument
         * is the array being assigned to.  We don't need to worry about array
         * references within the other argument.
         */
        let req: *mut SupportRequestModifyInPlace = rawreq as *mut SupportRequestModifyInPlace;
        let arg: *mut Param = *linitial((*req).args) as *mut Param;

        if !arg.is_null()
            && IsA(arg, T_Param)
            && (*arg).paramkind == PARAM_EXTERN
            && (*arg).paramid == (*req).paramid
        {
            ret = arg as *mut Node;
        }
    }

    PointerGetDatum(ret)
}

/*-----------------------------------------------------------------------------
 * array_prepend :
 *		push an element onto the front of a one-dimensional array
 *----------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_prepend(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_prepend);
    let eah: *mut ExpandedArrayHeader;
    let newelem: Datum;
    let isNull: bool;
    let result: Datum;
    let lb: *mut c_int;
    let mut indx: c_int = 0;
    let lb0: c_int;
    let my_extra: *mut ArrayMetaState;

    isNull = PG_ARGISNULL(fcinfo, 0);
    if isNull {
        newelem = 0 as Datum;
    } else {
        newelem = PG_GETARG_DATUM(fcinfo, 0);
    }
    eah = fetch_array_arg_replace_nulls(fcinfo, 1);

    if (*eah).ndims == 1 {
        /* prepend newelem */
        lb = (*eah).lbound;
        lb0 = *lb;

        if pg_sub_s32_overflow(lb0, 1, &raw mut indx) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
                errmsg!("integer out of range")
            );
        }
    } else if (*eah).ndims == 0 {
        indx = 1;
        lb0 = 1;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATA_EXCEPTION),
            errmsg!("argument must be empty or one-dimensional array")
        );
    }

    /* Perform element insertion */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;

    result = array_set_element(
        EOHPGetRWDatum(&raw const (*eah).hdr),
        1,
        &raw mut indx,
        newelem,
        isNull,
        -1,
        (*my_extra).typlen as c_int,
        (*my_extra).typbyval,
        (*my_extra).typalign,
    );

    /* Readjust result's LB to match the input's, as expected for prepend */
    Assert!(result == EOHPGetRWDatum(&raw const (*eah).hdr));
    if (*eah).ndims == 1 {
        /* This is ok whether we've deconstructed or not */
        *(*eah).lbound = lb0;
    }

    result
}

/*
 * array_prepend_support()
 *
 * Planner support function for array_prepend()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_prepend_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestModifyInPlace) {
        /*
         * We can optimize in-place prepends if the function's array argument
         * is the array being assigned to.  We don't need to worry about array
         * references within the other argument.
         */
        let req: *mut SupportRequestModifyInPlace = rawreq as *mut SupportRequestModifyInPlace;
        let arg: *mut Param = *lsecond((*req).args) as *mut Param;

        if !arg.is_null()
            && IsA(arg, T_Param)
            && (*arg).paramkind == PARAM_EXTERN
            && (*arg).paramid == (*req).paramid
        {
            ret = arg as *mut Node;
        }
    }

    PointerGetDatum(ret)
}

/*-----------------------------------------------------------------------------
 * array_cat :
 *		concatenate two nD arrays to form an nD array, or
 *		push an (n-1)D array onto the end of an nD array
 *----------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_cat(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_cat);
    let v1: *mut ArrayType;
    let v2: *mut ArrayType;
    let result: *mut ArrayType;
    let dims: *mut c_int;
    let lbs: *mut c_int;
    let ndims: c_int;
    let nitems: c_int;
    let mut ndatabytes: c_int = 0;
    let nbytes: c_int;
    let dims1: *mut c_int;
    let lbs1: *mut c_int;
    let ndims1: c_int;
    let nitems1: c_int;
    let ndatabytes1: c_int;
    let dims2: *mut c_int;
    let lbs2: *mut c_int;
    let ndims2: c_int;
    let nitems2: c_int;
    let ndatabytes2: c_int;
    let ovfl: bool;
    let mut i: c_int;
    let dat1: *mut c_char;
    let dat2: *mut c_char;
    let bitmap1: *mut uint8;
    let bitmap2: *mut uint8;
    let element_type: Oid;
    let element_type1: Oid;
    let element_type2: Oid;
    let dataoffset: int32;

    /* Concatenating a null array is a no-op, just return the other input */
    if PG_ARGISNULL(fcinfo, 0) {
        if PG_ARGISNULL(fcinfo, 1) {
            PG_RETURN_NULL!(fcinfo);
        }
        result = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
        return PointerGetDatum(result);
    }
    if PG_ARGISNULL(fcinfo, 1) {
        result = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
        return PointerGetDatum(result);
    }

    v1 = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    v2 = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);

    element_type1 = ARR_ELEMTYPE(v1);
    element_type2 = ARR_ELEMTYPE(v2);

    /* Check we have matching element types */
    if element_type1 != element_type2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("cannot concatenate incompatible arrays"),
            errdetail!(
                "Arrays with element types %s and %s are not compatible for concatenation.",
                format_type_be(element_type1),
                format_type_be(element_type2)
            )
        );
    }

    /* OK, use it */
    element_type = element_type1;

    /*----------
     * We must have one of the following combinations of inputs:
     * 1) one empty array, and one non-empty array
     * 2) both arrays empty
     * 3) two arrays with ndims1 == ndims2
     * 4) ndims1 == ndims2 - 1
     * 5) ndims1 == ndims2 + 1
     *----------
     */
    ndims1 = ARR_NDIM(v1);
    ndims2 = ARR_NDIM(v2);

    /*
     * short circuit - if one input array is empty, and the other is not, we
     * return the non-empty one as the result
     *
     * if both are empty, return the first one
     */
    if ndims1 == 0 && ndims2 > 0 {
        return PointerGetDatum(v2);
    }

    if ndims2 == 0 {
        return PointerGetDatum(v1);
    }

    /* the rest fall under rule 3, 4, or 5 */
    if ndims1 != ndims2 && ndims1 != ndims2.wrapping_sub(1) && ndims1 != ndims2.wrapping_add(1) {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("cannot concatenate incompatible arrays"),
            errdetail!(
                "Arrays of %d and %d dimensions are not compatible for concatenation.",
                ndims1,
                ndims2
            )
        );
    }

    /* get argument array details */
    lbs1 = ARR_LBOUND(v1);
    lbs2 = ARR_LBOUND(v2);
    dims1 = ARR_DIMS(v1);
    dims2 = ARR_DIMS(v2);
    dat1 = ARR_DATA_PTR(v1);
    dat2 = ARR_DATA_PTR(v2);
    bitmap1 = ARR_NULLBITMAP(v1);
    bitmap2 = ARR_NULLBITMAP(v2);
    nitems1 = ArrayGetNItems(ndims1, dims1);
    nitems2 = ArrayGetNItems(ndims2, dims2);
    ndatabytes1 = ARR_SIZE(v1).wrapping_sub(ARR_DATA_OFFSET(v1)) as c_int;
    ndatabytes2 = ARR_SIZE(v2).wrapping_sub(ARR_DATA_OFFSET(v2)) as c_int;

    if ndims1 == ndims2 {
        /*
         * resulting array is made up of the elements (possibly arrays
         * themselves) of the input argument arrays
         */
        ndims = ndims1;
        dims = palloc_array::<c_int>(ndims as Size);
        lbs = palloc_array::<c_int>(ndims as Size);

        *dims = (*dims1).wrapping_add(*dims2);
        *lbs = *lbs1;

        i = 1;
        while i < ndims {
            if *dims1.offset(i as isize) != *dims2.offset(i as isize)
                || *lbs1.offset(i as isize) != *lbs2.offset(i as isize)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("cannot concatenate incompatible arrays"),
                    errdetail!(
                        "Arrays with differing element dimensions are not compatible for concatenation."
                    )
                );
            }

            *dims.offset(i as isize) = *dims1.offset(i as isize);
            *lbs.offset(i as isize) = *lbs1.offset(i as isize);
            i += 1;
        }
    } else if ndims1 == ndims2.wrapping_sub(1) {
        /*
         * resulting array has the second argument as the outer array, with
         * the first argument inserted at the front of the outer dimension
         */
        ndims = ndims2;
        dims = palloc_array::<c_int>(ndims as Size);
        lbs = palloc_array::<c_int>(ndims as Size);
        memcpy(
            dims as *mut c_void,
            dims2 as *const c_void,
            (ndims as usize).wrapping_mul(size_of::<c_int>()),
        );
        memcpy(
            lbs as *mut c_void,
            lbs2 as *const c_void,
            (ndims as usize).wrapping_mul(size_of::<c_int>()),
        );

        /* increment number of elements in outer array */
        *dims = (*dims).wrapping_add(1);

        /* make sure the added element matches our existing elements */
        i = 0;
        while i < ndims1 {
            if *dims1.offset(i as isize) != *dims.offset((i + 1) as isize)
                || *lbs1.offset(i as isize) != *lbs.offset((i + 1) as isize)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("cannot concatenate incompatible arrays"),
                    errdetail!(
                        "Arrays with differing dimensions are not compatible for concatenation."
                    )
                );
            }
            i += 1;
        }
    } else {
        /*
         * (ndims1 == ndims2 + 1)
         *
         * resulting array has the first argument as the outer array, with the
         * second argument appended to the end of the outer dimension
         */
        ndims = ndims1;
        dims = palloc_array::<c_int>(ndims as Size);
        lbs = palloc_array::<c_int>(ndims as Size);
        memcpy(
            dims as *mut c_void,
            dims1 as *const c_void,
            (ndims as usize).wrapping_mul(size_of::<c_int>()),
        );
        memcpy(
            lbs as *mut c_void,
            lbs1 as *const c_void,
            (ndims as usize).wrapping_mul(size_of::<c_int>()),
        );

        /* increment number of elements in outer array */
        *dims = (*dims).wrapping_add(1);

        /* make sure the added element matches our existing elements */
        i = 0;
        while i < ndims2 {
            if *dims2.offset(i as isize) != *dims.offset((i + 1) as isize)
                || *lbs2.offset(i as isize) != *lbs.offset((i + 1) as isize)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("cannot concatenate incompatible arrays"),
                    errdetail!(
                        "Arrays with differing dimensions are not compatible for concatenation."
                    )
                );
            }
            i += 1;
        }
    }

    /* Do this mainly for overflow checking */
    nitems = ArrayGetNItems(ndims, dims);
    ArrayCheckBounds(ndims, dims, lbs);

    /* build the result array */
    ovfl = pg_add_s32_overflow(ndatabytes1, ndatabytes2, &raw mut ndatabytes);
    if ovfl || !AllocSizeIsValid(ndatabytes as Size) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("result array is too big")
        );
    }
    ndatabytes = ndatabytes1.wrapping_add(ndatabytes2);
    if ARR_HASNULL(v1) || ARR_HASNULL(v2) {
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndims, nitems) as int32;
        nbytes = ndatabytes.wrapping_add(dataoffset);
    } else {
        dataoffset = 0; /* marker for no null bitmap */
        nbytes = (ndatabytes as usize).wrapping_add(ARR_OVERHEAD_NONULLS(ndims)) as c_int;
    }
    result = palloc0(nbytes as Size) as *mut ArrayType;
    SET_VARSIZE(result, nbytes as Size);
    (*result).ndim = ndims;
    (*result).dataoffset = dataoffset;
    (*result).elemtype = element_type;
    memcpy(
        ARR_DIMS(result) as *mut c_void,
        dims as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(result) as *mut c_void,
        lbs as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );
    /* data area is arg1 then arg2 */
    memcpy(
        ARR_DATA_PTR(result) as *mut c_void,
        dat1 as *const c_void,
        ndatabytes1 as usize,
    );
    memcpy(
        ARR_DATA_PTR(result).offset(ndatabytes1 as isize) as *mut c_void,
        dat2 as *const c_void,
        ndatabytes2 as usize,
    );
    /* handle the null bitmap if needed */
    if ARR_HASNULL(result) {
        array_bitmap_copy(ARR_NULLBITMAP(result), 0, bitmap1, 0, nitems1);
        array_bitmap_copy(ARR_NULLBITMAP(result), nitems1, bitmap2, 0, nitems2);
    }

    PointerGetDatum(result)
}

/*
 * ARRAY_AGG(anynonarray) aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_agg_transfn);
    let arg1_typeid: Oid = get_fn_expr_argtype((*fcinfo).flinfo, 1);
    let mut aggcontext: MemoryContext = null_mut();
    let mut state: *mut ArrayBuildState;
    let elem: Datum;

    if arg1_typeid == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("could not determine input data type")
        );
    }

    /*
     * Note: we do not need a run-time check about whether arg1_typeid is a
     * valid array element type, because the parser would have verified that
     * while resolving the input/result types of this polymorphic aggregate.
     */

    if AggCheckCallContext(fcinfo, &raw mut aggcontext) == 0 {
        /* cannot be called directly because of internal-type argument */
        elog!(ERROR, "array_agg_transfn called in non-aggregate context");
    }

    if PG_ARGISNULL(fcinfo, 0) {
        state = initArrayResult(arg1_typeid, aggcontext, false);
    } else {
        state = PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildState;
    }

    elem = if PG_ARGISNULL(fcinfo, 1) {
        0 as Datum
    } else {
        PG_GETARG_DATUM(fcinfo, 1)
    };

    state = accumArrayResult(
        state,
        elem,
        PG_ARGISNULL(fcinfo, 1),
        arg1_typeid,
        aggcontext,
    );

    /*
     * The transition type for array_agg() is declared to be "internal", which
     * is a pass-by-value type the same size as a pointer.  So we can safely
     * pass the ArrayBuildState pointer through nodeAgg.c's machinations.
     */
    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_combine(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_agg_combine);
    let mut state1: *mut ArrayBuildState;
    let state2: *mut ArrayBuildState;
    let mut agg_context: MemoryContext = null_mut();
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state1 = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildState
    };
    state2 = if PG_ARGISNULL(fcinfo, 1) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 1) as *mut ArrayBuildState
    };

    if state2.is_null() {
        /*
         * NULL state2 is easy, just return state1, which we know is already
         * in the agg_context
         */
        if state1.is_null() {
            PG_RETURN_NULL!(fcinfo);
        }
        return PointerGetDatum(state1);
    }

    if state1.is_null() {
        /* We must copy state2's data into the agg_context */
        state1 =
            initArrayResultWithSize((*state2).element_type, agg_context, false, (*state2).alen);

        old_context = MemoryContextSwitchTo(agg_context);

        let mut i: c_int = 0;
        while i < (*state2).nelems {
            if !*(*state2).dnulls.offset(i as isize) {
                *(*state1).dvalues.offset(i as isize) = datumCopy(
                    *(*state2).dvalues.offset(i as isize),
                    (*state1).typbyval,
                    (*state1).typlen as c_int,
                );
            } else {
                *(*state1).dvalues.offset(i as isize) = 0 as Datum;
            }
            i += 1;
        }

        MemoryContextSwitchTo(old_context);

        memcpy(
            (*state1).dnulls as *mut c_void,
            (*state2).dnulls as *const c_void,
            size_of::<bool>().wrapping_mul((*state2).nelems as usize),
        );

        (*state1).nelems = (*state2).nelems;

        return PointerGetDatum(state1);
    } else if (*state2).nelems > 0 {
        /* We only need to combine the two states if state2 has any elements */
        let reqsize: c_int = (*state1).nelems.wrapping_add((*state2).nelems);
        let oldContext: MemoryContext = MemoryContextSwitchTo((*state1).mcontext);

        Assert!((*state1).element_type == (*state2).element_type);

        /* Enlarge state1 arrays if needed */
        if (*state1).alen < reqsize {
            /* Use a power of 2 size rather than allocating just reqsize */
            (*state1).alen = pg_nextpower2_32(reqsize as uint32) as c_int;
            (*state1).dvalues = repalloc(
                (*state1).dvalues as *mut c_void,
                ((*state1).alen as usize).wrapping_mul(size_of::<Datum>()),
            ) as *mut Datum;
            (*state1).dnulls = repalloc(
                (*state1).dnulls as *mut c_void,
                ((*state1).alen as usize).wrapping_mul(size_of::<bool>()),
            ) as *mut bool;
        }

        /* Copy in the state2 elements to the end of the state1 arrays */
        let mut i: c_int = 0;
        while i < (*state2).nelems {
            if !*(*state2).dnulls.offset(i as isize) {
                *(*state1)
                    .dvalues
                    .offset(i.wrapping_add((*state1).nelems) as isize) = datumCopy(
                    *(*state2).dvalues.offset(i as isize),
                    (*state1).typbyval,
                    (*state1).typlen as c_int,
                );
            } else {
                *(*state1)
                    .dvalues
                    .offset(i.wrapping_add((*state1).nelems) as isize) = 0 as Datum;
            }
            i += 1;
        }

        memcpy(
            (*state1).dnulls.offset((*state1).nelems as isize) as *mut c_void,
            (*state2).dnulls as *const c_void,
            size_of::<bool>().wrapping_mul((*state2).nelems as usize),
        );

        (*state1).nelems = reqsize;

        MemoryContextSwitchTo(oldContext);
    }

    PointerGetDatum(state1)
}

/*
 * array_agg_serialize
 *		Serialize ArrayBuildState into bytea.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_serialize(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut ArrayBuildState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut bytea;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    state = PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildState;

    pq_begintypsend(buf.as_mut_ptr());

    /*
     * element_type. Putting this first is more convenient in deserialization
     */
    pq_sendint32(buf.as_mut_ptr(), (*state).element_type);

    /*
     * nelems -- send first so we know how large to make the dvalues and
     * dnulls array during deserialization.
     */
    pq_sendint64(buf.as_mut_ptr(), (*state).nelems as uint64);

    /* alen can be decided during deserialization */

    /* typlen */
    pq_sendint16(buf.as_mut_ptr(), (*state).typlen as uint16);

    /* typbyval */
    pq_sendbyte(buf.as_mut_ptr(), (*state).typbyval as uint8);

    /* typalign */
    pq_sendbyte(buf.as_mut_ptr(), (*state).typalign as uint8);

    /* dnulls */
    pq_sendbytes(
        buf.as_mut_ptr(),
        (*state).dnulls as *const c_void,
        size_of::<bool>().wrapping_mul((*state).nelems as usize) as c_int,
    );

    /*
     * dvalues.  By agreement with array_agg_deserialize, when the element
     * type is byval, we just transmit the Datum array as-is, including any
     * null elements.  For by-ref types, we must invoke the element type's
     * send function, and we skip null elements (which is why the nulls flags
     * must be sent first).
     */
    if (*state).typbyval {
        pq_sendbytes(
            buf.as_mut_ptr(),
            (*state).dvalues as *const c_void,
            size_of::<Datum>().wrapping_mul((*state).nelems as usize) as c_int,
        );
    } else {
        let mut iodata: *mut SerialIOData;
        let mut i: c_int;

        /* Avoid repeat catalog lookups for typsend function */
        iodata = (*(*fcinfo).flinfo).fn_extra as *mut SerialIOData;
        if iodata.is_null() {
            let mut typsend: Oid = 0;
            let mut typisvarlena: bool = false;

            iodata = MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<SerialIOData>())
                as *mut SerialIOData;
            getTypeBinaryOutputInfo(
                (*state).element_type,
                &raw mut typsend,
                &raw mut typisvarlena,
            );
            fmgr_info_cxt(
                typsend,
                &raw mut (*iodata).typsend,
                (*(*fcinfo).flinfo).fn_mcxt,
            );
            (*(*fcinfo).flinfo).fn_extra = iodata as *mut c_void;
        }

        i = 0;
        while i < (*state).nelems {
            let outputbytes: *mut bytea;

            if *(*state).dnulls.offset(i as isize) {
                i += 1;
                continue;
            }
            outputbytes = SendFunctionCall(
                &raw mut (*iodata).typsend,
                *(*state).dvalues.offset(i as isize),
            );
            pq_sendint32(
                buf.as_mut_ptr(),
                VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as uint32,
            );
            pq_sendbytes(
                buf.as_mut_ptr(),
                VARDATA(outputbytes) as *const c_void,
                VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as c_int,
            );
            i += 1;
        }
    }

    result = pq_endtypsend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_deserialize(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_agg_deserialize);
    let sstate: *mut bytea;
    let result: *mut ArrayBuildState;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let element_type: Oid;
    let nelems: int64;
    let mut temp: *const c_char;

    if AggCheckCallContext(fcinfo, null_mut()) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    sstate = PG_GETARG_BYTEA_PP(fcinfo, 0);

    /*
     * Initialize a StringInfo so that we can "receive" it using the standard
     * recv-function infrastructure.
     */
    initReadOnlyStringInfo(
        buf.as_mut_ptr(),
        VARDATA_ANY(sstate),
        VARSIZE_ANY_EXHDR(sstate) as c_int,
    );
    let buf: *mut StringInfoData = buf.as_mut_ptr();

    /* element_type */
    element_type = pq_getmsgint(buf, 4) as Oid;

    /* nelems */
    nelems = pq_getmsgint64(buf);

    /* Create output ArrayBuildState with the needed number of elements */
    result = initArrayResultWithSize(element_type, CurrentMemoryContext, false, nelems as c_int);
    (*result).nelems = nelems as c_int;

    /* typlen */
    (*result).typlen = pq_getmsgint(buf, 2) as int16;

    /* typbyval */
    (*result).typbyval = pq_getmsgbyte(buf) != 0;

    /* typalign */
    (*result).typalign = pq_getmsgbyte(buf) as c_char;

    /* dnulls */
    temp = pq_getmsgbytes(
        buf,
        size_of::<bool>().wrapping_mul(nelems as usize) as c_int,
    );
    memcpy(
        (*result).dnulls as *mut c_void,
        temp as *const c_void,
        size_of::<bool>().wrapping_mul(nelems as usize),
    );

    /* dvalues --- see comment in array_agg_serialize */
    if (*result).typbyval {
        temp = pq_getmsgbytes(
            buf,
            size_of::<Datum>().wrapping_mul(nelems as usize) as c_int,
        );
        memcpy(
            (*result).dvalues as *mut c_void,
            temp as *const c_void,
            size_of::<Datum>().wrapping_mul(nelems as usize),
        );
    } else {
        let mut iodata: *mut DeserialIOData;

        /* Avoid repeat catalog lookups for typreceive function */
        iodata = (*(*fcinfo).flinfo).fn_extra as *mut DeserialIOData;
        if iodata.is_null() {
            let mut typreceive: Oid = 0;

            iodata = MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<DeserialIOData>())
                as *mut DeserialIOData;
            getTypeBinaryInputInfo(
                element_type,
                &raw mut typreceive,
                &raw mut (*iodata).typioparam,
            );
            fmgr_info_cxt(
                typreceive,
                &raw mut (*iodata).typreceive,
                (*(*fcinfo).flinfo).fn_mcxt,
            );
            (*(*fcinfo).flinfo).fn_extra = iodata as *mut c_void;
        }

        /* i is an int compared with the int64 nelems, as in the C */
        let mut i: c_int = 0;
        while (i as int64) < nelems {
            let itemlen: c_int;
            let mut elem_buf = MaybeUninit::<StringInfoData>::uninit();

            if *(*result).dnulls.offset(i as isize) {
                *(*result).dvalues.offset(i as isize) = 0 as Datum;
                i += 1;
                continue;
            }

            itemlen = pq_getmsgint(buf, 4) as c_int;
            if itemlen < 0 || itemlen > (*buf).len.wrapping_sub((*buf).cursor) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                    errmsg!("insufficient data left in message")
                );
            }

            /*
             * Rather than copying data around, we just initialize a
             * StringInfo pointing to the correct portion of the message
             * buffer.
             */
            initReadOnlyStringInfo(
                elem_buf.as_mut_ptr(),
                (*buf).data.offset((*buf).cursor as isize),
                itemlen,
            );

            (*buf).cursor = (*buf).cursor.wrapping_add(itemlen);

            /* Now call the element's receiveproc */
            *(*result).dvalues.offset(i as isize) = ReceiveFunctionCall(
                &raw mut (*iodata).typreceive,
                elem_buf.as_mut_ptr(),
                (*iodata).typioparam,
                -1,
            );
            i += 1;
        }
    }

    pq_getmsgend(buf);

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_finalfn(fcinfo: FunctionCallInfo) -> Datum {
    let result: Datum;
    let state: *mut ArrayBuildState;
    let mut dims: [c_int; 1] = [0; 1];
    let mut lbs: [c_int; 1] = [0; 1];

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildState
    };

    if state.is_null() {
        PG_RETURN_NULL!(fcinfo); /* returns null iff no input values */
    }

    dims[0] = (*state).nelems;
    lbs[0] = 1;

    /*
     * Make the result.  We cannot release the ArrayBuildState because
     * sometimes aggregate final functions are re-executed.  Rather, it is
     * nodeAgg.c's responsibility to reset the aggcontext when it's safe to do
     * so.
     */
    result = makeMdArrayResult(
        state,
        1,
        dims.as_mut_ptr(),
        lbs.as_mut_ptr(),
        CurrentMemoryContext,
        false,
    );

    result
}

/*
 * ARRAY_AGG(anyarray) aggregate function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_array_transfn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_agg_array_transfn);
    let arg1_typeid: Oid = get_fn_expr_argtype((*fcinfo).flinfo, 1);
    let mut aggcontext: MemoryContext = null_mut();
    let mut state: *mut ArrayBuildStateArr;

    if arg1_typeid == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("could not determine input data type")
        );
    }

    /*
     * Note: we do not need a run-time check about whether arg1_typeid is a
     * valid array type, because the parser would have verified that while
     * resolving the input/result types of this polymorphic aggregate.
     */

    if AggCheckCallContext(fcinfo, &raw mut aggcontext) == 0 {
        /* cannot be called directly because of internal-type argument */
        elog!(
            ERROR,
            "array_agg_array_transfn called in non-aggregate context"
        );
    }

    if PG_ARGISNULL(fcinfo, 0) {
        state = initArrayResultArr(arg1_typeid, InvalidOid, aggcontext, false);
    } else {
        state = PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildStateArr;
    }

    state = accumArrayResultArr(
        state,
        PG_GETARG_DATUM(fcinfo, 1),
        PG_ARGISNULL(fcinfo, 1),
        arg1_typeid,
        aggcontext,
    );

    /*
     * The transition type for array_agg() is declared to be "internal", which
     * is a pass-by-value type the same size as a pointer.  So we can safely
     * pass the ArrayBuildStateArr pointer through nodeAgg.c's machinations.
     */
    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_array_combine(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_agg_array_combine);
    let mut state1: *mut ArrayBuildStateArr;
    let state2: *mut ArrayBuildStateArr;
    let mut agg_context: MemoryContext = null_mut();
    let old_context: MemoryContext;

    if AggCheckCallContext(fcinfo, &raw mut agg_context) == 0 {
        elog!(ERROR, "aggregate function called in non-aggregate context");
    }

    state1 = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildStateArr
    };
    state2 = if PG_ARGISNULL(fcinfo, 1) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 1) as *mut ArrayBuildStateArr
    };

    if state2.is_null() {
        /*
         * NULL state2 is easy, just return state1, which we know is already
         * in the agg_context
         */
        if state1.is_null() {
            PG_RETURN_NULL!(fcinfo);
        }
        return PointerGetDatum(state1);
    }

    if state1.is_null() {
        /* We must copy state2's data into the agg_context */
        old_context = MemoryContextSwitchTo(agg_context);

        state1 = initArrayResultArr((*state2).array_type, InvalidOid, agg_context, false);

        (*state1).abytes = (*state2).abytes;
        (*state1).data = palloc((*state1).abytes as Size) as *mut c_char;

        if !(*state2).nullbitmap.is_null() {
            let size: c_int = (*state2).aitems.wrapping_add(7) / 8;

            (*state1).nullbitmap = palloc(size as Size) as *mut uint8;
            memcpy(
                (*state1).nullbitmap as *mut c_void,
                (*state2).nullbitmap as *const c_void,
                size as usize,
            );
        }

        memcpy(
            (*state1).data as *mut c_void,
            (*state2).data as *const c_void,
            (*state2).nbytes as usize,
        );
        (*state1).nbytes = (*state2).nbytes;
        (*state1).aitems = (*state2).aitems;
        (*state1).nitems = (*state2).nitems;
        (*state1).ndims = (*state2).ndims;
        memcpy(
            (&raw mut (*state1).dims) as *mut c_void,
            (&raw const (*state2).dims) as *const c_void,
            size_of::<[c_int; MAXDIM as usize]>(),
        );
        memcpy(
            (&raw mut (*state1).lbs) as *mut c_void,
            (&raw const (*state2).lbs) as *const c_void,
            size_of::<[c_int; MAXDIM as usize]>(),
        );
        (*state1).array_type = (*state2).array_type;
        (*state1).element_type = (*state2).element_type;

        MemoryContextSwitchTo(old_context);

        return PointerGetDatum(state1);
    }

    /* We only need to combine the two states if state2 has any items */
    if (*state2).nitems > 0 {
        let oldContext: MemoryContext;
        let mut reqsize: c_int = 0;
        let mut newnitems: c_int = 0;
        let mut i: c_int;

        /*
         * Check the states are compatible with each other.  Ensure we use the
         * same error messages that are listed in accumArrayResultArr so that
         * the same error is shown as would have been if we'd not used the
         * combine function for the aggregation.
         */
        if (*state1).ndims != (*state2).ndims {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("cannot accumulate arrays of different dimensionality")
            );
        }

        /* Check dimensions match ignoring the first dimension. */
        i = 1;
        while i < (*state1).ndims {
            if *(&raw const (*state1).dims)
                .cast::<c_int>()
                .offset(i as isize)
                != *(&raw const (*state2).dims)
                    .cast::<c_int>()
                    .offset(i as isize)
                || *(&raw const (*state1).lbs)
                    .cast::<c_int>()
                    .offset(i as isize)
                    != *(&raw const (*state2).lbs)
                        .cast::<c_int>()
                        .offset(i as isize)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("cannot accumulate arrays of different dimensionality")
                );
            }
            i += 1;
        }

        /* Types should match already. */
        Assert!((*state1).array_type == (*state2).array_type);
        Assert!((*state1).element_type == (*state2).element_type);

        /* Calculate new sizes, guarding against overflow. */
        if pg_add_s32_overflow((*state1).nbytes, (*state2).nbytes, &raw mut reqsize)
            || pg_add_s32_overflow((*state1).nitems, (*state2).nitems, &raw mut newnitems)
            || !AllocSizeIsValid(reqsize as Size)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
            );
        }

        oldContext = MemoryContextSwitchTo((*state1).mcontext);

        /*
         * If there's not enough space in state1 then we'll need to reallocate
         * more.
         */
        if (*state1).abytes < reqsize {
            /* use a power of 2 size rather than allocating just reqsize */
            (*state1).abytes = pg_nextpower2_32(reqsize as uint32) as c_int;
            (*state1).data =
                repalloc((*state1).data as *mut c_void, (*state1).abytes as Size) as *mut c_char;
        }

        /* Combine the null bitmaps, if present. */
        if !(*state1).nullbitmap.is_null() || !(*state2).nullbitmap.is_null() {
            if (*state1).nullbitmap.is_null() {
                /*
                 * First input with nulls; we must retrospectively handle any
                 * previous inputs by marking all their items non-null.
                 */
                (*state1).aitems = pg_nextpower2_32(Max(256, newnitems) as uint32) as c_int;
                (*state1).nullbitmap =
                    palloc(((*state1).aitems.wrapping_add(7) / 8) as Size) as *mut uint8;
                array_bitmap_copy((*state1).nullbitmap, 0, null_mut(), 0, (*state1).nitems);
            } else if newnitems > (*state1).aitems {
                (*state1).aitems = pg_nextpower2_32(newnitems as uint32) as c_int;
                (*state1).nullbitmap = repalloc(
                    (*state1).nullbitmap as *mut c_void,
                    ((*state1).aitems.wrapping_add(7) / 8) as Size,
                ) as *mut uint8;
            }
            /* This will do the right thing if state2->nullbitmap is NULL: */
            array_bitmap_copy(
                (*state1).nullbitmap,
                (*state1).nitems,
                (*state2).nullbitmap,
                0,
                (*state2).nitems,
            );
        }

        /* Finally, combine the data and adjust sizes. */
        memcpy(
            (*state1).data.offset((*state1).nbytes as isize) as *mut c_void,
            (*state2).data as *const c_void,
            (*state2).nbytes as usize,
        );
        (*state1).nbytes = (*state1).nbytes.wrapping_add((*state2).nbytes);
        (*state1).nitems = (*state1).nitems.wrapping_add((*state2).nitems);

        (*state1).dims[0] = (*state1).dims[0].wrapping_add((*state2).dims[0]);
        /* remaining dims already match, per test above */

        MemoryContextSwitchTo(oldContext);
    }

    PointerGetDatum(state1)
}

/*
 * array_agg_array_serialize
 *		Serialize ArrayBuildStateArr into bytea.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_array_serialize(fcinfo: FunctionCallInfo) -> Datum {
    let state: *mut ArrayBuildStateArr;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let result: *mut bytea;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    state = PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildStateArr;

    pq_begintypsend(buf.as_mut_ptr());

    /*
     * element_type. Putting this first is more convenient in deserialization
     * so that we can init the new state sooner.
     */
    pq_sendint32(buf.as_mut_ptr(), (*state).element_type);

    /* array_type */
    pq_sendint32(buf.as_mut_ptr(), (*state).array_type);

    /* nbytes */
    pq_sendint32(buf.as_mut_ptr(), (*state).nbytes as uint32);

    /* data */
    pq_sendbytes(
        buf.as_mut_ptr(),
        (*state).data as *const c_void,
        (*state).nbytes,
    );

    /* abytes */
    pq_sendint32(buf.as_mut_ptr(), (*state).abytes as uint32);

    /* aitems */
    pq_sendint32(buf.as_mut_ptr(), (*state).aitems as uint32);

    /* nullbitmap */
    if !(*state).nullbitmap.is_null() {
        Assert!((*state).aitems > 0);
        pq_sendbytes(
            buf.as_mut_ptr(),
            (*state).nullbitmap as *const c_void,
            (*state).aitems.wrapping_add(7) / 8,
        );
    }

    /* nitems */
    pq_sendint32(buf.as_mut_ptr(), (*state).nitems as uint32);

    /* ndims */
    pq_sendint32(buf.as_mut_ptr(), (*state).ndims as uint32);

    /* dims: XXX should we just send ndims elements? */
    pq_sendbytes(
        buf.as_mut_ptr(),
        (&raw const (*state).dims) as *const c_void,
        size_of::<[c_int; MAXDIM as usize]>() as c_int,
    );

    /* lbs */
    pq_sendbytes(
        buf.as_mut_ptr(),
        (&raw const (*state).lbs) as *const c_void,
        size_of::<[c_int; MAXDIM as usize]>() as c_int,
    );

    result = pq_endtypsend(buf.as_mut_ptr());

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_array_deserialize(fcinfo: FunctionCallInfo) -> Datum {
    let sstate: *mut bytea;
    let result: *mut ArrayBuildStateArr;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let element_type: Oid;
    let array_type: Oid;
    let nbytes: c_int;
    let mut temp: *const c_char;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    sstate = PG_GETARG_BYTEA_PP(fcinfo, 0);

    /*
     * Initialize a StringInfo so that we can "receive" it using the standard
     * recv-function infrastructure.
     */
    initReadOnlyStringInfo(
        buf.as_mut_ptr(),
        VARDATA_ANY(sstate),
        VARSIZE_ANY_EXHDR(sstate) as c_int,
    );
    let buf: *mut StringInfoData = buf.as_mut_ptr();

    /* element_type */
    element_type = pq_getmsgint(buf, 4) as Oid;

    /* array_type */
    array_type = pq_getmsgint(buf, 4) as Oid;

    /* nbytes */
    nbytes = pq_getmsgint(buf, 4) as c_int;

    result = initArrayResultArr(array_type, element_type, CurrentMemoryContext, false);

    (*result).abytes = 1024;
    while (*result).abytes < nbytes {
        (*result).abytes = (*result).abytes.wrapping_mul(2);
    }

    (*result).data = palloc((*result).abytes as Size) as *mut c_char;

    /* data */
    temp = pq_getmsgbytes(buf, nbytes);
    memcpy(
        (*result).data as *mut c_void,
        temp as *const c_void,
        nbytes as usize,
    );
    (*result).nbytes = nbytes;

    /* abytes */
    (*result).abytes = pq_getmsgint(buf, 4) as c_int;

    /* aitems: might be 0 */
    (*result).aitems = pq_getmsgint(buf, 4) as c_int;

    /* nullbitmap */
    if (*result).aitems > 0 {
        let size: c_int = (*result).aitems.wrapping_add(7) / 8;

        (*result).nullbitmap = palloc(size as Size) as *mut uint8;
        temp = pq_getmsgbytes(buf, size);
        memcpy(
            (*result).nullbitmap as *mut c_void,
            temp as *const c_void,
            size as usize,
        );
    } else {
        (*result).nullbitmap = null_mut();
    }

    /* nitems */
    (*result).nitems = pq_getmsgint(buf, 4) as c_int;

    /* ndims */
    (*result).ndims = pq_getmsgint(buf, 4) as c_int;

    /* dims */
    temp = pq_getmsgbytes(buf, size_of::<[c_int; MAXDIM as usize]>() as c_int);
    memcpy(
        (&raw mut (*result).dims) as *mut c_void,
        temp as *const c_void,
        size_of::<[c_int; MAXDIM as usize]>(),
    );

    /* lbs */
    temp = pq_getmsgbytes(buf, size_of::<[c_int; MAXDIM as usize]>() as c_int);
    memcpy(
        (&raw mut (*result).lbs) as *mut c_void,
        temp as *const c_void,
        size_of::<[c_int; MAXDIM as usize]>(),
    );

    pq_getmsgend(buf);

    PointerGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_agg_array_finalfn(fcinfo: FunctionCallInfo) -> Datum {
    let result: Datum;
    let state: *mut ArrayBuildStateArr;

    /* cannot be called directly because of internal-type argument */
    Assert!(AggCheckCallContext(fcinfo, null_mut()) != 0);

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildStateArr
    };

    if state.is_null() {
        PG_RETURN_NULL!(fcinfo); /* returns null iff no input values */
    }

    /*
     * Make the result.  We cannot release the ArrayBuildStateArr because
     * sometimes aggregate final functions are re-executed.  Rather, it is
     * nodeAgg.c's responsibility to reset the aggcontext when it's safe to do
     * so.
     */
    result = makeArrayResultArr(state, CurrentMemoryContext, false);

    result
}

/*-----------------------------------------------------------------------------
 * array_position, array_position_start :
 *			return the offset of a value in an array.
 *
 * IS NOT DISTINCT FROM semantics are used for comparisons.  Return NULL when
 * the value is not found.
 *-----------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_position(fcinfo: FunctionCallInfo) -> Datum {
    array_position_common(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_position_start(fcinfo: FunctionCallInfo) -> Datum {
    array_position_common(fcinfo)
}

/*
 * array_position_common
 *		Common code for array_position and array_position_start
 *
 * These are separate wrappers for the sake of opr_sanity regression test.
 * They are not strict so we have to test for null inputs explicitly.
 */
unsafe fn array_position_common(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_position_common);
    let array: *mut ArrayType;
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let element_type: Oid;
    let searched_element: Datum;
    let mut value: Datum = 0 as Datum;
    let mut isnull: bool = false;
    let mut position: c_int;
    let position_min: c_int;
    let mut found: bool = false;
    let typentry: *mut TypeCacheEntry;
    let mut my_extra: *mut ArrayMetaState;
    let null_search: bool;
    let array_iterator: ArrayIterator;

    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo);
    }

    array = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    /*
     * We refuse to search for elements in multi-dimensional arrays, since we
     * have no good way to report the element's location in the array.
     */
    if ARR_NDIM(array) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("searching for elements in multidimensional arrays is not supported")
        );
    }

    /* Searching in an empty array is well-defined, though: it always fails */
    if ARR_NDIM(array) < 1 {
        PG_RETURN_NULL!(fcinfo);
    }

    if PG_ARGISNULL(fcinfo, 1) {
        /* fast return when the array doesn't have nulls */
        if !array_contains_nulls(array) {
            PG_RETURN_NULL!(fcinfo);
        }
        searched_element = 0 as Datum;
        null_search = true;
    } else {
        searched_element = PG_GETARG_DATUM(fcinfo, 1);
        null_search = false;
    }

    element_type = ARR_ELEMTYPE(array);
    position = (*ARR_LBOUND(array)).wrapping_sub(1);

    /* figure out where to start */
    if PG_NARGS(fcinfo) as c_int == 3 {
        if PG_ARGISNULL(fcinfo, 2) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("initial position must not be null")
            );
        }

        position_min = PG_GETARG_INT32(fcinfo, 2);
    } else {
        position_min = *ARR_LBOUND(array);
    }

    /*
     * We arrange to look up type info for array_create_iterator only once per
     * series of calls, assuming the element type doesn't change underneath
     * us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
        (*my_extra).element_type = !element_type;
    }

    if (*my_extra).element_type != element_type {
        get_typlenbyvalalign(
            element_type,
            &raw mut (*my_extra).typlen,
            &raw mut (*my_extra).typbyval,
            &raw mut (*my_extra).typalign,
        );

        typentry = lookup_type_cache(element_type, TYPECACHE_EQ_OPR_FINFO as c_int);

        if !OidIsValid((*typentry).eq_opr_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify an equality operator for type %s",
                    format_type_be(element_type)
                )
            );
        }

        (*my_extra).element_type = element_type;
        fmgr_info_cxt(
            (*typentry).eq_opr_finfo.fn_oid,
            &raw mut (*my_extra).proc_,
            (*(*fcinfo).flinfo).fn_mcxt,
        );
    }

    /* Examine each array element until we find a match. */
    array_iterator = array_create_iterator(array, 0, my_extra);
    while array_iterate(array_iterator, &raw mut value, &raw mut isnull) {
        position = position.wrapping_add(1);

        /* skip initial elements if caller requested so */
        if position < position_min {
            continue;
        }

        /*
         * Can't look at the array element's value if it's null; but if we
         * search for null, we have a hit and are done.
         */
        if isnull || null_search {
            if isnull && null_search {
                found = true;
                break;
            } else {
                continue;
            }
        }

        /* not nulls, so run the operator */
        if DatumGetBool(FunctionCall2Coll(
            &raw mut (*my_extra).proc_,
            collation,
            searched_element,
            value,
        )) {
            found = true;
            break;
        }
    }

    array_free_iterator(array_iterator);

    /* Avoid leaking memory when handed toasted input */
    PG_FREE_IF_COPY(fcinfo, array, 0);

    if !found {
        PG_RETURN_NULL!(fcinfo);
    }

    Int32GetDatum(position)
}

/*-----------------------------------------------------------------------------
 * array_positions :
 *			return an array of positions of a value in an array.
 *
 * IS NOT DISTINCT FROM semantics are used for comparisons.  Returns NULL when
 * the input array is NULL.  When the value is not found in the array, returns
 * an empty array.
 *
 * This is not strict so we have to test for null inputs explicitly.
 *-----------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_positions(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_positions);
    let array: *mut ArrayType;
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let element_type: Oid;
    let searched_element: Datum;
    let mut value: Datum = 0 as Datum;
    let mut isnull: bool = false;
    let mut position: c_int;
    let typentry: *mut TypeCacheEntry;
    let mut my_extra: *mut ArrayMetaState;
    let null_search: bool;
    let array_iterator: ArrayIterator;
    let mut astate: *mut ArrayBuildState;

    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo);
    }

    array = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    /*
     * We refuse to search for elements in multi-dimensional arrays, since we
     * have no good way to report the element's location in the array.
     */
    if ARR_NDIM(array) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("searching for elements in multidimensional arrays is not supported")
        );
    }

    astate = initArrayResult(INT4OID as Oid, CurrentMemoryContext, false);

    /* Searching in an empty array is well-defined, though: it always fails */
    if ARR_NDIM(array) < 1 {
        return makeArrayResult(astate, CurrentMemoryContext);
    }

    if PG_ARGISNULL(fcinfo, 1) {
        /* fast return when the array doesn't have nulls */
        if !array_contains_nulls(array) {
            return makeArrayResult(astate, CurrentMemoryContext);
        }
        searched_element = 0 as Datum;
        null_search = true;
    } else {
        searched_element = PG_GETARG_DATUM(fcinfo, 1);
        null_search = false;
    }

    element_type = ARR_ELEMTYPE(array);
    position = (*ARR_LBOUND(array)).wrapping_sub(1);

    /*
     * We arrange to look up type info for array_create_iterator only once per
     * series of calls, assuming the element type doesn't change underneath
     * us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
        (*my_extra).element_type = !element_type;
    }

    if (*my_extra).element_type != element_type {
        get_typlenbyvalalign(
            element_type,
            &raw mut (*my_extra).typlen,
            &raw mut (*my_extra).typbyval,
            &raw mut (*my_extra).typalign,
        );

        typentry = lookup_type_cache(element_type, TYPECACHE_EQ_OPR_FINFO as c_int);

        if !OidIsValid((*typentry).eq_opr_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify an equality operator for type %s",
                    format_type_be(element_type)
                )
            );
        }

        (*my_extra).element_type = element_type;
        fmgr_info_cxt(
            (*typentry).eq_opr_finfo.fn_oid,
            &raw mut (*my_extra).proc_,
            (*(*fcinfo).flinfo).fn_mcxt,
        );
    }

    /*
     * Accumulate each array position iff the element matches the given
     * element.
     */
    array_iterator = array_create_iterator(array, 0, my_extra);
    while array_iterate(array_iterator, &raw mut value, &raw mut isnull) {
        position = position.wrapping_add(1);

        /*
         * Can't look at the array element's value if it's null; but if we
         * search for null, we have a hit.
         */
        if isnull || null_search {
            if isnull && null_search {
                astate = accumArrayResult(
                    astate,
                    Int32GetDatum(position),
                    false,
                    INT4OID as Oid,
                    CurrentMemoryContext,
                );
            }

            continue;
        }

        /* not nulls, so run the operator */
        if DatumGetBool(FunctionCall2Coll(
            &raw mut (*my_extra).proc_,
            collation,
            searched_element,
            value,
        )) {
            astate = accumArrayResult(
                astate,
                Int32GetDatum(position),
                false,
                INT4OID as Oid,
                CurrentMemoryContext,
            );
        }
    }

    array_free_iterator(array_iterator);

    /* Avoid leaking memory when handed toasted input */
    PG_FREE_IF_COPY(fcinfo, array, 0);

    makeArrayResult(astate, CurrentMemoryContext)
}

/*
 * array_shuffle_n
 *		Return a copy of array with n randomly chosen items.
 *
 * The number of items must not exceed the size of the first dimension of the
 * array.  We preserve the first dimension's lower bound if keep_lb,
 * else it's set to 1.  Lower-order dimensions are preserved in any case.
 *
 * NOTE: it would be cleaner to look up the elmlen/elmbval/elmalign info
 * from the system catalogs, given only the elmtyp. However, the caller is
 * in a better position to cache this info across multiple calls.
 */
unsafe fn array_shuffle_n(
    array: *mut ArrayType,
    n: c_int,
    keep_lb: bool,
    elmtyp: Oid,
    typentry: *mut TypeCacheEntry,
) -> *mut ArrayType {
    let result: *mut ArrayType;
    let ndim: c_int;
    let dims: *mut c_int;
    let lbs: *mut c_int;
    let mut nelm: c_int = 0;
    let nitem: c_int;
    let mut rdims: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut rlbs: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let elmlen: int16;
    let elmbyval: bool;
    let elmalign: c_char;
    let mut elms: *mut Datum = null_mut();
    let mut ielms: *mut Datum;
    let mut nuls: *mut bool = null_mut();
    let mut inuls: *mut bool;

    ndim = ARR_NDIM(array);
    dims = ARR_DIMS(array);
    lbs = ARR_LBOUND(array);

    elmlen = (*typentry).typlen;
    elmbyval = (*typentry).typbyval;
    elmalign = (*typentry).typalign;

    /* If the target array is empty, exit fast */
    if ndim < 1 || *dims < 1 || n < 1 {
        return construct_empty_array(elmtyp);
    }

    deconstruct_array(
        array,
        elmtyp,
        elmlen as c_int,
        elmbyval,
        elmalign,
        &raw mut elms,
        &raw mut nuls,
        &raw mut nelm,
    );

    nitem = *dims; /* total number of items */
    nelm /= nitem; /* number of elements per item */

    Assert!(n <= nitem); /* else it's caller error */

    /*
     * Shuffle array using Fisher-Yates algorithm.  Scan the array and swap
     * current item (nelm datums starting at ielms) with a randomly chosen
     * later item (nelm datums starting at jelms) in each iteration.  We can
     * stop once we've done n iterations; then first n items are the result.
     */
    ielms = elms;
    inuls = nuls;
    let mut i: c_int = 0;
    while i < n {
        let j: c_int = (pg_prng_uint64_range(
            &raw mut pg_global_prng_state,
            i as uint64,
            nitem.wrapping_sub(1) as uint64,
        ) as c_int)
            .wrapping_mul(nelm);
        let mut jelms: *mut Datum = elms.offset(j as isize);
        let mut jnuls: *mut bool = nuls.offset(j as isize);

        /* Swap i'th and j'th items; advance ielms/inuls to next item */
        let mut k: c_int = 0;
        while k < nelm {
            let elm: Datum = *ielms;
            let nul: bool = *inuls;

            *ielms = *jelms;
            ielms = ielms.add(1);
            *inuls = *jnuls;
            inuls = inuls.add(1);
            *jelms = elm;
            jelms = jelms.add(1);
            *jnuls = nul;
            jnuls = jnuls.add(1);
            k += 1;
        }
        i += 1;
    }

    /* Set up dimensions of the result */
    memcpy(
        rdims.as_mut_ptr() as *mut c_void,
        dims as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        rlbs.as_mut_ptr() as *mut c_void,
        lbs as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    rdims[0] = n;
    if !keep_lb {
        rlbs[0] = 1;
    }

    result = construct_md_array(
        elms,
        nuls,
        ndim,
        rdims.as_mut_ptr(),
        rlbs.as_mut_ptr(),
        elmtyp,
        elmlen as c_int,
        elmbyval,
        elmalign,
    );

    pfree(elms as *mut c_void);
    pfree(nuls as *mut c_void);

    result
}

/*
 * array_shuffle
 *
 * Returns an array with the same dimensions as the input array, with its
 * first-dimension elements in random order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_shuffle(fcinfo: FunctionCallInfo) -> Datum {
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let result: *mut ArrayType;
    let elmtyp: Oid;
    let mut typentry: *mut TypeCacheEntry;

    /*
     * There is no point in shuffling empty arrays or arrays with less than
     * two items.
     */
    if ARR_NDIM(array) < 1 || *ARR_DIMS(array) < 2 {
        return PointerGetDatum(array);
    }

    elmtyp = ARR_ELEMTYPE(array);
    typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
    if typentry.is_null() || (*typentry).type_id != elmtyp {
        typentry = lookup_type_cache(elmtyp, 0);
        (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
    }

    result = array_shuffle_n(array, *ARR_DIMS(array), true, elmtyp, typentry);

    PointerGetDatum(result)
}

/*
 * array_sample
 *
 * Returns an array of n randomly chosen first-dimension elements
 * from the input array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_sample(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_sample);
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let n: c_int = PG_GETARG_INT32(fcinfo, 1);
    let result: *mut ArrayType;
    let elmtyp: Oid;
    let mut typentry: *mut TypeCacheEntry;
    let nitem: c_int;

    nitem = if ARR_NDIM(array) < 1 {
        0
    } else {
        *ARR_DIMS(array)
    };

    if n < 0 || n > nitem {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("sample size must be between 0 and %d", nitem)
        );
    }

    elmtyp = ARR_ELEMTYPE(array);
    typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
    if typentry.is_null() || (*typentry).type_id != elmtyp {
        typentry = lookup_type_cache(elmtyp, 0);
        (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
    }

    result = array_shuffle_n(array, n, false, elmtyp, typentry);

    PointerGetDatum(result)
}

/*
 * array_reverse_n
 *		Return a copy of array with reversed items.
 *
 * NOTE: it would be cleaner to look up the elmlen/elmbval/elmalign info
 * from the system catalogs, given only the elmtyp. However, the caller is
 * in a better position to cache this info across multiple calls.
 */
unsafe fn array_reverse_n(
    array: *mut ArrayType,
    elmtyp: Oid,
    typentry: *mut TypeCacheEntry,
) -> *mut ArrayType {
    let result: *mut ArrayType;
    let ndim: c_int;
    let dims: *mut c_int;
    let lbs: *mut c_int;
    let mut nelm: c_int = 0;
    let nitem: c_int;
    let mut rdims: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut rlbs: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let elmlen: int16;
    let elmbyval: bool;
    let elmalign: c_char;
    let mut elms: *mut Datum = null_mut();
    let mut ielms: *mut Datum;
    let mut nuls: *mut bool = null_mut();
    let mut inuls: *mut bool;

    ndim = ARR_NDIM(array);
    dims = ARR_DIMS(array);
    lbs = ARR_LBOUND(array);

    elmlen = (*typentry).typlen;
    elmbyval = (*typentry).typbyval;
    elmalign = (*typentry).typalign;

    deconstruct_array(
        array,
        elmtyp,
        elmlen as c_int,
        elmbyval,
        elmalign,
        &raw mut elms,
        &raw mut nuls,
        &raw mut nelm,
    );

    nitem = *dims; /* total number of items */
    nelm /= nitem; /* number of elements per item */

    /* Reverse the array */
    ielms = elms;
    inuls = nuls;
    let mut i: c_int = 0;
    while i < nitem / 2 {
        let j: c_int = (nitem - i - 1) * nelm;
        let mut jelms: *mut Datum = elms.offset(j as isize);
        let mut jnuls: *mut bool = nuls.offset(j as isize);

        /* Swap i'th and j'th items; advance ielms/inuls to next item */
        let mut k: c_int = 0;
        while k < nelm {
            let elm: Datum = *ielms;
            let nul: bool = *inuls;

            *ielms = *jelms;
            ielms = ielms.add(1);
            *inuls = *jnuls;
            inuls = inuls.add(1);
            *jelms = elm;
            jelms = jelms.add(1);
            *jnuls = nul;
            jnuls = jnuls.add(1);
            k += 1;
        }
        i += 1;
    }

    /* Set up dimensions of the result */
    memcpy(
        rdims.as_mut_ptr() as *mut c_void,
        dims as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        rlbs.as_mut_ptr() as *mut c_void,
        lbs as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    rdims[0] = nitem;

    result = construct_md_array(
        elms,
        nuls,
        ndim,
        rdims.as_mut_ptr(),
        rlbs.as_mut_ptr(),
        elmtyp,
        elmlen as c_int,
        elmbyval,
        elmalign,
    );

    pfree(elms as *mut c_void);
    pfree(nuls as *mut c_void);

    result
}

/*
 * array_reverse
 *
 * Returns an array with the same dimensions as the input array, with its
 * first-dimension elements in reverse order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_reverse(fcinfo: FunctionCallInfo) -> Datum {
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let result: *mut ArrayType;
    let elmtyp: Oid;
    let mut typentry: *mut TypeCacheEntry;

    /*
     * There is no point in reversing empty arrays or arrays with less than
     * two items.
     */
    if ARR_NDIM(array) < 1 || *ARR_DIMS(array) < 2 {
        return PointerGetDatum(array);
    }

    elmtyp = ARR_ELEMTYPE(array);
    typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
    if typentry.is_null() || (*typentry).type_id != elmtyp {
        typentry = lookup_type_cache(elmtyp, 0);
        (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
    }

    result = array_reverse_n(array, elmtyp, typentry);

    PointerGetDatum(result)
}

/*
 * array_sort
 *
 * Sorts the first dimension of the array.
 */
unsafe fn array_sort_internal(
    array: *mut ArrayType,
    descending: bool,
    nulls_first: bool,
    fcinfo: FunctionCallInfo,
) -> *mut ArrayType {
    pg_func!(array_sort_internal);
    let newarray: *mut ArrayType;
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let ndim: c_int;
    let dims: *mut c_int;
    let lbs: *mut c_int;
    let mut cache_info: *mut ArraySortCachedInfo;
    let elmtyp: Oid;
    let sort_typ: Oid;
    let sort_opr: Oid;
    let tuplesortstate: *mut Tuplesortstate;
    let array_iterator: ArrayIterator;
    let mut value: Datum = 0 as Datum;
    let mut isnull: bool = false;
    let mut astate: *mut ArrayBuildStateAny = null_mut();

    ndim = ARR_NDIM(array);
    dims = ARR_DIMS(array);
    lbs = ARR_LBOUND(array);

    /* Quick exit if we don't need to sort */
    if ndim < 1 || *dims < 2 {
        return array;
    }

    /* Set up cache area if we didn't already */
    cache_info = (*(*fcinfo).flinfo).fn_extra as *mut ArraySortCachedInfo;
    if cache_info.is_null() {
        cache_info = MemoryContextAllocZero(
            (*(*fcinfo).flinfo).fn_mcxt,
            size_of::<ArraySortCachedInfo>(),
        ) as *mut ArraySortCachedInfo;
        (*(*fcinfo).flinfo).fn_extra = cache_info as *mut c_void;
    }

    /* Fetch and cache required data if we don't have it */
    elmtyp = ARR_ELEMTYPE(array);
    if elmtyp != (*cache_info).array_meta.element_type {
        let typentry: *mut TypeCacheEntry;

        typentry = lookup_type_cache(elmtyp, (TYPECACHE_LT_OPR | TYPECACHE_GT_OPR) as c_int);
        (*cache_info).array_meta.element_type = elmtyp;
        (*cache_info).array_meta.typlen = (*typentry).typlen;
        (*cache_info).array_meta.typbyval = (*typentry).typbyval;
        (*cache_info).array_meta.typalign = (*typentry).typalign;
        (*cache_info).elem_lt_opr = (*typentry).lt_opr;
        (*cache_info).elem_gt_opr = (*typentry).gt_opr;
        (*cache_info).array_type = (*typentry).typarray;
    }

    /* Identify the sort operator to use */
    if ndim == 1 {
        /* Need to sort the element type */
        sort_typ = elmtyp;
        sort_opr = if descending {
            (*cache_info).elem_gt_opr
        } else {
            (*cache_info).elem_lt_opr
        };
    } else {
        /* Otherwise we're sorting arrays */
        sort_typ = (*cache_info).array_type;
        if !OidIsValid(sort_typ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "could not find array type for data type %s",
                    format_type_be(elmtyp)
                )
            );
        }
        /* We know what operators to use for arrays */
        sort_opr = if descending {
            ARRAY_GT_OP as Oid
        } else {
            ARRAY_LT_OP as Oid
        };
    }

    /*
     * Fail if we don't know how to sort.  The error message is chosen to
     * match what array_lt()/array_gt() will say in the multidimensional case.
     */
    if !OidIsValid(sort_opr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "could not identify a comparison function for type %s",
                format_type_be(elmtyp)
            )
        );
    }

    /* Put the things to be sorted (elements or sub-arrays) into a tuplesort */
    tuplesortstate = tuplesort_begin_datum(
        sort_typ,
        sort_opr,
        collation,
        nulls_first,
        work_mem,
        null_mut(),
        TUPLESORT_NONE as c_int,
    );

    array_iterator = array_create_iterator(array, ndim - 1, &raw mut (*cache_info).array_meta);
    while array_iterate(array_iterator, &raw mut value, &raw mut isnull) {
        tuplesort_putdatum(tuplesortstate, value, isnull);
    }
    array_free_iterator(array_iterator);

    /* Do the sort */
    tuplesort_performsort(tuplesortstate);

    /* Extract results into a new array */
    while tuplesort_getdatum(
        tuplesortstate,
        true,
        false,
        &raw mut value,
        &raw mut isnull,
        null_mut(),
    ) {
        astate = accumArrayResultAny(astate, value, isnull, sort_typ, CurrentMemoryContext);
    }
    tuplesort_end(tuplesortstate);

    newarray = DatumGetArrayTypeP(makeArrayResultAny(astate, CurrentMemoryContext, true));

    /* Adjust lower bound to match the input */
    *ARR_LBOUND(newarray) = *lbs;

    newarray
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_sort(fcinfo: FunctionCallInfo) -> Datum {
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    PointerGetDatum(array_sort_internal(array, false, false, fcinfo))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_sort_order(fcinfo: FunctionCallInfo) -> Datum {
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let descending: bool = PG_GETARG_BOOL(fcinfo, 1);

    PointerGetDatum(array_sort_internal(array, descending, descending, fcinfo))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_sort_order_nulls_first(fcinfo: FunctionCallInfo) -> Datum {
    let array: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let descending: bool = PG_GETARG_BOOL(fcinfo, 1);
    let nulls_first: bool = PG_GETARG_BOOL(fcinfo, 2);

    PointerGetDatum(array_sort_internal(array, descending, nulls_first, fcinfo))
}
