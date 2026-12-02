//! Twins of the macros in src/include/nodes/execnodes.h.

use crate::*;

/// `#define innerPlanState(node) (((PlanState *)(node))->righttree)`
#[inline(always)]
pub unsafe fn innerPlanState<T>(node: *const T) -> *mut PlanState {
    (*(node as *const PlanState)).righttree
}

/// `#define outerPlanState(node) (((PlanState *)(node))->lefttree)`
#[inline(always)]
pub unsafe fn outerPlanState<T>(node: *const T) -> *mut PlanState {
    (*(node as *const PlanState)).lefttree
}
