/*-------------------------------------------------------------------------
 *
 * arrayutils.rs
 *	  This file contains some support routines required for array functions.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/arrayutils.rs
 *
 * Ported from arrayutils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ArrayGetOffset(_, _, _, _));
pg_check_decl!(ArrayGetNItems(_, _));
pg_check_decl!(ArrayGetNItemsSafe(_, _, _));
pg_check_decl!(ArrayCheckBounds(_, _, _));
pg_check_decl!(ArrayCheckBoundsSafe(_, _, _, _));
pg_check_decl!(mda_get_range(_, _, _, _));
pg_check_decl!(mda_get_prod(_, _, _));
pg_check_decl!(mda_get_offset_values(_, _, _, _));
pg_check_decl!(mda_next_tuple(_, _, _));
pg_check_decl!(ArrayGetIntegerTypmods(_, _));

/*
 * Convert subscript list into linear element number (from 0)
 *
 * We assume caller has already range-checked the dimensions and subscripts,
 * so no overflow is possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArrayGetOffset(
    n: c_int,
    dim: *const c_int,
    lb: *const c_int,
    indx: *const c_int,
) -> c_int {
    let mut i: c_int;
    let mut scale: c_int = 1;
    let mut offset: c_int = 0;

    i = n.wrapping_sub(1);
    while i >= 0 {
        offset = offset.wrapping_add(
            (*indx.offset(i as isize))
                .wrapping_sub(*lb.offset(i as isize))
                .wrapping_mul(scale),
        );
        scale = scale.wrapping_mul(*dim.offset(i as isize));
        i -= 1;
    }
    offset
}

/*
 * Convert array dimensions into number of elements
 *
 * This must do overflow checking, since it is used to validate that a user
 * dimensionality request doesn't overflow what we can handle.
 *
 * The multiplication overflow check only works on machines that have int64
 * arithmetic, but that is nearly all platforms these days, and doing check
 * divides for those that don't seems way too expensive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArrayGetNItems(ndim: c_int, dims: *const c_int) -> c_int {
    ArrayGetNItemsSafe(ndim, dims, null_mut())
}

/*
 * This entry point can return the error into an ErrorSaveContext
 * instead of throwing an exception.  -1 is returned after an error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArrayGetNItemsSafe(
    ndim: c_int,
    dims: *const c_int,
    escontext: *mut Node,
) -> c_int {
    pg_func!(ArrayGetNItemsSafe);
    let mut ret: int32;
    let mut i: c_int;

    if ndim <= 0 {
        return 0;
    }
    ret = 1;
    i = 0;
    while i < ndim {
        let prod: int64;

        /* A negative dimension implies that UB-LB overflowed ... */
        if *dims.offset(i as isize) < 0 {
            ereturn!(
                escontext,
                -1,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "array size exceeds the maximum allowed (%d)",
                    MaxArraySize as c_int
                )
            );
        }

        /* the product of two int32 values always fits in an int64 */
        prod = ret as int64 * *dims.offset(i as isize) as int64;

        ret = prod as int32;
        if ret as int64 != prod {
            ereturn!(
                escontext,
                -1,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "array size exceeds the maximum allowed (%d)",
                    MaxArraySize as c_int
                )
            );
        }
        i += 1;
    }
    Assert!(ret >= 0);
    if ret as Size > MaxArraySize {
        ereturn!(
            escontext,
            -1,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "array size exceeds the maximum allowed (%d)",
                MaxArraySize as c_int
            )
        );
    }
    ret as c_int
}

/*
 * Verify sanity of proposed lower-bound values for an array
 *
 * The lower-bound values must not be so large as to cause overflow when
 * calculating subscripts, e.g. lower bound 2147483640 with length 10
 * must be disallowed.  We actually insist that dims[i] + lb[i] be
 * computable without overflow, meaning that an array with last subscript
 * equal to INT_MAX will be disallowed.
 *
 * It is assumed that the caller already called ArrayGetNItems, so that
 * overflowed (negative) dims[] values have been eliminated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArrayCheckBounds(ndim: c_int, dims: *const c_int, lb: *const c_int) {
    let _ = ArrayCheckBoundsSafe(ndim, dims, lb, null_mut());
}

/*
 * This entry point can return the error into an ErrorSaveContext
 * instead of throwing an exception.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArrayCheckBoundsSafe(
    ndim: c_int,
    dims: *const c_int,
    lb: *const c_int,
    escontext: *mut Node,
) -> bool {
    pg_func!(ArrayCheckBoundsSafe);
    let mut i: c_int;

    i = 0;
    while i < ndim {
        /* PG_USED_FOR_ASSERTS_ONLY prevents variable-isn't-read warnings */
        let mut sum: int32 = 0;

        if pg_add_s32_overflow(
            *dims.offset(i as isize),
            *lb.offset(i as isize),
            &raw mut sum,
        ) {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("array lower bound is too large: %d", *lb.offset(i as isize))
            );
        }
        i += 1;
    }

    true
}

/*
 * Compute ranges (sub-array dimensions) for an array slice
 *
 * We assume caller has validated slice endpoints, so overflow is impossible
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mda_get_range(
    n: c_int,
    span: *mut c_int,
    st: *const c_int,
    endp: *const c_int,
) {
    let mut i: c_int;

    i = 0;
    while i < n {
        *span.offset(i as isize) = (*endp.offset(i as isize))
            .wrapping_sub(*st.offset(i as isize))
            .wrapping_add(1);
        i += 1;
    }
}

/*
 * Compute products of array dimensions, ie, scale factors for subscripts
 *
 * We assume caller has validated dimensions, so overflow is impossible
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mda_get_prod(n: c_int, range: *const c_int, prod: *mut c_int) {
    let mut i: c_int;

    *prod.offset(n.wrapping_sub(1) as isize) = 1;
    i = n.wrapping_sub(2);
    while i >= 0 {
        *prod.offset(i as isize) =
            (*prod.offset((i + 1) as isize)).wrapping_mul(*range.offset((i + 1) as isize));
        i -= 1;
    }
}

/*
 * From products of whole-array dimensions and spans of a sub-array,
 * compute offset distances needed to step through subarray within array
 *
 * We assume caller has validated dimensions, so overflow is impossible
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mda_get_offset_values(
    n: c_int,
    dist: *mut c_int,
    prod: *const c_int,
    span: *const c_int,
) {
    let mut i: c_int;
    let mut j: c_int;

    *dist.offset(n.wrapping_sub(1) as isize) = 0;
    j = n.wrapping_sub(2);
    while j >= 0 {
        *dist.offset(j as isize) = (*prod.offset(j as isize)).wrapping_sub(1);
        i = j + 1;
        while i < n {
            *dist.offset(j as isize) = (*dist.offset(j as isize)).wrapping_sub(
                (*span.offset(i as isize))
                    .wrapping_sub(1)
                    .wrapping_mul(*prod.offset(i as isize)),
            );
            i += 1;
        }
        j -= 1;
    }
}

/*
 * Generates the tuple that is lexicographically one greater than the current
 * n-tuple in "curr", with the restriction that the i-th element of "curr" is
 * less than the i-th element of "span".
 *
 * Returns -1 if no next tuple exists, else the subscript position (0..n-1)
 * corresponding to the dimension to advance along.
 *
 * We assume caller has validated dimensions, so overflow is impossible
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mda_next_tuple(n: c_int, curr: *mut c_int, span: *const c_int) -> c_int {
    let mut i: c_int;

    if n <= 0 {
        return -1;
    }

    /*
     * A zero in span[] is a division by zero here, undefined in C.  The
     * callers pass spans of at least 1.
     */
    *curr.offset((n - 1) as isize) = (*curr.offset((n - 1) as isize))
        .wrapping_add(1)
        .wrapping_rem(*span.offset((n - 1) as isize));
    i = n - 1;
    while i != 0 && *curr.offset(i as isize) == 0 {
        *curr.offset((i - 1) as isize) = (*curr.offset((i - 1) as isize))
            .wrapping_add(1)
            .wrapping_rem(*span.offset((i - 1) as isize));
        i -= 1;
    }

    if i != 0 {
        return i;
    }
    if *curr.offset(0) != 0 {
        return 0;
    }

    -1
}

/*
 * ArrayGetIntegerTypmods: verify that argument is a 1-D cstring array,
 * and get the contents converted to integers.  Returns a palloc'd array
 * and places the length at *n.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ArrayGetIntegerTypmods(arr: *mut ArrayType, n: *mut c_int) -> *mut int32 {
    pg_func!(ArrayGetIntegerTypmods);
    let result: *mut int32;
    let mut elem_values: *mut Datum = null_mut();
    let mut i: c_int;

    if ARR_ELEMTYPE(arr) != CSTRINGOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_ELEMENT_ERROR),
            errmsg!("typmod array must be type cstring[]")
        );
    }

    if ARR_NDIM(arr) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("typmod array must be one-dimensional")
        );
    }

    if array_contains_nulls(arr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("typmod array must not contain nulls")
        );
    }

    deconstruct_array_builtin(arr, CSTRINGOID as Oid, &raw mut elem_values, null_mut(), n);

    /* int * size_t is computed in size_t */
    result = palloc((*n as Size).wrapping_mul(size_of::<int32>())) as *mut int32;

    i = 0;
    while i < *n {
        *result.offset(i as isize) =
            pg_strtoint32(DatumGetCString(*elem_values.offset(i as isize)));
        i += 1;
    }

    pfree(elem_values.cast());

    result
}
