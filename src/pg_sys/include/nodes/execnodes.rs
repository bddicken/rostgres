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

/// Macros for inline access to certain instrumentation counters
///
/// ```c
/// #define InstrCountFiltered1(node, delta) \
///     do { \
///         if (((PlanState *)(node))->instrument) \
///             ((PlanState *)(node))->instrument->nfiltered1 += (delta); \
///     } while(0)
/// ```
///
/// nfiltered1 is a double; the caller writes the conversion of delta to it.
#[inline(always)]
pub unsafe fn InstrCountFiltered1<T>(node: *const T, delta: f64) {
    if !(*(node as *const PlanState)).instrument.is_null() {
        (*(*(node as *const PlanState)).instrument).nfiltered1 += delta;
    }
}

/// ```c
/// #define InstrCountFiltered2(node, delta) \
///     do { \
///         if (((PlanState *)(node))->instrument) \
///             ((PlanState *)(node))->instrument->nfiltered2 += (delta); \
///     } while(0)
/// ```
///
/// nfiltered2 is a double; the int delta is converted to double.
#[inline(always)]
pub unsafe fn InstrCountFiltered2<T>(node: *const T, delta: f64) {
    if !(*(node as *const PlanState)).instrument.is_null() {
        (*(*(node as *const PlanState)).instrument).nfiltered2 += delta;
    }
}
