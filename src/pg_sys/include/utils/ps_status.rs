//! Twins of the inline functions in src/include/utils/ps_status.h.

use core::ffi::*;

use crate::*;

/// set_ps_display
///     inlined to allow strlen to be evaluated during compilation when
///     passing string constants.
///
/// ```c
/// static inline void
/// set_ps_display(const char *activity)
/// {
///     set_ps_display_with_len(activity, strlen(activity));
/// }
/// ```
#[inline(always)]
pub unsafe fn set_ps_display(activity: *const c_char) {
    set_ps_display_with_len(activity, crate::libc::strlen(activity));
}
