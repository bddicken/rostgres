//! Twins of the macros in src/include/partitioning/partprune.h.

use core::ffi::*;

/// ```c
/// #define PruneCxtStateIdx(partnatts, step_id, keyno) \
///     ((partnatts) * (step_id) + (keyno))
/// ```
///
/// Every caller passes three `int`s.
#[inline(always)]
pub fn PruneCxtStateIdx(partnatts: c_int, step_id: c_int, keyno: c_int) -> c_int {
    partnatts * step_id + keyno
}
