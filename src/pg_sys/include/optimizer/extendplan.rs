//! Twins of the inline functions in src/include/optimizer/extendplan.h.

use core::ffi::*;

use crate::*;

/// Get extension-specific state from a PlannerInfo.
///
/// ```c
/// static inline void *
/// GetPlannerInfoExtensionState(PlannerInfo *root, int extension_id)
/// {
///     Assert(extension_id >= 0);
///
///     if (extension_id >= root->extension_state_allocated)
///         return NULL;
///
///     return root->extension_state[extension_id];
/// }
/// ```
#[inline(always)]
pub unsafe fn GetPlannerInfoExtensionState(
    root: *mut PlannerInfo,
    extension_id: c_int,
) -> *mut c_void {
    Assert!(extension_id >= 0);

    if extension_id >= (*root).extension_state_allocated {
        return core::ptr::null_mut();
    }

    *(*root).extension_state.offset(extension_id as isize)
}
