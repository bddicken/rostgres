//! Twins of the macros and inline functions in src/include/utils/rangetypes.h.

use core::ffi::*;

use crate::*;

/*
 * fmgr functions for range type objects
 */

/// ```c
/// static inline RangeType *
/// DatumGetRangeTypeP(Datum X)
/// {
///     return (RangeType *) PG_DETOAST_DATUM(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetRangeTypeP(X: Datum) -> *mut RangeType {
    PG_DETOAST_DATUM(X) as *mut RangeType
}

/// Use this macro in preference to fetching rangetypid field directly
///
/// `#define RangeTypeGetOid(r)  ((r)->rangetypid)`
#[inline(always)]
pub unsafe fn RangeTypeGetOid(r: *const RangeType) -> Oid {
    (*r).rangetypid
}

/// ```c
/// #define RANGE_HAS_LBOUND(flags) (!((flags) & (RANGE_EMPTY | \
///                                               RANGE_LB_NULL | \
///                                               RANGE_LB_INF)))
/// ```
///
/// flags is taken as the int it is promoted to; callers pass a char or a
/// uint8 and write the conversion.  The C's int 0/1 result is only ever
/// tested, so it is a bool here.
#[inline(always)]
pub fn RANGE_HAS_LBOUND(flags: c_int) -> bool {
    (flags & (RANGE_EMPTY | RANGE_LB_NULL | RANGE_LB_INF)) == 0
}

/// ```c
/// #define RANGE_HAS_UBOUND(flags) (!((flags) & (RANGE_EMPTY | \
///                                               RANGE_UB_NULL | \
///                                               RANGE_UB_INF)))
/// ```
///
/// As RANGE_HAS_LBOUND.
#[inline(always)]
pub fn RANGE_HAS_UBOUND(flags: c_int) -> bool {
    (flags & (RANGE_EMPTY | RANGE_UB_NULL | RANGE_UB_INF)) == 0
}

/// `#define RangeIsEmpty(r)  ((range_get_flags(r) & RANGE_EMPTY) != 0)`
///
/// The char from range_get_flags is promoted to int for the `&`.
#[inline(always)]
pub unsafe fn RangeIsEmpty(r: *const RangeType) -> bool {
    (range_get_flags(r) as c_int & RANGE_EMPTY) != 0
}

/// ```c
/// #define RangeIsOrContainsEmpty(r)  \
///     ((range_get_flags(r) & (RANGE_EMPTY | RANGE_CONTAIN_EMPTY)) != 0)
/// ```
///
/// The char from range_get_flags is promoted to int for the `&`.
#[inline(always)]
pub unsafe fn RangeIsOrContainsEmpty(r: *const RangeType) -> bool {
    (range_get_flags(r) as c_int & (RANGE_EMPTY | RANGE_CONTAIN_EMPTY)) != 0
}

/// ```c
/// static inline Datum
/// RangeTypePGetDatum(const RangeType *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_RANGE_P(x) return RangeTypePGetDatum(x)` is written
/// `return RangeTypePGetDatum(x)`.
#[inline(always)]
pub fn RangeTypePGetDatum(X: *const RangeType) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_RANGE_P(n) DatumGetRangeTypeP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_RANGE_P(fcinfo: FunctionCallInfo, n: usize) -> *mut RangeType {
    DatumGetRangeTypeP(PG_GETARG_DATUM(fcinfo, n))
}
