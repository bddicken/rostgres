//! Twins of the inline functions in src/include/common/int.h.

use core::ffi::*;

use crate::*;

/// Comparison routines for integer types.  These are meant to be used with
/// qsort() and friends: `(a > b) - (a < b)`, each comparison yielding an int.
#[inline(always)]
pub fn pg_cmp_s32(a: int32, b: int32) -> c_int {
    (a > b) as c_int - (a < b) as c_int
}
