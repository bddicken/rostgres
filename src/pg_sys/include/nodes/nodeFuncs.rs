//! Twins of the inline functions in src/include/nodes/nodeFuncs.h.

use core::ffi::*;

use crate::*;

/// Is clause an OpExpr clause?
///
/// ```c
/// static inline bool
/// is_opclause(const void *clause)
/// {
///     return clause != NULL && IsA(clause, OpExpr);
/// }
/// ```
#[inline(always)]
pub unsafe fn is_opclause<T>(clause: *const T) -> bool {
    !clause.is_null() && IsA(clause as *const c_void, T_OpExpr)
}

/// Is clause a FuncExpr clause?
///
/// ```c
/// static inline bool
/// is_funcclause(const void *clause)
/// {
///     return clause != NULL && IsA(clause, FuncExpr);
/// }
/// ```
#[inline(always)]
pub unsafe fn is_funcclause<T>(clause: *const T) -> bool {
    !clause.is_null() && IsA(clause as *const c_void, T_FuncExpr)
}
