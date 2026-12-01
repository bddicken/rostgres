//! Twins of the macros in src/include/miscadmin.h.

use core::ptr::read_volatile;

use crate::{InterruptPending, ProcessInterrupts, unlikely};

/// Test whether an interrupt is pending
///
/// ```c
/// #define INTERRUPTS_PENDING_CONDITION() \
///     (unlikely(InterruptPending))
/// ```
///
/// InterruptPending is `volatile sig_atomic_t`: it is set by signal
/// handlers, so every evaluation is a fresh load from memory.
///
/// Only the non-WIN32 definition has a twin.  The WIN32 one dispatches
/// queued signals first.
#[cfg(not(windows))]
#[inline(always)]
pub unsafe fn INTERRUPTS_PENDING_CONDITION() -> bool {
    unlikely(read_volatile(&raw const InterruptPending) != 0)
}

/// Service interrupt, if one is pending and it's safe to service it now
///
/// ```c
/// #define CHECK_FOR_INTERRUPTS() \
/// do { \
///     if (INTERRUPTS_PENDING_CONDITION()) \
///         ProcessInterrupts(); \
/// } while(0)
/// ```
///
/// ProcessInterrupts() can leave by longjmp, like ereport(ERROR).
#[inline(always)]
pub unsafe fn CHECK_FOR_INTERRUPTS() {
    if INTERRUPTS_PENDING_CONDITION() {
        ProcessInterrupts();
    }
}

/// `#define IsBootstrapProcessingMode() (Mode == BootstrapProcessing)`
///
/// Mode is a plain global: every evaluation reads it.
#[inline(always)]
pub unsafe fn IsBootstrapProcessingMode() -> bool {
    core::ptr::read(&raw const crate::Mode) == crate::BootstrapProcessing
}
