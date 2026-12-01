//! Twins of the macros in src/include/access/visibilitymap.h.

use core::ffi::*;

use crate::*;

/// ```c
/// #define VM_ALL_VISIBLE(r, b, v) \
///     ((visibilitymap_get_status((r), (b), (v)) & VISIBILITYMAP_ALL_VISIBLE) != 0)
/// ```
///
/// The uint8 status is promoted to int for the `&`; the macro constant is an
/// int.
#[inline(always)]
pub unsafe fn VM_ALL_VISIBLE(r: Relation, b: BlockNumber, v: *mut Buffer) -> bool {
    (visibilitymap_get_status(r, b, v) as c_int & VISIBILITYMAP_ALL_VISIBLE) != 0
}
