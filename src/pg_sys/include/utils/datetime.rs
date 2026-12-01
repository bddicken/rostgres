//! Twins of the macros in src/include/utils/datetime.h.
//!
//! The derived masks (`DTK_ALL_SECS_M`, `DTK_DATE_M`, `DTK_TIME_M`) are
//! object-like and evaluate to `int`; bindgen carries them as `i32`.

use core::ffi::*;

/// `#define DTK_M(t) (0x01 << (t))`
///
/// The expression has type `int`.  Every caller passes a field type code
/// (0 through UNKNOWN_FIELD, which is 31); `0x01 << 31` gives INT_MIN in the
/// compiled C and in Rust alike.
#[inline(always)]
pub const fn DTK_M(t: c_int) -> c_int {
    0x01 << t
}

/// `#define isleap(y) (((y) % 4) == 0 && (((y) % 100) != 0 || ((y) % 400) == 0))`
///
/// The expression has type `int` (0 or 1), which callers use as an index
/// (`day_tab[isleap(y)]`).  Every caller passes an `int`.  `%` by these
/// constants cannot overflow.
#[inline(always)]
pub const fn isleap(y: c_int) -> c_int {
    ((y % 4) == 0 && ((y % 100) != 0 || (y % 400) == 0)) as c_int
}
