//! Twins of the macros in src/include/nodes/primnodes.h.

use core::ffi::*;

/// `#define IS_SPECIAL_VARNO(varno) ((int) (varno) < 0)`
///
/// The C macro casts any integer to int.  The twin takes the int; a Var's
/// varno is one already.
#[inline(always)]
pub fn IS_SPECIAL_VARNO(varno: c_int) -> bool {
    varno < 0
}
