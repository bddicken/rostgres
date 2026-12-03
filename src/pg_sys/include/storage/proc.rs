//! Twins of the macros in src/include/storage/proc.h.

use crate::*;

/// Accessors for getting PGPROC given a ProcNumber and vice versa.
///
/// `#define GetPGProcByNumber(n) (&ProcGlobal->allProcs[(n)])`
///
/// The C indexes with whatever integer it is given; callers pass a
/// ProcNumber, which is an int.
#[inline(always)]
pub unsafe fn GetPGProcByNumber(n: ProcNumber) -> *mut PGPROC {
    (*ProcGlobal).allProcs.offset(n as isize)
}

/// Accessors for getting PGPROC given a ProcNumber and vice versa.
///
/// `#define GetNumberFromPGProc(proc) ((proc) - &ProcGlobal->allProcs[0])`
///
/// The difference of two pointers is a ptrdiff_t.  The caller converts it to
/// a ProcNumber, as the C does on assignment.
#[inline(always)]
pub unsafe fn GetNumberFromPGProc(proc: *const PGPROC) -> isize {
    proc.offset_from((*ProcGlobal).allProcs)
}

/// ```c
/// #define FastPathLockSlotsPerBackend() \
///     (FP_LOCK_SLOTS_PER_GROUP * FastPathLockGroupsPerBackend)
/// ```
///
/// An int.  FastPathLockGroupsPerBackend is at most
/// FP_LOCK_GROUPS_PER_BACKEND_MAX (1024); the product wraps as -fwrapv
/// would make it.
#[inline(always)]
pub unsafe fn FastPathLockSlotsPerBackend() -> core::ffi::c_int {
    FP_LOCK_SLOTS_PER_GROUP.wrapping_mul(FastPathLockGroupsPerBackend)
}

/// ```c
/// #define FIRST_PREPARED_XACT_PROC_NUMBER (MaxBackends + NUM_AUXILIARY_PROCS)
/// ```
///
/// A function, since the macro reads a variable each time it is used; the
/// sum is an int.
#[inline(always)]
pub unsafe fn FIRST_PREPARED_XACT_PROC_NUMBER() -> core::ffi::c_int {
    MaxBackends.wrapping_add(NUM_AUXILIARY_PROCS)
}
