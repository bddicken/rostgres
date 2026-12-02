//! Twins of the macros in src/include/utils/backend_status.h.

use core::ffi::*;
use core::ptr::{read_volatile, write_volatile};

use crate::*;

/// ```c
/// #define PGSTAT_BEGIN_WRITE_ACTIVITY(beentry) \
///     do { \
///         START_CRIT_SECTION(); \
///         (beentry)->st_changecount++; \
///         pg_write_barrier(); \
///     } while (0)
/// ```
///
/// The C applies it to a `volatile PgBackendStatus *`, so the increment is
/// a volatile load and a volatile store.  The twin takes the pointer
/// without the qualifier and makes both accesses volatile.
#[inline(always)]
pub unsafe fn PGSTAT_BEGIN_WRITE_ACTIVITY(beentry: *mut PgBackendStatus) {
    START_CRIT_SECTION();
    let cc = &raw mut (*beentry).st_changecount;
    write_volatile(cc, read_volatile(cc).wrapping_add(1));
    pg_write_barrier();
}

/// ```c
/// #define PGSTAT_END_WRITE_ACTIVITY(beentry) \
///     do { \
///         pg_write_barrier(); \
///         (beentry)->st_changecount++; \
///         Assert(((beentry)->st_changecount & 1) == 0); \
///         END_CRIT_SECTION(); \
///     } while (0)
/// ```
///
/// st_changecount is an int; `++` on it wraps (-fwrapv).
#[inline(always)]
pub unsafe fn PGSTAT_END_WRITE_ACTIVITY(beentry: *mut PgBackendStatus) {
    pg_write_barrier();
    let cc = &raw mut (*beentry).st_changecount;
    write_volatile(cc, read_volatile(cc).wrapping_add(1));
    Assert!((read_volatile(cc) & 1) == 0);
    END_CRIT_SECTION();
}

/// ```c
/// #define pgstat_begin_read_activity(beentry, before_changecount) \
///     do { \
///         (before_changecount) = (beentry)->st_changecount; \
///         pg_read_barrier(); \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn pgstat_begin_read_activity(
    beentry: *mut PgBackendStatus,
    before_changecount: *mut c_int,
) {
    *before_changecount = read_volatile(&raw const (*beentry).st_changecount);
    pg_read_barrier();
}

/// ```c
/// #define pgstat_end_read_activity(beentry, after_changecount) \
///     do { \
///         pg_read_barrier(); \
///         (after_changecount) = (beentry)->st_changecount; \
///     } while (0)
/// ```
#[inline(always)]
pub unsafe fn pgstat_end_read_activity(
    beentry: *mut PgBackendStatus,
    after_changecount: *mut c_int,
) {
    pg_read_barrier();
    *after_changecount = read_volatile(&raw const (*beentry).st_changecount);
}

/// ```c
/// #define pgstat_read_activity_complete(before_changecount, after_changecount) \
///     ((before_changecount) == (after_changecount) && \
///      ((before_changecount) & 1) == 0)
/// ```
#[inline(always)]
pub fn pgstat_read_activity_complete(before_changecount: c_int, after_changecount: c_int) -> bool {
    (before_changecount) == (after_changecount) && ((before_changecount) & 1) == 0
}
