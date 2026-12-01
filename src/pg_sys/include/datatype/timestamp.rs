//! Twins of the macros in src/include/datatype/timestamp.h.
//!
//! DT_NOBEGIN and DT_NOEND are PG_INT64_MIN and PG_INT64_MAX, which the
//! bindings carry as `i64`, the type they have in C.

use crate::*;

/// `#define TIMESTAMP_IS_NOBEGIN(j) ((j) == DT_NOBEGIN)`
#[inline(always)]
pub fn TIMESTAMP_IS_NOBEGIN(j: Timestamp) -> bool {
    j == DT_NOBEGIN
}

/// `#define TIMESTAMP_IS_NOEND(j) ((j) == DT_NOEND)`
#[inline(always)]
pub fn TIMESTAMP_IS_NOEND(j: Timestamp) -> bool {
    j == DT_NOEND
}

/// `#define TIMESTAMP_NOT_FINITE(j) (TIMESTAMP_IS_NOBEGIN(j) || TIMESTAMP_IS_NOEND(j))`
#[inline(always)]
pub fn TIMESTAMP_NOT_FINITE(j: Timestamp) -> bool {
    TIMESTAMP_IS_NOBEGIN(j) || TIMESTAMP_IS_NOEND(j)
}

/// `#define USECS_PER_SEC INT64CONST(1000000)`
///
/// INT64CONST gives the literal type int64; bindgen would emit an i32.
pub const USECS_PER_SEC: int64 = 1000000;

/// ```c
/// #define INTERVAL_IS_NOBEGIN(i)    \
///     ((i)->month == PG_INT32_MIN && (i)->day == PG_INT32_MIN && (i)->time == PG_INT64_MIN)
/// ```
#[inline(always)]
pub unsafe fn INTERVAL_IS_NOBEGIN(i: *const Interval) -> bool {
    (*i).month == PG_INT32_MIN && (*i).day == PG_INT32_MIN && (*i).time == PG_INT64_MIN
}

/// ```c
/// #define INTERVAL_IS_NOEND(i)    \
///     ((i)->month == PG_INT32_MAX && (i)->day == PG_INT32_MAX && (i)->time == PG_INT64_MAX)
/// ```
#[inline(always)]
pub unsafe fn INTERVAL_IS_NOEND(i: *const Interval) -> bool {
    (*i).month == PG_INT32_MAX && (*i).day == PG_INT32_MAX && (*i).time == PG_INT64_MAX
}

/// `#define INTERVAL_NOT_FINITE(i) (INTERVAL_IS_NOBEGIN(i) || INTERVAL_IS_NOEND(i))`
#[inline(always)]
pub unsafe fn INTERVAL_NOT_FINITE(i: *const Interval) -> bool {
    INTERVAL_IS_NOBEGIN(i) || INTERVAL_IS_NOEND(i)
}
