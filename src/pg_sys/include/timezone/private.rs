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

/* added by lt */

/// `TYPE_SIGNED(pg_time_t)` (`int64`), and `TYPE_SIGNED(int_fast32_t)`
/// where glibc makes `int_fast32_t` a `long` (64 bits; macOS makes it an
/// `int`, the impl above).  Both are signed.
impl TzIntegerType for i64 {
    const SIGNED: c_int = 1;
}

/// `#define TWOS_COMPLEMENT(t) ((t) ~ (t) 0 < 0)`
///
/// An `int`: `~(t) 0` has every bit set, which is -1 in a signed type in
/// two's complement (Rust's only representation) and the maximum of an
/// unsigned one, so the result is `TYPE_SIGNED(t)`.
#[inline(always)]
pub const fn TWOS_COMPLEMENT<T: TzIntegerType>() -> c_int {
    T::SIGNED
}

/// `/* Unlike <ctype.h>'s isdigit, this also works if c < 0 | c > UCHAR_MAX. */`
/// `#define is_digit(c) ((unsigned)(c) - '0' <= 9)`
///
/// Every caller passes a `char` and uses the result as a truth value.  The
/// `char` converts to `unsigned` as C converts it (sign-extended where
/// `char` is signed), and the subtraction wraps in `unsigned`.
#[inline(always)]
pub const fn is_digit(c: c_char) -> bool {
    (c as c_uint).wrapping_sub(b'0' as c_uint) <= 9
}

/// `#define SECSPERDAY ((int_fast32_t) SECSPERHOUR * HOURSPERDAY)`
///
/// `int_fast32_t`: 32 bits on macOS, 64 in glibc; the bindings give the
/// platform's type.
pub const SECSPERDAY: crate::pgtz::int_fast32_t = crate::pgtz::SECSPERHOUR
    as crate::pgtz::int_fast32_t
    * crate::pgtz::HOURSPERDAY as crate::pgtz::int_fast32_t;

/// `#define AVGSECSPERYEAR 31556952L`, a `long`.
pub const AVGSECSPERYEAR: c_long = 31556952;

/// ```c
/// #define SECSPERREPEAT \
///   ((int_fast64_t) YEARSPERREPEAT * (int_fast64_t) AVGSECSPERYEAR)
/// ```
pub const SECSPERREPEAT: crate::pgtz::int_fast64_t = crate::pgtz::YEARSPERREPEAT
    as crate::pgtz::int_fast64_t
    * AVGSECSPERYEAR as crate::pgtz::int_fast64_t;

/// ```c
/// #define MAXVAL(t, b) \
///   ((t) (((t) 1 << ((b) - 1 - TYPE_SIGNED(t))) \
///     - 1 + ((t) 1 << ((b) - 1 - TYPE_SIGNED(t)))))
/// #define TIME_T_MAX MAXVAL(pg_time_t, TYPE_BIT(pg_time_t))
/// ```
///
/// `pg_time_t`.  The shift count is `size_t` (TYPE_BIT's type).
pub const TIME_T_MAX: crate::pg_time_t = {
    let b: usize = TYPE_BIT::<crate::pg_time_t>();
    ((1 as crate::pg_time_t) << (b - 1 - TYPE_SIGNED::<crate::pg_time_t>() as usize)) - 1
        + ((1 as crate::pg_time_t) << (b - 1 - TYPE_SIGNED::<crate::pg_time_t>() as usize))
};

/// ```c
/// #define MINVAL(t, b) \
///   ((t) (TYPE_SIGNED(t) ? - TWOS_COMPLEMENT(t) - MAXVAL(t, b) : 0))
/// #define TIME_T_MIN MINVAL(pg_time_t, TYPE_BIT(pg_time_t))
/// ```
///
/// `pg_time_t`: the `int` `- TWOS_COMPLEMENT(t)` is converted to it.
pub const TIME_T_MIN: crate::pg_time_t = if TYPE_SIGNED::<crate::pg_time_t>() != 0 {
    (-TWOS_COMPLEMENT::<crate::pg_time_t>()) as crate::pg_time_t - TIME_T_MAX
} else {
    0
};

const _: () = assert!(TIME_T_MAX == i64::MAX && TIME_T_MIN == i64::MIN);
const _: () = assert!(SECSPERDAY == 86400 && SECSPERREPEAT == 12622780800);
