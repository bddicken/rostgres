//! Twins of the macros in src/include/utils/backend_status.h.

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
