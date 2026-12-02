//! Twins of the macros in src/include/nodes/plannodes.h.

use crate::*;

/// `#define innerPlan(node) (((Plan *)(node))->righttree)`
///
/// Generic where the C casts its argument to `Plan *`.  The twin is the
/// macro read as a value.
#[inline(always)]
pub unsafe fn innerPlan<T>(node: *const T) -> *mut Plan {
    (*(node as *const Plan)).righttree
}

/// `#define outerPlan(node) (((Plan *)(node))->lefttree)`
///
/// Generic where the C casts its argument to `Plan *`.  The twin is the
/// macro read as a value.
#[inline(always)]
pub unsafe fn outerPlan<T>(node: *const T) -> *mut Plan {
    (*(node as *const Plan)).lefttree
}
