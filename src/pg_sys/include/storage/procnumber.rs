//! Twins of the macros in src/include/storage/procnumber.h.

use core::ffi::*;

use crate::*;

/// `#define MAX_BACKENDS ((1U << MAX_BACKENDS_BITS)-1)`
///
/// An unsigned int: `1U` makes the shift and the subtraction unsigned.
pub const MAX_BACKENDS: c_uint = (1u32 << MAX_BACKENDS_BITS) - 1;

/// The ProcNumber to use for our session's temp relations is normally our own,
/// but parallel workers should use their leader's proc number.
///
/// ```c
/// #define ProcNumberForTempRelations() \
///     (ParallelLeaderProcNumber == INVALID_PROC_NUMBER ? MyProcNumber : ParallelLeaderProcNumber)
/// ```
///
/// INVALID_PROC_NUMBER is `(-1)`, an int, as ProcNumber is.
#[inline(always)]
pub unsafe fn ProcNumberForTempRelations() -> ProcNumber {
    if ParallelLeaderProcNumber == INVALID_PROC_NUMBER {
        MyProcNumber
    } else {
        ParallelLeaderProcNumber
    }
}
