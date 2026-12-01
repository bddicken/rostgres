//! Twins of the macros in src/include/storage/proc.h.

use crate::*;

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
