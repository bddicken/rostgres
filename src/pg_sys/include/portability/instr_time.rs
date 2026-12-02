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

/// `#define INSTR_TIME_GET_DOUBLE(t) ((double) INSTR_TIME_GET_NANOSEC(t) / NS_PER_S)`
///
/// The int64 divisor is converted to double by the usual arithmetic
/// conversions.
#[inline(always)]
pub unsafe fn INSTR_TIME_GET_DOUBLE(t: instr_time) -> f64 {
    INSTR_TIME_GET_NANOSEC(t) as f64 / NS_PER_S as f64
}

/// `#define INSTR_TIME_GET_MILLISEC(t) ((double) INSTR_TIME_GET_NANOSEC(t) / NS_PER_MS)`
///
/// The int64 divisor is converted to double by the usual arithmetic
/// conversions.
#[inline(always)]
pub unsafe fn INSTR_TIME_GET_MILLISEC(t: instr_time) -> f64 {
    INSTR_TIME_GET_NANOSEC(t) as f64 / NS_PER_MS as f64
}

/*
 * PG_INSTR_SYSTEM_CLOCK:
 *
 * #if defined(__darwin__) && defined(CLOCK_MONOTONIC_RAW)
 * #define PG_INSTR_SYSTEM_CLOCK    CLOCK_MONOTONIC_RAW
 * #elif defined(CLOCK_MONOTONIC)
 * #define PG_INSTR_SYSTEM_CLOCK    CLOCK_MONOTONIC
 * #else
 * #define PG_INSTR_SYSTEM_CLOCK    CLOCK_REALTIME
 * #endif
 *
 * Every POSIX platform Postgres supports defines CLOCK_MONOTONIC.  The
 * constants are in libc.rs, one per platform; a platform without them
 * fails to compile here.
 */
#[cfg(target_vendor = "apple")]
const PG_INSTR_SYSTEM_CLOCK: crate::libc::clockid_t = crate::libc::CLOCK_MONOTONIC_RAW;
#[cfg(all(not(target_vendor = "apple"), not(windows)))]
const PG_INSTR_SYSTEM_CLOCK: crate::libc::clockid_t = crate::libc::CLOCK_MONOTONIC;

/// ```c
/// static inline instr_time
/// pg_get_ticks_system(void)
/// {
///     instr_time  now;
///     struct timespec tmp;
///
///     Assert(timing_initialized);
///
///     clock_gettime(PG_INSTR_SYSTEM_CLOCK, &tmp);
///     now.ticks = tmp.tv_sec * NS_PER_S + tmp.tv_nsec;
///
///     return now;
/// }
/// ```
///
/// The non-WIN32 definition.  tv_sec (time_t), NS_PER_S and tv_nsec (long)
/// are all 64-bit, so the arithmetic is in int64, and wraps (-fwrapv).
#[cfg(not(windows))]
#[inline(always)]
pub unsafe fn pg_get_ticks_system() -> instr_time {
    let mut now = core::mem::MaybeUninit::<instr_time>::uninit();
    let mut tmp = core::mem::MaybeUninit::<crate::libc::timespec>::uninit();

    Assert!(timing_initialized);

    crate::libc::clock_gettime(PG_INSTR_SYSTEM_CLOCK, tmp.as_mut_ptr());
    (*now.as_mut_ptr()).ticks = ((*tmp.as_ptr()).tv_sec as int64)
        .wrapping_mul(NS_PER_S)
        .wrapping_add((*tmp.as_ptr()).tv_nsec as int64);

    now.assume_init()
}

/// ```c
/// static inline int64
/// pg_rdtscp(void)
/// {
///     uint32      unused;
///
///     return __builtin_ia32_rdtscp(&unused);
/// }
/// ```
///
/// With PG_INSTR_TSC_CLOCK (x86-64), not _MSC_VER.  The builtin returns an
/// unsigned long long, converted to the int64 return type.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub unsafe fn pg_rdtscp() -> int64 {
    let mut unused: uint32 = 0;

    core::arch::x86_64::__rdtscp(&raw mut unused) as int64
}

/// ```c
/// static pg_always_inline instr_time
/// pg_get_ticks(void)
/// {
///     if (likely(timing_tsc_enabled))
///     {
///         instr_time  now;
///
///         now.ticks = pg_rdtscp();
///         return now;
///     }
///
///     return pg_get_ticks_system();
/// }
/// ```
///
/// With PG_INSTR_TSC_CLOCK (x86-64).  timing_tsc_enabled is a plain global
/// that a GUC assign hook changes: every call reads it.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub unsafe fn pg_get_ticks() -> instr_time {
    if likely(core::ptr::read(&raw const timing_tsc_enabled)) {
        let mut now = core::mem::MaybeUninit::<instr_time>::uninit();

        (*now.as_mut_ptr()).ticks = pg_rdtscp();
        return now.assume_init();
    }

    pg_get_ticks_system()
}

/// ```c
/// static pg_always_inline instr_time
/// pg_get_ticks(void)
/// {
///     return pg_get_ticks_system();
/// }
/// ```
///
/// Without PG_INSTR_TSC_CLOCK.
#[cfg(not(target_arch = "x86_64"))]
#[inline(always)]
pub unsafe fn pg_get_ticks() -> instr_time {
    pg_get_ticks_system()
}

/*
 * Common macros.  Those that assign to their first argument take its
 * address.
 */

/// `#define INSTR_TIME_IS_ZERO(t) ((t).ticks == 0)`
#[inline(always)]
pub fn INSTR_TIME_IS_ZERO(t: instr_time) -> bool {
    t.ticks == 0
}

/// `#define INSTR_TIME_SET_ZERO(t) ((t).ticks = 0)`
#[inline(always)]
pub unsafe fn INSTR_TIME_SET_ZERO(t: *mut instr_time) {
    (*t).ticks = 0;
}

/// `#define INSTR_TIME_SET_CURRENT(t) ((t) = pg_get_ticks())`
#[inline(always)]
pub unsafe fn INSTR_TIME_SET_CURRENT(t: *mut instr_time) {
    *t = pg_get_ticks();
}

/// `#define INSTR_TIME_ADD(x,y) ((x).ticks += (y).ticks)`
///
/// int64 arithmetic, which wraps (-fwrapv).
#[inline(always)]
pub unsafe fn INSTR_TIME_ADD(x: *mut instr_time, y: instr_time) {
    (*x).ticks = (*x).ticks.wrapping_add(y.ticks);
}

/// `#define INSTR_TIME_SUBTRACT(x,y) ((x).ticks -= (y).ticks)`
#[inline(always)]
pub unsafe fn INSTR_TIME_SUBTRACT(x: *mut instr_time, y: instr_time) {
    (*x).ticks = (*x).ticks.wrapping_sub(y.ticks);
}

/// `#define INSTR_TIME_GET_MICROSEC(t) (INSTR_TIME_GET_NANOSEC(t) / NS_PER_US)`
///
/// int64 division, truncating toward zero as in C.
#[inline(always)]
pub unsafe fn INSTR_TIME_GET_MICROSEC(t: instr_time) -> int64 {
    INSTR_TIME_GET_NANOSEC(t) / NS_PER_US
}

/// Returns the current timing clock source effectively in use, resolving
/// TIMING_CLOCK_SOURCE_AUTO to either TIMING_CLOCK_SOURCE_SYSTEM or
/// TIMING_CLOCK_SOURCE_TSC.
///
/// ```c
/// static inline TimingClockSourceType
/// pg_current_timing_clock_source(void)
/// {
/// #if PG_INSTR_TSC_CLOCK
///     if (timing_tsc_enabled)
///         return TIMING_CLOCK_SOURCE_TSC;
/// #endif
///     return TIMING_CLOCK_SOURCE_SYSTEM;
/// }
/// ```
///
/// With PG_INSTR_TSC_CLOCK (x86-64).
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub unsafe fn pg_current_timing_clock_source() -> TimingClockSourceType {
    if core::ptr::read(&raw const timing_tsc_enabled) {
        return TIMING_CLOCK_SOURCE_TSC;
    }
    TIMING_CLOCK_SOURCE_SYSTEM
}

/// ```c
/// static inline TimingClockSourceType
/// pg_current_timing_clock_source(void)
/// ```
///
/// Without PG_INSTR_TSC_CLOCK.
#[cfg(not(target_arch = "x86_64"))]
#[inline(always)]
pub unsafe fn pg_current_timing_clock_source() -> TimingClockSourceType {
    TIMING_CLOCK_SOURCE_SYSTEM
}

/// Helpers to abstract compiler differences for reading the x86 TSC.
///
/// ```c
/// static inline int64
/// pg_rdtsc(void)
/// {
/// #ifdef _MSC_VER
///     return __rdtsc();
/// #else
///     return __builtin_ia32_rdtsc();
/// #endif                          /* defined(_MSC_VER) */
/// }
/// ```
///
/// With PG_INSTR_TSC_CLOCK (x86-64), not _MSC_VER.  The builtin returns an
/// unsigned long long, converted to the int64 return type.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub unsafe fn pg_rdtsc() -> int64 {
    core::arch::x86_64::_rdtsc() as int64
}

/// ```c
/// static pg_always_inline instr_time
/// pg_get_ticks_fast(void)
/// {
///     if (likely(timing_tsc_enabled))
///     {
///         instr_time  now;
///
///         now.ticks = pg_rdtsc();
///         return now;
///     }
///
///     return pg_get_ticks_system();
/// }
/// ```
///
/// With PG_INSTR_TSC_CLOCK (x86-64).  timing_tsc_enabled is a plain global
/// that a GUC assign hook changes: every call reads it.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub unsafe fn pg_get_ticks_fast() -> instr_time {
    if likely(core::ptr::read(&raw const timing_tsc_enabled)) {
        let mut now = core::mem::MaybeUninit::<instr_time>::uninit();

        (*now.as_mut_ptr()).ticks = pg_rdtsc();
        return now.assume_init();
    }

    pg_get_ticks_system()
}

/// ```c
/// static pg_always_inline instr_time
/// pg_get_ticks_fast(void)
/// {
///     return pg_get_ticks_system();
/// }
/// ```
///
/// Without PG_INSTR_TSC_CLOCK.
#[cfg(not(target_arch = "x86_64"))]
#[inline(always)]
pub unsafe fn pg_get_ticks_fast() -> instr_time {
    pg_get_ticks_system()
}

/// `#define INSTR_TIME_SET_CURRENT_FAST(t) ((t) = pg_get_ticks_fast())`
#[inline(always)]
pub unsafe fn INSTR_TIME_SET_CURRENT_FAST(t: *mut instr_time) {
    *t = pg_get_ticks_fast();
}

/// `#define INSTR_TIME_ACCUM_DIFF(x,y,z) ((x).ticks += (y).ticks - (z).ticks)`
///
/// int64 arithmetic, which wraps (-fwrapv).
#[inline(always)]
pub unsafe fn INSTR_TIME_ACCUM_DIFF(x: *mut instr_time, y: instr_time, z: instr_time) {
    (*x).ticks = (*x).ticks.wrapping_add(y.ticks.wrapping_sub(z.ticks));
}
