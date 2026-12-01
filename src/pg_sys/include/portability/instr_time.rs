//! Twins of the macros and inline functions in
//! src/include/portability/instr_time.h.

use crate::*;

/*
 * Each is an int64, which bindgen would make an i32.
 */

/// `#define NS_PER_S INT64CONST(1000000000)`
pub const NS_PER_S: int64 = 1000000000;
/// `#define NS_PER_MS INT64CONST(1000000)`
pub const NS_PER_MS: int64 = 1000000;
/// `#define NS_PER_US INT64CONST(1000)`
pub const NS_PER_US: int64 = 1000;

/*
 * PG_INSTR_TICKS_TO_NS is 1 on x86-64 (`defined(__x86_64__) ||
 * defined(_M_X64)`) and on Windows, 0 elsewhere.  It is chosen by the
 * compiler's target, not by pg_config.h, so the twin chooses with
 * cfg(target_arch) and cfg(windows).
 */

/// ```c
/// static inline int64
/// pg_ticks_to_ns(int64 ticks)
/// ```
///
/// With PG_INSTR_TICKS_TO_NS.  ticks_per_ns_scaled is a uint64, so each
/// product with it, and the sum `ns += ...`, is computed in uint64 and
/// converted back to int64 on assignment.
#[cfg(any(target_arch = "x86_64", windows))]
#[inline(always)]
pub unsafe fn pg_ticks_to_ns(mut ticks: int64) -> int64 {
    let mut ns: int64 = 0;

    Assert!(timing_initialized);

    /*
     * Avoid doing work if we don't use scaled ticks, e.g. system clock on
     * Unix (in that case ticks is counted in nanoseconds)
     */
    if ticks_per_ns_scaled == 0 {
        return ticks;
    }

    /*
     * Would multiplication overflow? If so perform computation in two parts.
     */
    if ticks > max_ticks_no_overflow as int64 {
        /*
         * To avoid overflow, first scale total ticks down by the fixed
         * factor, and *afterwards* multiply them by the frequency-based scale
         * factor.
         *
         * The remaining ticks can follow the regular formula, since they
         * won't overflow.
         */
        let count: int64 = ticks >> TICKS_TO_NS_SHIFT;

        ns = (count as uint64).wrapping_mul(ticks_per_ns_scaled) as int64;
        ticks = ticks.wrapping_sub(count << TICKS_TO_NS_SHIFT);
    }

    ns = (ns as uint64)
        .wrapping_add((ticks as uint64).wrapping_mul(ticks_per_ns_scaled) >> TICKS_TO_NS_SHIFT)
        as int64;

    ns
}

/// ```c
/// static inline int64
/// pg_ticks_to_ns(int64 ticks)
/// ```
///
/// Without PG_INSTR_TICKS_TO_NS: ticks are nanoseconds.
#[cfg(not(any(target_arch = "x86_64", windows)))]
#[inline(always)]
pub unsafe fn pg_ticks_to_ns(ticks: int64) -> int64 {
    Assert!(timing_initialized);

    ticks
}

/// `#define INSTR_TIME_GET_NANOSEC(t) (pg_ticks_to_ns((t).ticks))`
#[inline(always)]
pub unsafe fn INSTR_TIME_GET_NANOSEC(t: instr_time) -> int64 {
    pg_ticks_to_ns(t.ticks)
}

/// `#define INSTR_TIME_GET_MILLISEC(t) ((double) INSTR_TIME_GET_NANOSEC(t) / NS_PER_MS)`
///
/// The int64 divisor is converted to double by the usual arithmetic
/// conversions.
#[inline(always)]
pub unsafe fn INSTR_TIME_GET_MILLISEC(t: instr_time) -> f64 {
    INSTR_TIME_GET_NANOSEC(t) as f64 / NS_PER_MS as f64
}
