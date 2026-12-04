//! Twins of the macros and inline functions in src/include/utils/timestamp.h.

use core::ffi::*;

use crate::*;

/*
 * Functions for fmgr-callable functions.
 *
 * For Timestamp, we make use of the same support routines as for int64.
 * Therefore Timestamp is pass-by-reference if and only if int64 is!
 */

/// ```c
/// static inline Timestamp
/// DatumGetTimestamp(Datum X)
/// ```
#[inline(always)]
pub fn DatumGetTimestamp(X: Datum) -> Timestamp {
    DatumGetInt64(X) as Timestamp
}

/// ```c
/// static inline TimestampTz
/// DatumGetTimestampTz(Datum X)
/// ```
#[inline(always)]
pub fn DatumGetTimestampTz(X: Datum) -> TimestampTz {
    DatumGetInt64(X) as TimestampTz
}

/// ```c
/// static inline Datum
/// TimestampGetDatum(Timestamp X)
/// ```
#[inline(always)]
pub fn TimestampGetDatum(X: Timestamp) -> Datum {
    Int64GetDatum(X)
}

/// ```c
/// static inline Datum
/// TimestampTzGetDatum(TimestampTz X)
/// ```
#[inline(always)]
pub fn TimestampTzGetDatum(X: TimestampTz) -> Datum {
    Int64GetDatum(X)
}

/// `#define PG_GETARG_TIMESTAMP(n) DatumGetTimestamp(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TIMESTAMP(fcinfo: FunctionCallInfo, n: usize) -> Timestamp {
    DatumGetTimestamp(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_TIMESTAMPTZ(n) DatumGetTimestampTz(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TIMESTAMPTZ(fcinfo: FunctionCallInfo, n: usize) -> TimestampTz {
    DatumGetTimestampTz(PG_GETARG_DATUM(fcinfo, n))
}

/// ```c
/// static inline Interval *
/// DatumGetIntervalP(Datum X)
/// ```
#[inline(always)]
pub fn DatumGetIntervalP(X: Datum) -> *mut Interval {
    DatumGetPointer(X) as *mut Interval
}

/// ```c
/// static inline Datum
/// IntervalPGetDatum(const Interval *X)
/// ```
#[inline(always)]
pub fn IntervalPGetDatum(X: *const Interval) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_INTERVAL_P(n) DatumGetIntervalP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_INTERVAL_P(fcinfo: FunctionCallInfo, n: usize) -> *mut Interval {
    DatumGetIntervalP(PG_GETARG_DATUM(fcinfo, n))
}

/* Macros for doing timestamp arithmetic without assuming timestamp's units */

/// `#define TimestampTzPlusMilliseconds(tz,ms) ((tz) + ((ms) * (int64) 1000))`
///
/// The product and the sum are computed in int64, to which the caller
/// converts `ms` (an `int` in every use so far).  The backend is built with
/// -fwrapv, so both wrap.
#[inline(always)]
pub fn TimestampTzPlusMilliseconds(tz: TimestampTz, ms: int64) -> TimestampTz {
    tz.wrapping_add(ms.wrapping_mul(1000 as int64))
}

/// `#define timestamptz_cmp_internal(dt1,dt2) timestamp_cmp_internal(dt1, dt2)`
#[inline(always)]
pub unsafe fn timestamptz_cmp_internal(dt1: TimestampTz, dt2: TimestampTz) -> c_int {
    timestamp_cmp_internal(dt1, dt2)
}

/// `#define INTERVAL_MASK(b) (1 << (b))`
///
/// The expression has type `int`.  Every caller passes a field type code of
/// utils/datetime.h (at most 31).
#[inline(always)]
pub const fn INTERVAL_MASK(b: c_int) -> c_int {
    1 << b
}

/// `#define INTERVAL_TYPMOD(p,r) ((((r) & INTERVAL_RANGE_MASK) << 16) | ((p) & INTERVAL_PRECISION_MASK))`
///
/// The expression has type `int`.  Every caller passes `int` or `int32`
/// operands.  `(r & 0x7FFF) << 16` is at most 0x7FFF0000, so the shift
/// cannot overflow.
#[inline(always)]
pub const fn INTERVAL_TYPMOD(p: c_int, r: c_int) -> c_int {
    ((r & INTERVAL_RANGE_MASK) << 16) | (p & INTERVAL_PRECISION_MASK)
}

/// `#define INTERVAL_PRECISION(t) ((t) & INTERVAL_PRECISION_MASK)`
///
/// The expression has type `int`; every caller passes an `int32` typmod.
#[inline(always)]
pub const fn INTERVAL_PRECISION(t: c_int) -> c_int {
    t & INTERVAL_PRECISION_MASK
}

/// `#define INTERVAL_RANGE(t) (((t) >> 16) & INTERVAL_RANGE_MASK)`
///
/// The expression has type `int`; every caller passes an `int32` typmod.
/// `>>` of a negative int is an arithmetic shift in the compiled C and in
/// Rust alike.
#[inline(always)]
pub const fn INTERVAL_RANGE(t: c_int) -> c_int {
    (t >> 16) & INTERVAL_RANGE_MASK
}

/// Helper for simple subtraction between two timestamps
///
/// ```c
/// static inline uint64
/// TimestampDifferenceMicroseconds(TimestampTz start_time,
///                                 TimestampTz stop_time)
/// {
///     if (start_time >= stop_time)
///         return 0;
///     return (uint64) stop_time - start_time;
/// }
/// ```
///
/// `(uint64) stop_time - start_time` is computed in uint64: start_time is
/// converted, and the subtraction wraps.
#[inline(always)]
pub fn TimestampDifferenceMicroseconds(start_time: TimestampTz, stop_time: TimestampTz) -> uint64 {
    if start_time >= stop_time {
        return 0;
    }
    (stop_time as uint64).wrapping_sub(start_time as uint64)
}

/* added by e34 */

/// `#define TimestampTzPlusSeconds(tz,s) ((tz) + ((s) * (int64) 1000000))`
///
/// The product and the sum are computed in int64, to which the caller
/// converts `s` (an `int` in every use so far).  The backend is built with
/// -fwrapv, so both wrap.
#[inline(always)]
pub fn TimestampTzPlusSeconds(tz: TimestampTz, s: int64) -> TimestampTz {
    tz.wrapping_add(s.wrapping_mul(1000000 as int64))
}
