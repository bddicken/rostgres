//! Twins of the macros in src/include/utils/array.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// Maximum number of elements in an array.  We limit this to at most about a
/// quarter billion elements, so that it's not necessary to check for overflow
/// in quite so many places --- for instance when palloc'ing Datum arrays.
///
/// `#define MaxArraySize ((Size) (MaxAllocSize / sizeof(Datum)))`
pub const MaxArraySize: Size = MaxAllocSize / size_of::<Datum>();

/* fmgr macros for regular varlena array objects */

/// `#define DatumGetArrayTypeP(X) ((ArrayType *) PG_DETOAST_DATUM(X))`
#[inline(always)]
pub unsafe fn DatumGetArrayTypeP(X: Datum) -> *mut ArrayType {
    PG_DETOAST_DATUM(X) as *mut ArrayType
}

/// `#define DatumGetArrayTypePCopy(X) ((ArrayType *) PG_DETOAST_DATUM_COPY(X))`
#[inline(always)]
pub unsafe fn DatumGetArrayTypePCopy(X: Datum) -> *mut ArrayType {
    PG_DETOAST_DATUM_COPY(X) as *mut ArrayType
}

/// `#define PG_GETARG_ARRAYTYPE_P(n) DatumGetArrayTypeP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_ARRAYTYPE_P(fcinfo: FunctionCallInfo, n: usize) -> *mut ArrayType {
    DatumGetArrayTypeP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_ARRAYTYPE_P_COPY(n) DatumGetArrayTypePCopy(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_ARRAYTYPE_P_COPY(fcinfo: FunctionCallInfo, n: usize) -> *mut ArrayType {
    DatumGetArrayTypePCopy(PG_GETARG_DATUM(fcinfo, n))
}

/* fmgr macros for expanded array objects */

/// ```c
/// #define PG_GETARG_EXPANDED_ARRAYX(n, metacache) \
///     DatumGetExpandedArrayX(PG_GETARG_DATUM(n), metacache)
/// ```
#[inline(always)]
pub unsafe fn PG_GETARG_EXPANDED_ARRAYX(
    fcinfo: FunctionCallInfo,
    n: usize,
    metacache: *mut ArrayMetaState,
) -> *mut ExpandedArrayHeader {
    DatumGetExpandedArrayX(PG_GETARG_DATUM(fcinfo, n), metacache)
}

/* fmgr macros for AnyArrayType (ie, get either varlena or expanded form) */

/// `#define PG_GETARG_ANY_ARRAY_P(n) DatumGetAnyArrayP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_ANY_ARRAY_P(fcinfo: FunctionCallInfo, n: usize) -> *mut AnyArrayType {
    DatumGetAnyArrayP(PG_GETARG_DATUM(fcinfo, n))
}

/*
 * Access macros for varlena array header fields.
 *
 * ARR_DIMS returns a pointer to an array of array dimensions (number of
 * elements along the various array axes).
 */

/// `#define ARR_SIZE(a) VARSIZE(a)`
#[inline(always)]
pub unsafe fn ARR_SIZE(a: *const ArrayType) -> Size {
    VARSIZE(a)
}

/// `#define ARR_NDIM(a) ((a)->ndim)`
#[inline(always)]
pub unsafe fn ARR_NDIM(a: *const ArrayType) -> c_int {
    (*a).ndim
}

/// `#define ARR_HASNULL(a) ((a)->dataoffset != 0)`
#[inline(always)]
pub unsafe fn ARR_HASNULL(a: *const ArrayType) -> bool {
    (*a).dataoffset != 0
}

/// `#define ARR_ELEMTYPE(a) ((a)->elemtype)`
#[inline(always)]
pub unsafe fn ARR_ELEMTYPE(a: *const ArrayType) -> Oid {
    (*a).elemtype
}

/// ```c
/// #define ARR_DIMS(a) \
///     ((int *) (((char *) (a)) + sizeof(ArrayType)))
/// ```
#[inline(always)]
pub unsafe fn ARR_DIMS(a: *const ArrayType) -> *mut c_int {
    (a as *mut c_char).add(size_of::<ArrayType>()) as *mut c_int
}

/// ```c
/// #define ARR_NULLBITMAP(a) \
///         (ARR_HASNULL(a) ? \
///          (uint8 *) (((char *) (a)) + sizeof(ArrayType) + \
///                     2 * sizeof(int) * ARR_NDIM(a)) \
///          : (uint8 *) NULL)
/// ```
///
/// The int ARR_NDIM is converted to size_t for the multiplication, and the
/// offset is computed in size_t, wrapping.
#[inline(always)]
pub unsafe fn ARR_NULLBITMAP(a: *const ArrayType) -> *mut uint8 {
    if ARR_HASNULL(a) {
        (a as *mut c_char).wrapping_add(
            size_of::<ArrayType>()
                .wrapping_add((2 * size_of::<c_int>()).wrapping_mul(ARR_NDIM(a) as usize)),
        ) as *mut uint8
    } else {
        core::ptr::null_mut()
    }
}

/// The total array header size (in bytes) for an array with the specified
/// number of dimensions and total number of items.
///
/// ```c
/// #define ARR_OVERHEAD_NONULLS(ndims) \
///     MAXALIGN(sizeof(ArrayType) + 2 * sizeof(int) * (ndims))
/// ```
///
/// ndims is an int.  The multiplication by a size_t converts it to size_t,
/// and the whole sum is computed in that type, wrapping.
#[inline(always)]
pub fn ARR_OVERHEAD_NONULLS(ndims: c_int) -> usize {
    MAXALIGN(
        size_of::<ArrayType>().wrapping_add((2 * size_of::<c_int>()).wrapping_mul(ndims as usize)),
    )
}

/// ```c
/// #define ARR_OVERHEAD_WITHNULLS(ndims, nitems) \
///     MAXALIGN(sizeof(ArrayType) + 2 * sizeof(int) * (ndims) + \
///              ((nitems) + 7) / 8)
/// ```
///
/// ndims is an int, converted to size_t by the multiplication.  nitems is an
/// int: (nitems + 7) / 8 is computed in int, wrapping, and the quotient is
/// converted to size_t by the addition.  The whole sum is computed in size_t,
/// wrapping.
#[inline(always)]
pub fn ARR_OVERHEAD_WITHNULLS(ndims: c_int, nitems: c_int) -> usize {
    MAXALIGN(
        size_of::<ArrayType>()
            .wrapping_add((2 * size_of::<c_int>()).wrapping_mul(ndims as usize))
            .wrapping_add((nitems.wrapping_add(7) / 8) as usize),
    )
}

/// ```c
/// #define ARR_DATA_OFFSET(a) \
///     (ARR_HASNULL(a) ? (a)->dataoffset : ARR_OVERHEAD_NONULLS(ARR_NDIM(a)))
/// ```
///
/// The two arms are an int32 and a uintptr_t, so the result is a uintptr_t:
/// dataoffset is converted, with sign extension.
#[inline(always)]
pub unsafe fn ARR_DATA_OFFSET(a: *const ArrayType) -> usize {
    if ARR_HASNULL(a) {
        (*a).dataoffset as usize
    } else {
        ARR_OVERHEAD_NONULLS(ARR_NDIM(a))
    }
}

/// Returns a pointer to the actual array data.
///
/// ```c
/// #define ARR_DATA_PTR(a) \
///     (((char *) (a)) + ARR_DATA_OFFSET(a))
/// ```
#[inline(always)]
pub unsafe fn ARR_DATA_PTR(a: *const ArrayType) -> *mut c_char {
    (a as *mut c_char).add(ARR_DATA_OFFSET(a))
}

/// ```c
/// #define ARR_LBOUND(a) \
///     ((int *) (((char *) (a)) + sizeof(ArrayType) + \
///               sizeof(int) * ARR_NDIM(a)))
/// ```
///
/// ARR_NDIM is an int, converted to size_t by the multiplication.
#[inline(always)]
pub unsafe fn ARR_LBOUND(a: *const ArrayType) -> *mut c_int {
    (a as *mut c_char)
        .add(size_of::<ArrayType>())
        .add(size_of::<c_int>().wrapping_mul(ARR_NDIM(a) as usize)) as *mut c_int
}

/*
 * Macros for working with AnyArrayType inputs.  Beware multiple references!
 */

/// ```c
/// #define AARR_NDIM(a) \
///     (VARATT_IS_EXPANDED_HEADER(a) ? \
///      (a)->xpn.ndims : ARR_NDIM((ArrayType *) (a)))
/// ```
///
/// Both arms are an int.
#[inline(always)]
pub unsafe fn AARR_NDIM(a: *const AnyArrayType) -> c_int {
    if VARATT_IS_EXPANDED_HEADER(a) {
        (*a).xpn.ndims
    } else {
        ARR_NDIM(a as *const ArrayType)
    }
}

/// ```c
/// #define AARR_HASNULL(a) \
///     (VARATT_IS_EXPANDED_HEADER(a) ? \
///      ((a)->xpn.dvalues != NULL ? (a)->xpn.dnulls != NULL : ARR_HASNULL((a)->xpn.fvalue)) : \
///      ARR_HASNULL((ArrayType *) (a)))
/// ```
///
/// Every arm is a comparison, an int 0 or 1 in C; the twin returns it as a
/// bool, which callers use only as a truth value.
#[inline(always)]
pub unsafe fn AARR_HASNULL(a: *const AnyArrayType) -> bool {
    if VARATT_IS_EXPANDED_HEADER(a) {
        if !(*a).xpn.dvalues.is_null() {
            !(*a).xpn.dnulls.is_null()
        } else {
            ARR_HASNULL((*a).xpn.fvalue)
        }
    } else {
        ARR_HASNULL(a as *const ArrayType)
    }
}

/// ```c
/// #define AARR_ELEMTYPE(a) \
///     (VARATT_IS_EXPANDED_HEADER(a) ? \
///      (a)->xpn.element_type : ARR_ELEMTYPE((ArrayType *) (a)))
/// ```
#[inline(always)]
pub unsafe fn AARR_ELEMTYPE(a: *const AnyArrayType) -> Oid {
    if VARATT_IS_EXPANDED_HEADER(a) {
        (*a).xpn.element_type
    } else {
        ARR_ELEMTYPE(a as *const ArrayType)
    }
}

/// ```c
/// #define AARR_DIMS(a) \
///     (VARATT_IS_EXPANDED_HEADER(a) ? \
///      (a)->xpn.dims : ARR_DIMS((ArrayType *) (a)))
/// ```
#[inline(always)]
pub unsafe fn AARR_DIMS(a: *const AnyArrayType) -> *mut c_int {
    if VARATT_IS_EXPANDED_HEADER(a) {
        (*a).xpn.dims
    } else {
        ARR_DIMS(a as *const ArrayType)
    }
}

/// ```c
/// #define AARR_LBOUND(a) \
///     (VARATT_IS_EXPANDED_HEADER(a) ? \
///      (a)->xpn.lbound : ARR_LBOUND((ArrayType *) (a)))
/// ```
#[inline(always)]
pub unsafe fn AARR_LBOUND(a: *const AnyArrayType) -> *mut c_int {
    if VARATT_IS_EXPANDED_HEADER(a) {
        (*a).xpn.lbound
    } else {
        ARR_LBOUND(a as *const ArrayType)
    }
}
