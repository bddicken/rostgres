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
