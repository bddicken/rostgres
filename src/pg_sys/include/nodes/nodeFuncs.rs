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

/// Is clause an AND clause?
///
/// ```c
/// static inline bool
/// is_andclause(const void *clause)
/// {
///     return (clause != NULL &&
///             IsA(clause, BoolExpr) &&
///             ((const BoolExpr *) clause)->boolop == AND_EXPR);
/// }
/// ```
#[inline(always)]
pub unsafe fn is_andclause<T>(clause: *const T) -> bool {
    !clause.is_null()
        && IsA(clause as *const c_void, T_BoolExpr)
        && (*(clause as *const BoolExpr)).boolop == AND_EXPR
}

/// Is clause an OR clause?
///
/// ```c
/// static inline bool
/// is_orclause(const void *clause)
/// {
///     return (clause != NULL &&
///             IsA(clause, BoolExpr) &&
///             ((const BoolExpr *) clause)->boolop == OR_EXPR);
/// }
/// ```
#[inline(always)]
pub unsafe fn is_orclause<T>(clause: *const T) -> bool {
    !clause.is_null()
        && IsA(clause as *const c_void, T_BoolExpr)
        && (*(clause as *const BoolExpr)).boolop == OR_EXPR
}

/// Is clause a NOT clause?
///
/// ```c
/// static inline bool
/// is_notclause(const void *clause)
/// {
///     return (clause != NULL &&
///             IsA(clause, BoolExpr) &&
///             ((const BoolExpr *) clause)->boolop == NOT_EXPR);
/// }
/// ```
#[inline(always)]
pub unsafe fn is_notclause<T>(clause: *const T) -> bool {
    !clause.is_null()
        && IsA(clause as *const c_void, T_BoolExpr)
        && (*(clause as *const BoolExpr)).boolop == NOT_EXPR
}

/// Extract argument from a clause known to be a NOT clause
///
/// ```c
/// static inline Expr *
/// get_notclausearg(const void *notclause)
/// {
///     return (Expr *) linitial(((const BoolExpr *) notclause)->args);
/// }
/// ```
#[inline(always)]
pub unsafe fn get_notclausearg<T>(notclause: *const T) -> *mut Expr {
    *linitial((*(notclause as *const BoolExpr)).args) as *mut Expr
}

/// Extract left arg of a binary opclause, or only arg of a unary opclause
///
/// ```c
/// static inline Node *
/// get_leftop(const void *clause)
/// {
///     const OpExpr *expr = (const OpExpr *) clause;
///
///     if (expr->args != NIL)
///         return (Node *) linitial(expr->args);
///     else
///         return NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn get_leftop<T>(clause: *const T) -> *mut Node {
    let expr: *const OpExpr = clause as *const OpExpr;

    if !(*expr).args.is_null() {
        *linitial((*expr).args) as *mut Node
    } else {
        core::ptr::null_mut()
    }
}

/// Extract right arg of a binary opclause (NULL if it's a unary opclause)
///
/// ```c
/// static inline Node *
/// get_rightop(const void *clause)
/// {
///     const OpExpr *expr = (const OpExpr *) clause;
///
///     if (list_length(expr->args) >= 2)
///         return (Node *) lsecond(expr->args);
///     else
///         return NULL;
/// }
/// ```
#[inline(always)]
pub unsafe fn get_rightop<T>(clause: *const T) -> *mut Node {
    let expr: *const OpExpr = clause as *const OpExpr;

    if list_length((*expr).args) >= 2 {
        *lsecond((*expr).args) as *mut Node
    } else {
        core::ptr::null_mut()
    }
}

/// ```c
/// #define expression_tree_walker(n, w, c) \
///     expression_tree_walker_impl(n, (tree_walker_callback) (w), c)
/// ```
///
/// The cast lets a walker declare its context parameter with its own pointer
/// type; the twin is generic in that type for the same reason.
#[inline(always)]
pub unsafe fn expression_tree_walker<C>(
    n: *mut Node,
    w: unsafe extern "C" fn(*mut Node, *mut C) -> bool,
    c: *mut C,
) -> bool {
    expression_tree_walker_impl(
        n,
        core::mem::transmute::<*const (), tree_walker_callback>(w as *const ()),
        c as *mut c_void,
    )
}

/// ```c
/// #define query_tree_walker(q, w, c, f) \
///     query_tree_walker_impl(q, (tree_walker_callback) (w), c, f)
/// ```
///
/// Generic in the context's pointer type, as the expression walker's twin is.
#[inline(always)]
pub unsafe fn query_tree_walker<C>(
    q: *mut Query,
    w: unsafe extern "C" fn(*mut Node, *mut C) -> bool,
    c: *mut C,
    f: c_int,
) -> bool {
    query_tree_walker_impl(
        q,
        core::mem::transmute::<*const (), tree_walker_callback>(w as *const ()),
        c as *mut c_void,
        f,
    )
}

/// ```c
/// #define range_table_walker(rt, w, c, f) \
///     range_table_walker_impl(rt, (tree_walker_callback) (w), c, f)
/// ```
///
/// Generic in the context's pointer type, as the expression walker's twin is.
#[inline(always)]
pub unsafe fn range_table_walker<C>(
    rt: *mut List,
    w: unsafe extern "C" fn(*mut Node, *mut C) -> bool,
    c: *mut C,
    f: c_int,
) -> bool {
    range_table_walker_impl(
        rt,
        core::mem::transmute::<*const (), tree_walker_callback>(w as *const ()),
        c as *mut c_void,
        f,
    )
}

/// ```c
/// #define range_table_entry_walker(r, w, c, f) \
///     range_table_entry_walker_impl(r, (tree_walker_callback) (w), c, f)
/// ```
///
/// Generic in the context's pointer type, as the expression walker's twin is.
#[inline(always)]
pub unsafe fn range_table_entry_walker<C>(
    r: *mut RangeTblEntry,
    w: unsafe extern "C" fn(*mut Node, *mut C) -> bool,
    c: *mut C,
    f: c_int,
) -> bool {
    range_table_entry_walker_impl(
        r,
        core::mem::transmute::<*const (), tree_walker_callback>(w as *const ()),
        c as *mut c_void,
        f,
    )
}

/// ```c
/// #define query_or_expression_tree_walker(n, w, c, f) \
///     query_or_expression_tree_walker_impl(n, (tree_walker_callback) (w), c, f)
/// ```
///
/// Generic in the context's pointer type, as the expression walker's twin is.
#[inline(always)]
pub unsafe fn query_or_expression_tree_walker<C>(
    n: *mut Node,
    w: unsafe extern "C" fn(*mut Node, *mut C) -> bool,
    c: *mut C,
    f: c_int,
) -> bool {
    query_or_expression_tree_walker_impl(
        n,
        core::mem::transmute::<*const (), tree_walker_callback>(w as *const ()),
        c as *mut c_void,
        f,
    )
}

/// ```c
/// #define query_or_expression_tree_mutator(n, m, c, f) \
///     query_or_expression_tree_mutator_impl(n, (tree_mutator_callback) (m), c, f)
/// ```
///
/// Generic in the context's pointer type, as the expression mutator's twin is.
#[inline(always)]
pub unsafe fn query_or_expression_tree_mutator<C>(
    n: *mut Node,
    m: unsafe extern "C" fn(*mut Node, *mut C) -> *mut Node,
    c: *mut C,
    f: c_int,
) -> *mut Node {
    query_or_expression_tree_mutator_impl(
        n,
        core::mem::transmute::<*const (), tree_mutator_callback>(m as *const ()),
        c as *mut c_void,
        f,
    )
}

/// ```c
/// #define expression_tree_mutator(n, m, c) \
///     expression_tree_mutator_impl(n, (tree_mutator_callback) (m), c)
/// ```
///
/// Generic in the context's pointer type, as the walker's twin is.
#[inline(always)]
pub unsafe fn expression_tree_mutator<C>(
    n: *mut Node,
    m: unsafe extern "C" fn(*mut Node, *mut C) -> *mut Node,
    c: *mut C,
) -> *mut Node {
    expression_tree_mutator_impl(
        n,
        core::mem::transmute::<*const (), tree_mutator_callback>(m as *const ()),
        c as *mut c_void,
    )
}

/// ```c
/// #define raw_expression_tree_walker(n, w, c) \
///     raw_expression_tree_walker_impl(n, (tree_walker_callback) (w), c)
/// ```
///
/// Generic in the context's pointer type, as the expression walker's twin is.
#[inline(always)]
pub unsafe fn raw_expression_tree_walker<C>(
    n: *mut Node,
    w: unsafe extern "C" fn(*mut Node, *mut C) -> bool,
    c: *mut C,
) -> bool {
    raw_expression_tree_walker_impl(
        n,
        core::mem::transmute::<*const (), tree_walker_callback>(w as *const ()),
        c as *mut c_void,
    )
}

/// ```c
/// #define planstate_tree_walker(ps, w, c) \
///     planstate_tree_walker_impl(ps, (planstate_tree_walker_callback) (w), c)
/// ```
///
/// Generic in the context's pointer type, as the expression walker's twin is.
#[inline(always)]
pub unsafe fn planstate_tree_walker<C>(
    ps: *mut PlanState,
    w: unsafe extern "C" fn(*mut PlanState, *mut C) -> bool,
    c: *mut C,
) -> bool {
    planstate_tree_walker_impl(
        ps,
        core::mem::transmute::<*const (), planstate_tree_walker_callback>(w as *const ()),
        c as *mut c_void,
    )
}

/// ```c
/// #define query_tree_mutator(q, m, c, f) \
///     query_tree_mutator_impl(q, (tree_mutator_callback) (m), c, f)
/// ```
///
/// Generic in the context's pointer type, as the expression mutator's twin is.
#[inline(always)]
pub unsafe fn query_tree_mutator<C>(
    q: *mut Query,
    m: unsafe extern "C" fn(*mut Node, *mut C) -> *mut Node,
    c: *mut C,
    f: c_int,
) -> *mut Query {
    query_tree_mutator_impl(
        q,
        core::mem::transmute::<*const (), tree_mutator_callback>(m as *const ()),
        c as *mut c_void,
        f,
    )
}
