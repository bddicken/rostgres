//! Twins of the macros in src/include/optimizer/tlist.h.

use crate::*;

/// Convenience macro to get a PathTarget with valid cost/width fields
///
/// ```c
/// #define create_pathtarget(root, tlist) \
///     set_pathtarget_cost_width(root, make_pathtarget_from_tlist(tlist))
/// ```
#[inline(always)]
pub unsafe fn create_pathtarget(root: *mut PlannerInfo, tlist: *mut List) -> *mut PathTarget {
    set_pathtarget_cost_width(root, make_pathtarget_from_tlist(tlist))
}
