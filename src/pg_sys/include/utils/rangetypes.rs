//! Twins of the macros and inline functions in src/include/utils/rangetypes.h.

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
