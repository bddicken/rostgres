//! Twins of the macros in src/include/executor/hashjoin.h.

use core::ffi::*;

use crate::*;

/// `#define HJTUPLE_OVERHEAD  MAXALIGN(sizeof(HashJoinTupleData))`
///
/// A uintptr_t, as MAXALIGN gives.
pub const HJTUPLE_OVERHEAD: usize = MAXALIGN(core::mem::size_of::<HashJoinTupleData>());

/// ```c
/// #define HJTUPLE_MINTUPLE(hjtup)  \
///     ((MinimalTuple) ((char *) (hjtup) + HJTUPLE_OVERHEAD))
/// ```
#[inline(always)]
pub unsafe fn HJTUPLE_MINTUPLE<T>(hjtup: *const T) -> MinimalTuple {
    (hjtup as *mut c_char).add(HJTUPLE_OVERHEAD) as MinimalTuple
}
