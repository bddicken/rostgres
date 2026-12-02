//! Twins of the macros and inline functions in src/include/storage/pmsignal.h.

use crate::*;

/// Check whether the postmaster is alive.
///
/// ```c
/// #ifdef USE_POSTMASTER_DEATH_SIGNAL
/// extern PGDLLIMPORT volatile sig_atomic_t postmaster_possibly_dead;
///
/// static inline bool
/// PostmasterIsAlive(void)
/// {
///     if (likely(!postmaster_possibly_dead))
///         return true;
///     return PostmasterIsAliveInternal();
/// }
/// #else
/// #define PostmasterIsAlive() PostmasterIsAliveInternal()
/// #endif
/// ```
///
/// The header defines USE_POSTMASTER_DEATH_SIGNAL from the system headers
/// it includes (prctl.h's PR_SET_PDEATHSIG on Linux, procctl.h's
/// PROC_PDEATHSIG_CTL on FreeBSD); manual_cfgs.h reports it (MANUAL_CFGS in
/// build.rs).  postmaster_possibly_dead is set by a signal handler: each
/// evaluation is a fresh load.
#[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
#[inline(always)]
pub unsafe fn PostmasterIsAlive() -> bool {
    if likely(core::ptr::read_volatile(&raw const postmaster_possibly_dead) == 0) {
        return true;
    }
    PostmasterIsAliveInternal()
}

/// `#define PostmasterIsAlive() PostmasterIsAliveInternal()`, without
/// USE_POSTMASTER_DEATH_SIGNAL (see the other definition).
#[cfg(not(USE_POSTMASTER_DEATH_SIGNAL))]
#[inline(always)]
pub unsafe fn PostmasterIsAlive() -> bool {
    PostmasterIsAliveInternal()
}
