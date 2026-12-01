//! Twins of the macros in src/include/datatype/timestamp.h.
//!
//! DT_NOBEGIN and DT_NOEND are PG_INT64_MIN and PG_INT64_MAX, which the
//! bindings carry as `i64`, the type they have in C.

use core::ffi::*;

use crate::*;

/// `#define TIMESTAMP_NOBEGIN(j) do {(j) = DT_NOBEGIN;} while (0)`
///
/// The macro assigns to its argument, so the twin takes a pointer to it.
#[inline(always)]
pub unsafe fn TIMESTAMP_NOBEGIN(j: *mut Timestamp) {
    *j = DT_NOBEGIN;
}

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

/// `#define TIMESTAMP_NOEND(j) do {(j) = DT_NOEND;} while (0)`
///
/// The macro assigns to its argument, so the twin takes a pointer to it.
#[inline(always)]
pub unsafe fn TIMESTAMP_NOEND(j: *mut Timestamp) {
    *j = DT_NOEND;
}

/// `#define TIMESTAMP_NOT_FINITE(j) (TIMESTAMP_IS_NOBEGIN(j) || TIMESTAMP_IS_NOEND(j))`
#[inline(always)]
pub fn TIMESTAMP_NOT_FINITE(j: Timestamp) -> bool {
    TIMESTAMP_IS_NOBEGIN(j) || TIMESTAMP_IS_NOEND(j)
}

/// `#define USECS_PER_DAY INT64CONST(86400000000)`
///
/// INT64CONST gives the literal type int64.
pub const USECS_PER_DAY: int64 = 86400000000;

/// `#define USECS_PER_HOUR INT64CONST(3600000000)`
///
/// INT64CONST gives the literal type int64.
pub const USECS_PER_HOUR: int64 = 3600000000;

/// `#define USECS_PER_MINUTE INT64CONST(60000000)`
///
/// INT64CONST gives the literal type int64; bindgen would emit an i32.
pub const USECS_PER_MINUTE: int64 = 60000000;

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

/// ```c
/// #define IS_VALID_JULIAN(y,m,d) \
///     (((y) > JULIAN_MINYEAR || \
///       ((y) == JULIAN_MINYEAR && ((m) >= JULIAN_MINMONTH))) && \
///      ((y) < JULIAN_MAXYEAR || \
///       ((y) == JULIAN_MAXYEAR && ((m) < JULIAN_MAXMONTH))))
/// ```
///
/// Every caller passes the int fields of a struct pg_tm.  The day is not
/// examined.
#[inline(always)]
#[allow(unused_variables)]
pub fn IS_VALID_JULIAN(y: c_int, m: c_int, d: c_int) -> bool {
    (y > JULIAN_MINYEAR || (y == JULIAN_MINYEAR && (m >= JULIAN_MINMONTH)))
        && (y < JULIAN_MAXYEAR || (y == JULIAN_MAXYEAR && (m < JULIAN_MAXMONTH)))
}

/// `#define MIN_TIMESTAMP INT64CONST(-211813488000000000)`
///
/// `== (DATETIME_MIN_JULIAN - POSTGRES_EPOCH_JDATE) * USECS_PER_DAY`
pub const MIN_TIMESTAMP: int64 = -211813488000000000;

/// `#define END_TIMESTAMP INT64CONST(9223371331200000000)`
///
/// `== (TIMESTAMP_END_JULIAN - POSTGRES_EPOCH_JDATE) * USECS_PER_DAY`
pub const END_TIMESTAMP: int64 = 9223371331200000000;

/// ```c
/// #define IS_VALID_DATE(d) \
///     ((DATETIME_MIN_JULIAN - POSTGRES_EPOCH_JDATE) <= (d) && \
///      (d) < (DATE_END_JULIAN - POSTGRES_EPOCH_JDATE))
/// ```
///
/// Range-check a date (given in Postgres, not Julian, numbering).  Every
/// caller passes a DateADT (int32), and the bounds are ints.
#[inline(always)]
pub fn IS_VALID_DATE(d: c_int) -> bool {
    (DATETIME_MIN_JULIAN - POSTGRES_EPOCH_JDATE) <= d
        && d < (DATE_END_JULIAN - POSTGRES_EPOCH_JDATE)
}

/// `#define IS_VALID_TIMESTAMP(t) (MIN_TIMESTAMP <= (t) && (t) < END_TIMESTAMP)`
///
/// Range-check a timestamp.  Every caller passes a Timestamp or
/// TimestampTz (int64).
#[inline(always)]
pub fn IS_VALID_TIMESTAMP(t: int64) -> bool {
    MIN_TIMESTAMP <= t && t < END_TIMESTAMP
}

/// ```c
/// #define INTERVAL_NOBEGIN(i)    \
///     do {    \
///         (i)->time = PG_INT64_MIN;    \
///         (i)->day = PG_INT32_MIN;    \
///         (i)->month = PG_INT32_MIN;    \
///     } while (0)
/// ```
///
/// Infinite intervals are represented by setting all fields to the minimum
/// or maximum integer values.
#[inline(always)]
pub unsafe fn INTERVAL_NOBEGIN(i: *mut Interval) {
    (*i).time = PG_INT64_MIN;
    (*i).day = PG_INT32_MIN;
    (*i).month = PG_INT32_MIN;
}

/// ```c
/// #define INTERVAL_NOEND(i)    \
///     do {    \
///         (i)->time = PG_INT64_MAX;    \
///         (i)->day = PG_INT32_MAX;    \
///         (i)->month = PG_INT32_MAX;    \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn INTERVAL_NOEND(i: *mut Interval) {
    (*i).time = PG_INT64_MAX;
    (*i).day = PG_INT32_MAX;
    (*i).month = PG_INT32_MAX;
}

/// `#define TSROUND(j) (rint(((double) (j)) * TS_PREC_INV) / TS_PREC_INV)`
///
/// Round off to MAX_TIMESTAMP_PRECISION decimal places.  TS_PREC_INV is the
/// double literal 1000000.0, which bindgen carries as `f64`.  Every caller
/// passes a double.
#[inline(always)]
pub unsafe fn TSROUND(j: c_double) -> c_double {
    crate::libc::rint(j * TS_PREC_INV) / TS_PREC_INV
}
