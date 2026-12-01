//! Twins of the macros in src/include/nodes/pathnodes.h.

use core::ffi::*;

use crate::*;

/// In places where it's known that simple_rte_array[] must have been prepared
/// already, we just index into it to fetch RTEs.  In code that might be
/// executed before or after entering query_planner(), use this macro.
///
/// ```c
/// #define planner_rt_fetch(rti, root) \
///     ((root)->simple_rte_array ? (root)->simple_rte_array[rti] : \
///      rt_fetch(rti, (root)->parse->rtable))
/// ```
///
/// The twin takes rti as an Index (unsigned int), the type of
/// RelOptInfo.relid and of the other range-table indexes it is used with.
/// rt_fetch's `(rangetable_index)-1` is then computed in unsigned int and
/// converted to int by list_nth's parameter, which is what the twin of
/// rt_fetch (for an int index) cannot express; it is written out here.
#[inline(always)]
pub unsafe fn planner_rt_fetch(rti: Index, root: *mut PlannerInfo) -> *mut RangeTblEntry {
    if !(*root).simple_rte_array.is_null() {
        *(*root).simple_rte_array.add(rti as usize)
    } else {
        /* rt_fetch(rti, (root)->parse->rtable) */
        list_nth((*(*root).parse).rtable, rti.wrapping_sub(1) as c_int) as *mut RangeTblEntry
    }
}

/// Is the given relation a simple relation i.e a base or "other" member
/// relation?
///
/// ```c
/// #define IS_SIMPLE_REL(rel) \
///     ((rel)->reloptkind == RELOPT_BASEREL || \
///      (rel)->reloptkind == RELOPT_OTHER_MEMBER_REL)
/// ```
#[inline(always)]
pub unsafe fn IS_SIMPLE_REL(rel: *const RelOptInfo) -> bool {
    (*rel).reloptkind == RELOPT_BASEREL || (*rel).reloptkind == RELOPT_OTHER_MEMBER_REL
}
