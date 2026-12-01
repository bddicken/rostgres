//! Twins of the macros in src/include/utils/datetime.h.
//!
//! The derived masks (`DTK_ALL_SECS_M`, `DTK_DATE_M`, `DTK_TIME_M`) are
//! object-like and evaluate to `int`; bindgen carries them as `i32`.

use core::ffi::*;

use crate::*;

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

/// ```c
/// #define TMODULO(t,q,u) \
/// do { \
///     (q) = ((t) / (u)); \
///     if ((q) != 0) (t) -= ((q) * (u)); \
/// } while(0)
/// ```
///
/// Like FMODULO(), but work on the timestamp datatype (now always int64).
/// The macro assigns to `t` and `q`, so the twin takes pointers to them.
/// Every caller passes int64 lvalues and a positive int64 constant `u`
/// (USECS_PER_DAY), so the division cannot trap and `q * u` is no larger in
/// magnitude than `t`.
#[inline(always)]
pub unsafe fn TMODULO(t: *mut int64, q: *mut int64, u: int64) {
    *q = *t / u;
    if *q != 0 {
        *t = (*t).wrapping_sub((*q).wrapping_mul(u));
    }
}
