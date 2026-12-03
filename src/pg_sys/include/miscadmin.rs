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

/// Is ProcessInterrupts() guaranteed to clear InterruptPending?
///
/// ```c
/// #define INTERRUPTS_CAN_BE_PROCESSED() \
///     (InterruptHoldoffCount == 0 && CritSectionCount == 0 && \
///      QueryCancelHoldoffCount == 0)
/// ```
///
/// The three counters are `volatile uint32`: each is a fresh load.
#[inline(always)]
pub unsafe fn INTERRUPTS_CAN_BE_PROCESSED() -> bool {
    read_volatile(&raw const crate::InterruptHoldoffCount) == 0
        && read_volatile(&raw const crate::CritSectionCount) == 0
        && read_volatile(&raw const crate::QueryCancelHoldoffCount) == 0
}

/// `#define IsBootstrapProcessingMode() (Mode == BootstrapProcessing)`
///
/// Mode is a plain global: every evaluation reads it.
#[inline(always)]
pub unsafe fn IsBootstrapProcessingMode() -> bool {
    core::ptr::read(&raw const crate::Mode) == crate::BootstrapProcessing
}

/// `#define GetProcessingMode() Mode`
///
/// Mode is a plain global: every evaluation reads it.
#[inline(always)]
pub unsafe fn GetProcessingMode() -> crate::ProcessingMode {
    core::ptr::read(&raw const crate::Mode)
}

/// ```c
/// #define SetProcessingMode(mode) \
///     do { \
///         Assert((mode) == BootstrapProcessing || \
///                   (mode) == InitProcessing || \
///                   (mode) == NormalProcessing); \
///         Mode = (mode); \
///     } while(0)
/// ```
#[inline(always)]
pub unsafe fn SetProcessingMode(mode: crate::ProcessingMode) {
    crate::Assert!(
        mode == crate::BootstrapProcessing
            || mode == crate::InitProcessing
            || mode == crate::NormalProcessing
    );
    core::ptr::write(&raw mut crate::Mode, mode);
}

/// `#define IsNormalProcessingMode() (Mode == NormalProcessing)`
///
/// Mode is a plain global: every evaluation reads it.
#[inline(always)]
pub unsafe fn IsNormalProcessingMode() -> bool {
    core::ptr::read(&raw const crate::Mode) == crate::NormalProcessing
}

/// `#define HOLD_INTERRUPTS()  (InterruptHoldoffCount++)`
///
/// InterruptHoldoffCount is `volatile uint32`: one volatile load and one
/// volatile store, and the unsigned increment wraps, as in C.
#[inline(always)]
pub unsafe fn HOLD_INTERRUPTS() {
    let p = &raw mut crate::InterruptHoldoffCount;
    core::ptr::write_volatile(p, read_volatile(p).wrapping_add(1));
}

/// ```c
/// #define RESUME_INTERRUPTS() \
/// do { \
///     Assert(InterruptHoldoffCount > 0); \
///     InterruptHoldoffCount--; \
/// } while(0)
/// ```
#[inline(always)]
pub unsafe fn RESUME_INTERRUPTS() {
    let p = &raw mut crate::InterruptHoldoffCount;
    crate::Assert!(read_volatile(p) > 0);
    core::ptr::write_volatile(p, read_volatile(p).wrapping_sub(1));
}

/// `#define HOLD_CANCEL_INTERRUPTS()  (QueryCancelHoldoffCount++)`
///
/// QueryCancelHoldoffCount is `volatile uint32`: one volatile load and one
/// volatile store, and the unsigned increment wraps, as in C.
#[inline(always)]
pub unsafe fn HOLD_CANCEL_INTERRUPTS() {
    let p = &raw mut crate::QueryCancelHoldoffCount;
    core::ptr::write_volatile(p, read_volatile(p).wrapping_add(1));
}

/// ```c
/// #define RESUME_CANCEL_INTERRUPTS() \
/// do { \
///     Assert(QueryCancelHoldoffCount > 0); \
///     QueryCancelHoldoffCount--; \
/// } while(0)
/// ```
#[inline(always)]
pub unsafe fn RESUME_CANCEL_INTERRUPTS() {
    let p = &raw mut crate::QueryCancelHoldoffCount;
    crate::Assert!(read_volatile(p) > 0);
    core::ptr::write_volatile(p, read_volatile(p).wrapping_sub(1));
}

/// `#define AmRegularBackendProcess() (MyBackendType == B_BACKEND)`
#[inline(always)]
pub unsafe fn AmRegularBackendProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_BACKEND
}

/// `#define AmAutoVacuumLauncherProcess() (MyBackendType == B_AUTOVAC_LAUNCHER)`
#[inline(always)]
pub unsafe fn AmAutoVacuumLauncherProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_AUTOVAC_LAUNCHER
}

/// `#define AmAutoVacuumWorkerProcess() (MyBackendType == B_AUTOVAC_WORKER)`
#[inline(always)]
pub unsafe fn AmAutoVacuumWorkerProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_AUTOVAC_WORKER
}

/// `#define AmBackgroundWorkerProcess() (MyBackendType == B_BG_WORKER)`
#[inline(always)]
pub unsafe fn AmBackgroundWorkerProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_BG_WORKER
}

/// `#define AmWalSenderProcess() (MyBackendType == B_WAL_SENDER)`
#[inline(always)]
pub unsafe fn AmWalSenderProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_WAL_SENDER
}

/// `#define AmLogicalSlotSyncWorkerProcess() (MyBackendType == B_SLOTSYNC_WORKER)`
#[inline(always)]
pub unsafe fn AmLogicalSlotSyncWorkerProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_SLOTSYNC_WORKER
}

/// ```c
/// #define AmSpecialWorkerProcess() \
///     (AmAutoVacuumLauncherProcess() || \
///      AmLogicalSlotSyncWorkerProcess())
/// ```
#[inline(always)]
pub unsafe fn AmSpecialWorkerProcess() -> bool {
    AmAutoVacuumLauncherProcess() || AmLogicalSlotSyncWorkerProcess()
}

/// `#define AmCheckpointerProcess() (MyBackendType == B_CHECKPOINTER)`
#[inline(always)]
pub unsafe fn AmCheckpointerProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_CHECKPOINTER
}

/// `#define AmStartupProcess() (MyBackendType == B_STARTUP)`
#[inline(always)]
pub unsafe fn AmStartupProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_STARTUP
}

/// `#define AmWalReceiverProcess() (MyBackendType == B_WAL_RECEIVER)`
#[inline(always)]
pub unsafe fn AmWalReceiverProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_WAL_RECEIVER
}

/// `#define AmIoWorkerProcess() (MyBackendType == B_IO_WORKER)`
#[inline(always)]
pub unsafe fn AmIoWorkerProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_IO_WORKER
}

/// `#define START_CRIT_SECTION()  (CritSectionCount++)`
///
/// CritSectionCount is `volatile uint32`: one load and one store.
#[inline(always)]
pub unsafe fn START_CRIT_SECTION() {
    core::ptr::write_volatile(
        &raw mut crate::CritSectionCount,
        core::ptr::read_volatile(&raw const crate::CritSectionCount).wrapping_add(1),
    );
}

/// ```c
/// #define END_CRIT_SECTION() \
/// do { \
///     Assert(CritSectionCount > 0); \
///     CritSectionCount--; \
/// } while(0)
/// ```
#[inline(always)]
pub unsafe fn END_CRIT_SECTION() {
    crate::Assert!(core::ptr::read_volatile(&raw const crate::CritSectionCount) > 0);
    core::ptr::write_volatile(
        &raw mut crate::CritSectionCount,
        core::ptr::read_volatile(&raw const crate::CritSectionCount).wrapping_sub(1),
    );
}

/// ```c
/// #define IsExternalConnectionBackend(backend_type) \
///     (backend_type == B_BACKEND || backend_type == B_WAL_SENDER)
/// ```
///
/// The C expression is an int used as a truth value; the twin gives the
/// truth value, as the twins of the other test macros here do.
#[inline(always)]
pub fn IsExternalConnectionBackend(backend_type: crate::BackendType) -> bool {
    backend_type == crate::B_BACKEND || backend_type == crate::B_WAL_SENDER
}

/// `#define IsInitProcessingMode() (Mode == InitProcessing)`
///
/// Mode is a plain global: every evaluation reads it.
#[inline(always)]
pub unsafe fn IsInitProcessingMode() -> bool {
    core::ptr::read(&raw const crate::Mode) == crate::InitProcessing
}

/// `#define AmWalSummarizerProcess() (MyBackendType == B_WAL_SUMMARIZER)`
#[inline(always)]
pub unsafe fn AmWalSummarizerProcess() -> bool {
    core::ptr::read(&raw const crate::MyBackendType) == crate::B_WAL_SUMMARIZER
}
