//! Twins of the macros and inline functions in src/include/optimizer/restrictinfo.h.

use crate::*;

/// Convenience macro for the common case of a valid-everywhere qual
///
/// ```c
/// #define make_simple_restrictinfo(root, clause)  \
///     make_restrictinfo(root, clause, true, false, false, false, 0, \
///         NULL, NULL, NULL)
/// ```
///
/// The C macro passes `clause` through unconverted; every caller hands it
/// an `Expr *`.
#[inline(always)]
pub unsafe fn make_simple_restrictinfo(
    root: *mut PlannerInfo,
    clause: *mut Expr,
) -> *mut RestrictInfo {
    make_restrictinfo(
        root,
        clause,
        true,
        false,
        false,
        false,
        0,
        core::ptr::null_mut(),
        core::ptr::null_mut(),
        core::ptr::null_mut(),
    )
}

/// clause_sides_match_join
///   Determine whether a join clause is of the right form to use in this join.
///
/// We already know that the clause is a binary opclause referencing only the
/// rels in the current join.  The point here is to check whether it has the
/// form "outerrel_expr op innerrel_expr" or "innerrel_expr op outerrel_expr",
/// rather than mixing outer and inner vars on either side.  If it matches,
/// we set the transient flag outer_is_left to identify which side is which.
///
/// ```c
/// static inline bool
/// clause_sides_match_join(RestrictInfo *rinfo, Relids outerrelids,
///                         Relids innerrelids)
/// {
///     if (bms_is_subset(rinfo->left_relids, outerrelids) &&
///         bms_is_subset(rinfo->right_relids, innerrelids))
///     {
///         /* lefthand side is outer */
///         rinfo->outer_is_left = true;
///         return true;
///     }
///     else if (bms_is_subset(rinfo->left_relids, innerrelids) &&
///              bms_is_subset(rinfo->right_relids, outerrelids))
///     {
///         /* righthand side is outer */
///         rinfo->outer_is_left = false;
///         return true;
///     }
///     return false;               /* no good for these input relations */
/// }
/// ```
#[inline(always)]
pub unsafe fn clause_sides_match_join(
    rinfo: *mut RestrictInfo,
    outerrelids: Relids,
    innerrelids: Relids,
) -> bool {
    if bms_is_subset((*rinfo).left_relids, outerrelids)
        && bms_is_subset((*rinfo).right_relids, innerrelids)
    {
        /* lefthand side is outer */
        (*rinfo).outer_is_left = true;
        return true;
    } else if bms_is_subset((*rinfo).left_relids, innerrelids)
        && bms_is_subset((*rinfo).right_relids, outerrelids)
    {
        /* righthand side is outer */
        (*rinfo).outer_is_left = false;
        return true;
    }
    false /* no good for these input relations */
}
