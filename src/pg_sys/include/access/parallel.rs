//! Twins of the macros in src/include/access/parallel.h.

use crate::*;

/// `#define IsParallelWorker() (ParallelWorkerNumber >= 0)`
#[inline(always)]
pub unsafe fn IsParallelWorker() -> bool {
    ParallelWorkerNumber >= 0
}
