//! Twins of the macros in src/include/nodes/parsenodes.h.

use crate::*;

/// Convenience macro to get the output tlist of a CTE's query
///
/// ```c
/// #define GetCTETargetList(cte) \
///     (AssertMacro(IsA((cte)->ctequery, Query)), \
///      ((Query *) (cte)->ctequery)->commandType == CMD_SELECT ? \
///      ((Query *) (cte)->ctequery)->targetList : \
///      ((Query *) (cte)->ctequery)->returningList)
/// ```
#[inline(always)]
pub unsafe fn GetCTETargetList(cte: *const CommonTableExpr) -> *mut List {
    Assert!(IsA((*cte).ctequery, T_Query));
    if (*((*cte).ctequery as *mut Query)).commandType == CMD_SELECT {
        (*((*cte).ctequery as *mut Query)).targetList
    } else {
        (*((*cte).ctequery as *mut Query)).returningList
    }
}
