//! Twins of the macros in src/include/nodes/pathnodes.h.

use core::ffi::*;

use crate::*;

/// macro for fetching the Plan associated with a SubPlan node
///
/// ```c
/// #define planner_subplan_get_plan(root, subplan) \
///     ((Plan *) list_nth((root)->glob->subplans, (subplan)->plan_id - 1))
/// ```
#[inline(always)]
pub unsafe fn planner_subplan_get_plan(root: *mut PlannerInfo, subplan: *mut SubPlan) -> *mut Plan {
    list_nth((*(*root).glob).subplans, (*subplan).plan_id - 1) as *mut Plan
}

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

/// Is the given relation a join relation?
///
/// ```c
/// #define IS_JOIN_REL(rel) \
///     ((rel)->reloptkind == RELOPT_JOINREL || \
///      (rel)->reloptkind == RELOPT_OTHER_JOINREL)
/// ```
#[inline(always)]
pub unsafe fn IS_JOIN_REL(rel: *const RelOptInfo) -> bool {
    (*rel).reloptkind == RELOPT_JOINREL || (*rel).reloptkind == RELOPT_OTHER_JOINREL
}

/// Is given relation partitioned?
///
/// It's not enough to test whether rel->part_scheme is set, because it might
/// be that the basic partitioning properties of the input relations matched
/// but the partition bounds did not.  Also, if we are able to prove a rel
/// dummy (empty), we should henceforth treat it as unpartitioned.
///
/// ```c
/// #define IS_PARTITIONED_REL(rel) \
///     ((rel)->part_scheme && (rel)->boundinfo && (rel)->nparts > 0 && \
///      (rel)->part_rels && !IS_DUMMY_REL(rel))
/// ```
#[inline(always)]
pub unsafe fn IS_PARTITIONED_REL(rel: *mut RelOptInfo) -> bool {
    !(*rel).part_scheme.is_null()
        && !(*rel).boundinfo.is_null()
        && (*rel).nparts > 0
        && !(*rel).part_rels.is_null()
        && !IS_DUMMY_REL(rel)
}

/// ```c
/// #define IS_DUMMY_REL(r) is_dummy_rel(r)
/// ```
#[inline(always)]
pub unsafe fn IS_DUMMY_REL(r: *mut RelOptInfo) -> bool {
    is_dummy_rel(r)
}

/// ```c
/// #define PATH_REQ_OUTER(path)  \
///     ((path)->param_info ? (path)->param_info->ppi_req_outer : (Relids) NULL)
/// ```
#[inline(always)]
pub unsafe fn PATH_REQ_OUTER(path: *const Path) -> Relids {
    if !(*path).param_info.is_null() {
        (*(*path).param_info).ppi_req_outer
    } else {
        core::ptr::null_mut()
    }
}

/// Is the given relation a grouped relation?
///
/// ```c
/// #define IS_GROUPED_REL(rel) \
///     ((rel)->agg_info != NULL)
/// ```
#[inline(always)]
pub unsafe fn IS_GROUPED_REL(rel: *const RelOptInfo) -> bool {
    !(*rel).agg_info.is_null()
}

/// Test whether a RestrictInfo is "pushed down" to a given outer join, that
/// is, whether it should be treated as a filter clause rather than a join
/// clause at that outer join.
///
/// ```c
/// #define RINFO_IS_PUSHED_DOWN(rinfo, joinrelids) \
///     ((rinfo)->is_pushed_down || \
///      !bms_is_subset((rinfo)->required_relids, joinrelids))
/// ```
#[inline(always)]
pub unsafe fn RINFO_IS_PUSHED_DOWN(rinfo: *const RestrictInfo, joinrelids: Relids) -> bool {
    (*rinfo).is_pushed_down || !bms_is_subset((*rinfo).required_relids, joinrelids)
}

/// Is the given relation an "other" relation?
///
/// ```c
/// #define IS_OTHER_REL(rel) \
///     ((rel)->reloptkind == RELOPT_OTHER_MEMBER_REL || \
///      (rel)->reloptkind == RELOPT_OTHER_JOINREL || \
///      (rel)->reloptkind == RELOPT_OTHER_UPPER_REL)
/// ```
#[inline(always)]
pub unsafe fn IS_OTHER_REL(rel: *const RelOptInfo) -> bool {
    (*rel).reloptkind == RELOPT_OTHER_MEMBER_REL
        || (*rel).reloptkind == RELOPT_OTHER_JOINREL
        || (*rel).reloptkind == RELOPT_OTHER_UPPER_REL
}

/// Convenience macro to get a sort/group refno from a PathTarget
///
/// ```c
/// #define get_pathtarget_sortgroupref(target, colno) \
///     ((target)->sortgrouprefs ? (target)->sortgrouprefs[colno] : (Index) 0)
/// ```
///
/// The twin takes colno as an int, the type every caller indexes with.
#[inline(always)]
pub unsafe fn get_pathtarget_sortgroupref(target: *const PathTarget, colno: c_int) -> Index {
    if !(*target).sortgrouprefs.is_null() {
        *(*target).sortgrouprefs.offset(colno as isize)
    } else {
        0 as Index
    }
}

/// Convenience macro to make sure that a partitioned relation has all the
/// required members set.
///
/// ```c
/// #define REL_HAS_ALL_PART_PROPS(rel) \
///     ((rel)->part_scheme && (rel)->boundinfo && (rel)->nparts > 0 && \
///      (rel)->part_rels && (rel)->partexprs && (rel)->nullable_partexprs)
/// ```
#[inline(always)]
pub unsafe fn REL_HAS_ALL_PART_PROPS(rel: *const RelOptInfo) -> bool {
    !(*rel).part_scheme.is_null()
        && !(*rel).boundinfo.is_null()
        && (*rel).nparts > 0
        && !(*rel).part_rels.is_null()
        && !(*rel).partexprs.is_null()
        && !(*rel).nullable_partexprs.is_null()
}

/// ```c
/// #define IS_DUMMY_APPEND(p) \
///     (IsA((p), AppendPath) && ((AppendPath *) (p))->subpaths == NIL)
/// ```
#[inline(always)]
pub unsafe fn IS_DUMMY_APPEND<T>(p: *const T) -> bool {
    IsA(p, T_AppendPath) && (*(p as *const AppendPath)).subpaths.is_null()
}

/// Is given relation unique-ified?
///
/// When the nominal jointype is JOIN_INNER, sjinfo->jointype is JOIN_SEMI, and
/// the given rel is exactly the RHS of the semijoin, it indicates that the rel
/// has been unique-ified.
///
/// ```c
/// #define RELATION_WAS_MADE_UNIQUE(rel, sjinfo, nominal_jointype) \
///     ((nominal_jointype) == JOIN_INNER && (sjinfo)->jointype == JOIN_SEMI && \
///      bms_equal((sjinfo)->syn_righthand, (rel)->relids))
/// ```
#[inline(always)]
pub unsafe fn RELATION_WAS_MADE_UNIQUE(
    rel: *const RelOptInfo,
    sjinfo: *const SpecialJoinInfo,
    nominal_jointype: JoinType,
) -> bool {
    nominal_jointype == JOIN_INNER
        && (*sjinfo).jointype == JOIN_SEMI
        && bms_equal((*sjinfo).syn_righthand, (*rel).relids)
}

/// If an EC contains a constant, any PathKey depending on it must be
/// redundant, since there's only one possible value of the key.
///
/// ```c
/// #define EC_MUST_BE_REDUNDANT(eclass)  \
///     ((eclass)->ec_has_const)
/// ```
#[inline(always)]
pub unsafe fn EC_MUST_BE_REDUNDANT(eclass: *const EquivalenceClass) -> bool {
    (*eclass).ec_has_const
}

/// Is the given relation an upper relation?
///
/// ```c
/// #define IS_UPPER_REL(rel) \
///     ((rel)->reloptkind == RELOPT_UPPER_REL || \
///      (rel)->reloptkind == RELOPT_OTHER_UPPER_REL)
/// ```
#[inline(always)]
pub unsafe fn IS_UPPER_REL(rel: *const RelOptInfo) -> bool {
    (*rel).reloptkind == RELOPT_UPPER_REL || (*rel).reloptkind == RELOPT_OTHER_UPPER_REL
}
