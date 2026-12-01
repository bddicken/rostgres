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
