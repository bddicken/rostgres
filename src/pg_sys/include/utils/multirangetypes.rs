//! Twins of the macros and inline functions in
//! src/include/utils/multirangetypes.h.

use crate::*;

/* Use these macros in preference to accessing these fields directly */

/// `#define MultirangeTypeGetOid(mr) ((mr)->multirangetypid)`
#[inline(always)]
pub unsafe fn MultirangeTypeGetOid(mr: *const MultirangeType) -> Oid {
    (*mr).multirangetypid
}

/// `#define MultirangeIsEmpty(mr) ((mr)->rangeCount == 0)`
#[inline(always)]
pub unsafe fn MultirangeIsEmpty(mr: *const MultirangeType) -> bool {
    (*mr).rangeCount == 0
}

/*
 * fmgr functions for multirange type objects
 */

/// ```c
/// static inline MultirangeType *
/// DatumGetMultirangeTypeP(Datum X)
/// {
///     return (MultirangeType *) PG_DETOAST_DATUM(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetMultirangeTypeP(X: Datum) -> *mut MultirangeType {
    PG_DETOAST_DATUM(X) as *mut MultirangeType
}

/// ```c
/// static inline Datum
/// MultirangeTypePGetDatum(const MultirangeType *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_MULTIRANGE_P(x) return MultirangeTypePGetDatum(x)` is
/// written `return MultirangeTypePGetDatum(x)`.
#[inline(always)]
pub fn MultirangeTypePGetDatum(X: *const MultirangeType) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_MULTIRANGE_P(n) DatumGetMultirangeTypeP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_MULTIRANGE_P(fcinfo: FunctionCallInfo, n: usize) -> *mut MultirangeType {
    DatumGetMultirangeTypeP(PG_GETARG_DATUM(fcinfo, n))
}
