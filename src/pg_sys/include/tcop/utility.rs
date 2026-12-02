//! Twins of the inline functions in src/include/tcop/utility.h.

use core::ffi::*;

use crate::*;

/// ```c
/// static inline const char *
/// CreateCommandName(Node *parsetree)
/// {
///     return GetCommandTagName(CreateCommandTag(parsetree));
/// }
/// ```
#[inline]
pub unsafe fn CreateCommandName(parsetree: *mut Node) -> *const c_char {
    GetCommandTagName(CreateCommandTag(parsetree))
}
