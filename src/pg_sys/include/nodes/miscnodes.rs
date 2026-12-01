//! Twins of the macros in src/include/nodes/miscnodes.h.

use crate::*;

/// Often-useful macro for checking if a soft error was reported.
///
/// ```c
/// #define SOFT_ERROR_OCCURRED(escontext) \
///     ((escontext) != NULL && IsA(escontext, ErrorSaveContext) && \
///      ((ErrorSaveContext *) (escontext))->error_occurred)
/// ```
#[inline(always)]
pub unsafe fn SOFT_ERROR_OCCURRED<T>(escontext: *const T) -> bool {
    !escontext.is_null()
        && IsA(escontext, T_ErrorSaveContext)
        && (*(escontext as *const ErrorSaveContext)).error_occurred
}
