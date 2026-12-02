//! Twins of the macros in src/include/nodes/execnodes.h.

use crate::*;

/// Use InitTupleHashIterator/TermTupleHashIterator for a read/write scan.
/// Use ResetTupleHashIterator if the table can be frozen (in this case no
/// explicit scan termination is needed).
///
/// ```c
/// #define InitTupleHashIterator(htable, iter) \
///     tuplehash_start_iterate(htable->hashtab, iter)
/// ```
#[inline(always)]
pub unsafe fn InitTupleHashIterator(htable: TupleHashTable, iter: *mut TupleHashIterator) {
    tuplehash_start_iterate((*htable).hashtab, iter)
}

/// ```c
/// #define TermTupleHashIterator(iter) \
///     ((void) 0)
/// ```
///
/// The C does not use its argument; the twin's is named `_iter` so that the
/// compiler does not warn about it.
#[inline(always)]
pub fn TermTupleHashIterator(_iter: *mut TupleHashIterator) {}

/// ```c
/// #define ScanTupleHashTable(htable, iter) \
///     tuplehash_iterate(htable->hashtab, iter)
/// ```
#[inline(always)]
pub unsafe fn ScanTupleHashTable(
    htable: TupleHashTable,
    iter: *mut TupleHashIterator,
) -> TupleHashEntry {
    tuplehash_iterate((*htable).hashtab, iter)
}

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

/// ```c
/// #define ResetTupleHashIterator(htable, iter) \
///     InitTupleHashIterator(htable, iter)
/// ```
#[inline(always)]
pub unsafe fn ResetTupleHashIterator(htable: TupleHashTable, iter: *mut TupleHashIterator) {
    InitTupleHashIterator(htable, iter)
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

/// Macros for inline access to certain instrumentation counters
///
/// ```c
/// #define InstrCountTuples2(node, delta) \
///     do { \
///         if (((PlanState *)(node))->instrument) \
///             ((PlanState *)(node))->instrument->ntuples2 += (delta); \
///     } while (0)
/// ```
///
/// ntuples2 is a double; the caller writes the conversion of delta to it.
#[inline(always)]
pub unsafe fn InstrCountTuples2<T>(node: *const T, delta: f64) {
    if !(*(node as *const PlanState)).instrument.is_null() {
        (*(*(node as *const PlanState)).instrument).ntuples2 += delta;
    }
}
