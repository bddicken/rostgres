//! Twins of the inline functions in src/include/optimizer/geqo.h.

use crate::*;

/// Private state for a GEQO run --- accessible via GetGeqoPrivateData
///
/// ```c
/// static inline GeqoPrivateData *
/// GetGeqoPrivateData(PlannerInfo *root)
/// {
///     /* headers must be C++-compliant, so the cast is required here */
///     return (GeqoPrivateData *)
///         GetPlannerInfoExtensionState(root, Geqo_planner_extension_id);
/// }
/// ```
#[inline(always)]
pub unsafe fn GetGeqoPrivateData(root: *mut PlannerInfo) -> *mut GeqoPrivateData {
    /* headers must be C++-compliant, so the cast is required here */
    GetPlannerInfoExtensionState(root, Geqo_planner_extension_id) as *mut GeqoPrivateData
}
