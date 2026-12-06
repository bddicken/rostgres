//! Twins of the macros of src/timezone/private.h, the time zone library's
//! private header.  added by e75.
//!
//! The header's constants are bound with it (tz_wrapper.h), and both reach
//! ported code as `pg_sys::pgtz::NAME`, not through the crate root: the
//! names (isleap above all, which datatype/timestamp.h also defines, as
//! utils/datetime.rs's twin) are the time zone library's own.

use core::ffi::*;

use crate::libc::CHAR_BIT;

/// `#define isleap(y) (((y) % 4) == 0 && (((y) % 100) != 0 || ((y) % 400) == 0))`
///
/// The expression has type `int` (0 or 1).  Every caller passes an `int`;
/// `%` by these constants cannot overflow.
#[inline(always)]
pub const fn isleap(y: c_int) -> c_int {
    ((y % 4) == 0 && ((y % 100) != 0 || (y % 400) == 0)) as c_int
}

/// `#define isleap_sum(a, b)    isleap((a) % 400 + (b) % 400)`
///
/// Both operands are `int` at every call; each remainder lies in -399..=399,
/// so the sum cannot overflow.
#[inline(always)]
pub const fn isleap_sum(a: c_int, b: c_int) -> c_int {
    isleap(a % 400 + b % 400)
}

/// The integer types the type-taking macros below are applied to, with
/// what `TYPE_SIGNED(type)` gives for each.
pub trait TzIntegerType {
    /// `(((type) -1) < 0)`, an `int`.
    const SIGNED: c_int;
}

impl TzIntegerType for c_int {
    const SIGNED: c_int = 1;
}

/// `#define TYPE_BIT(type)    (sizeof (type) * CHAR_BIT)`
///
/// `size_t`, as `sizeof` is; CHAR_BIT (an `int`) is converted to it.
#[inline(always)]
pub const fn TYPE_BIT<T>() -> usize {
    size_of::<T>() * CHAR_BIT as usize
}

/// `#define TYPE_SIGNED(type) (((type) -1) < 0)`
#[inline(always)]
pub const fn TYPE_SIGNED<T: TzIntegerType>() -> c_int {
    T::SIGNED
}

/// ```c
/// #define INT_STRLEN_MAXIMUM(type) \
///     ((TYPE_BIT(type) - TYPE_SIGNED(type)) * 302 / 1000 + \
///     1 + TYPE_SIGNED(type))
/// ```
///
/// `size_t`: TYPE_SIGNED's `int` is converted to TYPE_BIT's `size_t`.  The
/// type is the type parameter: `INT_STRLEN_MAXIMUM(int)` is
/// `INT_STRLEN_MAXIMUM::<c_int>()`, 11.
#[inline(always)]
pub const fn INT_STRLEN_MAXIMUM<T: TzIntegerType>() -> usize {
    (TYPE_BIT::<T>() - TYPE_SIGNED::<T>() as usize) * 302 / 1000 + 1 + TYPE_SIGNED::<T>() as usize
}

const _: () = assert!(INT_STRLEN_MAXIMUM::<c_int>() == 11);
