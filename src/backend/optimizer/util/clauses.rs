/*-------------------------------------------------------------------------
 *
 * clauses.rs
 *	  routines to manipulate qualification clauses
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/clauses.rs
 *
 * HISTORY
 *	  AUTHOR			DATE			MAJOR EVENT
 *	  Andrew Yu			Nov 3, 1994		clause.c and clauses.c combined
 *
 * Ported from clauses.c.
 *
 * Port notes.
 *
 * The walkers, mutators and check_functions_in_node callbacks are passed
 * to the node-walking functions through C function pointers, so they have
 * the C ABI; a walker's context parameter keeps the type the C declares
 * for it, which the twins of the walker macros accept as their generic
 * parameter.  The other static functions have the Rust ABI.
 *
 * The file-local macros ece_generic_processing, ece_all_arguments_const
 * and ece_evaluate_expr, which use the caller's "context" implicitly,
 * are private functions that take it as an argument where they need it.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(contain_agg_clause(_));
pg_check_decl!(contain_window_function(_));
pg_check_decl!(find_window_functions(_, _));
pg_check_decl!(expression_returns_set_rows(_, _));
pg_check_decl!(contain_subplans(_));
pg_check_decl!(contain_mutable_functions(_));
pg_check_decl!(contain_mutable_functions_after_planning(_));
pg_check_decl!(contain_volatile_functions(_));
pg_check_decl!(contain_volatile_functions_after_planning(_));
pg_check_decl!(contain_volatile_functions_not_nextval(_));
pg_check_decl!(max_parallel_hazard(_));
pg_check_decl!(is_parallel_safe(_, _));
pg_check_decl!(contain_nonstrict_functions(_));
pg_check_decl!(contain_exec_param(_, _));
pg_check_decl!(contain_leaked_vars(_));
pg_check_decl!(find_nonnullable_rels(_));
pg_check_decl!(find_nonnullable_vars(_));
pg_check_decl!(find_forced_null_vars(_));
pg_check_decl!(find_forced_null_var(_));
pg_check_decl!(query_outputs_are_not_nullable(_));
pg_check_decl!(is_pseudo_constant_clause(_));
pg_check_decl!(is_pseudo_constant_clause_relids(_, _));
pg_check_decl!(NumRelids(_, _));
pg_check_decl!(CommuteOpExpr(_));
pg_check_decl!(eval_const_expressions(_, _));
pg_check_decl!(convert_saop_to_hashed_saop(_));
pg_check_decl!(estimate_expression_value(_, _));
pg_check_decl!(var_is_nonnullable(_, _, _));
pg_check_decl!(expr_is_nonnullable(_, _, _));
pg_check_decl!(expand_function_arguments(_, _, _, _));
pg_check_decl!(evaluate_expr(_, _, _, _));
pg_check_decl!(inline_function_in_from(_, _));
pg_check_decl!(pull_paramids(_));
pg_check_decl!(expression_has_grouping_conflict(_, _, _));
pg_check_decl!(make_SAOP_expr(_, _, _, _, _, _, _));

#[repr(C)]
struct eval_const_expressions_context {
    boundParams: ParamListInfo,
    root: *mut PlannerInfo,
    active_fns: *mut List,
    case_val: *mut Node,
    estimate: bool,
}

#[repr(C)]
struct substitute_actual_parameters_context {
    nargs: c_int,
    args: *mut List,
    usecounts: *mut c_int,
}

#[repr(C)]
struct substitute_actual_parameters_in_from_context {
    nargs: c_int,
    args: *mut List,
    sublevels_up: c_int,
}

#[repr(C)]
struct inline_error_callback_arg {
    proname: *mut c_char,
    prosrc: *mut c_char,
}

#[repr(C)]
struct max_parallel_hazard_context {
    max_hazard: c_char,        /* worst proparallel hazard found so far */
    max_interesting: c_char,   /* worst proparallel hazard of interest */
    safe_param_ids: *mut List, /* PARAM_EXEC Param IDs to treat as safe */
}

/*
 * Walker context for expression_has_grouping_conflict.  get_eqop is a callback
 * that returns the equality operator used for grouping.  cb_context is opaque
 * to the walker and is forwarded to get_eqop unchanged.  case_var is the Var
 * that the CaseTestExprs of the simple CASE being walked stand for, or NULL if
 * there is none.
 */
#[repr(C)]
struct grouping_walker_ctx {
    get_eqop: grouping_eqop_callback,
    cb_context: *mut c_void,
    case_var: *mut Var,
}

/* sizes and offsets of the private structs, as the C compiler lays them out */
const _: () = {
    assert!(size_of::<eval_const_expressions_context>() == 40);
    assert!(offset_of!(eval_const_expressions_context, boundParams) == 0);
    assert!(offset_of!(eval_const_expressions_context, root) == 8);
    assert!(offset_of!(eval_const_expressions_context, active_fns) == 16);
    assert!(offset_of!(eval_const_expressions_context, case_val) == 24);
    assert!(offset_of!(eval_const_expressions_context, estimate) == 32);
    assert!(size_of::<substitute_actual_parameters_context>() == 24);
    assert!(offset_of!(substitute_actual_parameters_context, nargs) == 0);
    assert!(offset_of!(substitute_actual_parameters_context, args) == 8);
    assert!(offset_of!(substitute_actual_parameters_context, usecounts) == 16);
    assert!(size_of::<substitute_actual_parameters_in_from_context>() == 24);
    assert!(offset_of!(substitute_actual_parameters_in_from_context, nargs) == 0);
    assert!(offset_of!(substitute_actual_parameters_in_from_context, args) == 8);
    assert!(offset_of!(substitute_actual_parameters_in_from_context, sublevels_up) == 16);
    assert!(size_of::<inline_error_callback_arg>() == 16);
    assert!(offset_of!(inline_error_callback_arg, proname) == 0);
    assert!(offset_of!(inline_error_callback_arg, prosrc) == 8);
    assert!(size_of::<max_parallel_hazard_context>() == 16);
    assert!(offset_of!(max_parallel_hazard_context, max_hazard) == 0);
    assert!(offset_of!(max_parallel_hazard_context, max_interesting) == 1);
    assert!(offset_of!(max_parallel_hazard_context, safe_param_ids) == 8);
    assert!(size_of::<grouping_walker_ctx>() == 24);
    assert!(offset_of!(grouping_walker_ctx, get_eqop) == 0);
    assert!(offset_of!(grouping_walker_ctx, cb_context) == 8);
    assert!(offset_of!(grouping_walker_ctx, case_var) == 16);
};

/*****************************************************************************
 *		Aggregate-function clause manipulation
 *****************************************************************************/

/*
 * contain_agg_clause
 *	  Recursively search for Aggref/GroupingFunc nodes within a clause.
 *
 *	  Returns true if any aggregate found.
 *
 * This does not descend into subqueries, and so should be used only after
 * reduction of sublinks to subplans, or in contexts where it's known there
 * are no subqueries.  There mustn't be outer-aggregate references either.
 *
 * (If you want something like this but able to deal with subqueries,
 * see rewriteManip.c's contain_aggs_of_level().)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_agg_clause(clause: *mut Node) -> bool {
    contain_agg_clause_walker(clause, null_mut::<c_void>())
}

unsafe extern "C" fn contain_agg_clause_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Aggref) {
        Assert!((*(node as *mut Aggref)).agglevelsup == 0);
        return true; /* abort the tree traversal and return true */
    }
    if IsA(node, T_GroupingFunc) {
        Assert!((*(node as *mut GroupingFunc)).agglevelsup == 0);
        return true; /* abort the tree traversal and return true */
    }
    Assert!(!IsA(node, T_SubLink));
    expression_tree_walker(node, contain_agg_clause_walker, context)
}

/*****************************************************************************
 *		Window-function clause manipulation
 *****************************************************************************/

/*
 * contain_window_function
 *	  Recursively search for WindowFunc nodes within a clause.
 *
 * Since window functions don't have level fields, but are hard-wired to
 * be associated with the current query level, this is just the same as
 * rewriteManip.c's function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_window_function(clause: *mut Node) -> bool {
    contain_windowfuncs(clause)
}

/*
 * find_window_functions
 *	  Locate all the WindowFunc nodes in an expression tree, and organize
 *	  them by winref ID number.
 *
 * Caller must provide an upper bound on the winref IDs expected in the tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_window_functions(
    clause: *mut Node,
    maxWinRef: Index,
) -> *mut WindowFuncLists {
    let lists: *mut WindowFuncLists = palloc_object::<WindowFuncLists>();

    (*lists).numWindowFuncs = 0;
    (*lists).maxWinRef = maxWinRef;
    /* (maxWinRef + 1) is computed in unsigned int, then widened to size_t */
    (*lists).windowFuncs =
        palloc0((maxWinRef.wrapping_add(1) as Size).wrapping_mul(size_of::<*mut List>() as Size))
            as *mut *mut List;
    let _ = find_window_functions_walker(clause, lists);
    lists
}

unsafe extern "C" fn find_window_functions_walker(
    node: *mut Node,
    lists: *mut WindowFuncLists,
) -> bool {
    pg_func!(find_window_functions_walker);

    if node.is_null() {
        return false;
    }
    if IsA(node, T_WindowFunc) {
        let wfunc: *mut WindowFunc = node as *mut WindowFunc;

        /* winref is unsigned, so one-sided test is OK */
        if (*wfunc).winref > (*lists).maxWinRef {
            elog!(
                ERROR,
                "WindowFunc contains out-of-range winref %u",
                (*wfunc).winref
            );
        }

        *(*lists).windowFuncs.add((*wfunc).winref as usize) = lappend(
            *(*lists).windowFuncs.add((*wfunc).winref as usize),
            wfunc as *mut c_void,
        );
        (*lists).numWindowFuncs += 1;

        /*
         * We assume that the parser checked that there are no window
         * functions in the arguments or filter clause.  Hence, we need not
         * recurse into them.  (If either the parser or the planner screws up
         * on this point, the executor will still catch it; see ExecInitExpr.)
         */
        return false;
    }
    Assert!(!IsA(node, T_SubLink));
    expression_tree_walker(node, find_window_functions_walker, lists)
}

/*****************************************************************************
 *		Support for expressions returning sets
 *****************************************************************************/

/*
 * expression_returns_set_rows
 *	  Estimate the number of rows returned by a set-returning expression.
 *	  The result is 1 if it's not a set-returning expression.
 *
 * We should only examine the top-level function or operator; it used to be
 * appropriate to recurse, but not anymore.  (Even if there are more SRFs in
 * the function's inputs, their multipliers are accounted for separately.)
 *
 * Note: keep this in sync with expression_returns_set() in nodes/nodeFuncs.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expression_returns_set_rows(
    root: *mut PlannerInfo,
    clause: *mut Node,
) -> f64 {
    if clause.is_null() {
        return 1.0;
    }
    if IsA(clause, T_FuncExpr) {
        let expr: *mut FuncExpr = clause as *mut FuncExpr;

        if (*expr).funcretset {
            return clamp_row_est(get_function_rows(root, (*expr).funcid, clause));
        }
    }
    if IsA(clause, T_OpExpr) {
        let expr: *mut OpExpr = clause as *mut OpExpr;

        if (*expr).opretset {
            set_opfuncid(expr);
            return clamp_row_est(get_function_rows(root, (*expr).opfuncid, clause));
        }
    }
    1.0
}

/*****************************************************************************
 *		Subplan clause manipulation
 *****************************************************************************/

/*
 * contain_subplans
 *	  Recursively search for subplan nodes within a clause.
 *
 * If we see a SubLink node, we will return true.  This is only possible if
 * the expression tree hasn't yet been transformed by subselect.c.  We do not
 * know whether the node will produce a true subplan or just an initplan,
 * but we make the conservative assumption that it will be a subplan.
 *
 * Returns true if any subplan found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_subplans(clause: *mut Node) -> bool {
    contain_subplans_walker(clause, null_mut::<c_void>())
}

unsafe extern "C" fn contain_subplans_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_SubPlan) || IsA(node, T_AlternativeSubPlan) || IsA(node, T_SubLink) {
        return true; /* abort the tree traversal and return true */
    }
    expression_tree_walker(node, contain_subplans_walker, context)
}

/*****************************************************************************
 *		Check clauses for mutable functions
 *****************************************************************************/

/*
 * contain_mutable_functions
 *	  Recursively search for mutable functions within a clause.
 *
 * Returns true if any mutable function (or operator implemented by a
 * mutable function) is found.  This test is needed so that we don't
 * mistakenly think that something like "WHERE random() < 0.5" can be treated
 * as a constant qualification.
 *
 * This will give the right answer only for clauses that have been put
 * through expression preprocessing.  Callers outside the planner typically
 * should use contain_mutable_functions_after_planning() instead, for the
 * reasons given there.
 *
 * We will recursively look into Query nodes (i.e., SubLink sub-selects)
 * but not into SubPlans.  See comments for contain_volatile_functions().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_mutable_functions(clause: *mut Node) -> bool {
    contain_mutable_functions_walker(clause, null_mut::<c_void>())
}

/* extern "C": check_functions_in_node calls it through a function pointer */
#[allow(unused_variables)]
unsafe extern "C" fn contain_mutable_functions_checker(func_id: Oid, context: *mut c_void) -> bool {
    func_volatile(func_id) as c_int != PROVOLATILE_IMMUTABLE as c_int
}

unsafe extern "C" fn contain_mutable_functions_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    if node.is_null() {
        return false;
    }
    /* Check for mutable functions in node itself */
    if check_functions_in_node(node, Some(contain_mutable_functions_checker), context) {
        return true;
    }

    if IsA(node, T_JsonConstructorExpr) {
        let ctor: *const JsonConstructorExpr = node as *const JsonConstructorExpr;
        let mut lc: *mut ListCell;
        let is_jsonb: bool;

        is_jsonb = (*(*(*ctor).returning).format).format_type == JS_FORMAT_JSONB;

        /*
         * Check argument_type => json[b] conversions specifically.  We still
         * recurse to check 'args' below, but here we want to specifically
         * check whether or not the emitted clause would fail to be immutable
         * because of TimeZone, for example.
         */
        foreach!(lc, (*ctor).args, {
            let typid: Oid = exprType(*lfirst(lc) as *const Node);

            if if is_jsonb {
                !to_jsonb_is_immutable(typid)
            } else {
                !to_json_is_immutable(typid)
            } {
                return true;
            }
        });

        /* Fall through to check subnodes */
    }

    if IsA(node, T_JsonExpr) {
        let jexpr: *mut JsonExpr = node as *mut JsonExpr;
        let cnst: *mut Const;

        /* If non-constant path_spec, must treat as mutable */
        if !IsA((*jexpr).path_spec, T_Const) {
            return true;
        }

        cnst = (*jexpr).path_spec as *mut Const;
        Assert!((*cnst).consttype == JSONPATHOID as Oid);
        if !(*cnst).constisnull
            && jspIsMutable(
                DatumGetJsonPathP((*cnst).constvalue),
                (*jexpr).passing_names,
                (*jexpr).passing_values,
            )
        {
            return true;
        }

        /* Fall through to check subnodes */
    }

    if IsA(node, T_SQLValueFunction) {
        /* all variants of SQLValueFunction are stable */
        return true;
    }

    if IsA(node, T_XmlExpr) {
        /* some variants of XmlExpr are only stable */
        if !xmlexpr_is_immutable(node as *mut XmlExpr) {
            return true;
        }
    }

    if IsA(node, T_NextValueExpr) {
        /* NextValueExpr is volatile */
        return true;
    }

    /*
     * It should be safe to treat MinMaxExpr as immutable, because it will
     * depend on a non-cross-type btree comparison function, and those should
     * always be immutable.  Treating CoerceToDomain as immutable is outright
     * dangerous, but we have done so historically, and changing this would
     * probably cause more problems than it would fix.  In practice, if you
     * have a non-immutable domain constraint you are in for pain anyhow.
     */

    /* Recurse to check arguments */
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        return query_tree_walker(
            node as *mut Query,
            contain_mutable_functions_walker,
            context,
            0,
        );
    }
    expression_tree_walker(node, contain_mutable_functions_walker, context)
}

/*
 * xmlexpr_is_immutable
 *	  True if this XmlExpr node represents immutable processing
 *	  (considering just the node itself, not its arguments)
 */
unsafe fn xmlexpr_is_immutable(xexpr: *mut XmlExpr) -> bool {
    match (*xexpr).op {
        IS_XMLCONCAT | IS_XMLPARSE | IS_XMLPI | IS_XMLROOT | IS_XMLSERIALIZE | IS_DOCUMENT => {
            /* These variants manipulate XML text in a self-contained way */
            return true;
        }

        IS_XMLELEMENT | IS_XMLFOREST => {
            /*
             * These variants invoke I/O conversion functions for a wide range
             * of data types, and have various special rules too, so in some
             * cases they are only stable.  In principle we could analyze
             * their behavior precisely, but keeping such code in sync with
             * the actual implementation seems like more maintenance risk than
             * it's worth.
             */
            return false;
        }

        /* There is intentionally no default: case here */
        _ => {}
    }
    /* We shouldn't get here, but if we do, say "not immutable" */
    false
}

/*
 * contain_mutable_functions_after_planning
 *	  Test whether given expression contains mutable functions.
 *
 * This is a wrapper for contain_mutable_functions() that is safe to use from
 * outside the planner.  The difference is that it first runs the expression
 * through expression_planner().  There are two key reasons why we need that:
 *
 * First, function default arguments will get inserted, which may affect
 * volatility (consider "default now()").
 *
 * Second, inline-able functions will get inlined, which may allow us to
 * conclude that the function is really less volatile than it's marked.
 * As an example, polymorphic functions must be marked with the most volatile
 * behavior that they have for any input type, but once we inline the
 * function we may be able to conclude that it's not so volatile for the
 * particular input type we're dealing with.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_mutable_functions_after_planning(mut expr: *mut Expr) -> bool {
    /* We assume here that expression_planner() won't scribble on its input */
    expr = expression_planner(expr);

    /* Now we can search for non-immutable functions */
    contain_mutable_functions(expr as *mut Node)
}

/*****************************************************************************
 *		Check clauses for volatile functions
 *****************************************************************************/

/*
 * contain_volatile_functions
 *	  Recursively search for volatile functions within a clause.
 *
 * Returns true if any volatile function (or operator implemented by a
 * volatile function) is found. This test prevents, for example,
 * invalid conversions of volatile expressions into indexscan quals.
 *
 * This will give the right answer only for clauses that have been put
 * through expression preprocessing.  Callers outside the planner typically
 * should use contain_volatile_functions_after_planning() instead, for the
 * reasons given there.
 *
 * We will recursively look into Query nodes (i.e., SubLink sub-selects)
 * but not into SubPlans.  This is a bit odd, but intentional.  If we are
 * looking at a SubLink, we are probably deciding whether a query tree
 * transformation is safe, and a contained sub-select should affect that;
 * for example, duplicating a sub-select containing a volatile function
 * would be bad.  However, once we've got to the stage of having SubPlans,
 * subsequent planning need not consider volatility within those, since
 * the executor won't change its evaluation rules for a SubPlan based on
 * volatility.
 *
 * For some node types, for example, RestrictInfo and PathTarget, we cache
 * whether we found any volatile functions or not and reuse that value in any
 * future checks for that node.  All of the logic for determining if the
 * cached value should be set to VOLATILITY_NOVOLATILE or VOLATILITY_VOLATILE
 * belongs in this function.  Any code which makes changes to these nodes
 * which could change the outcome this function must set the cached value back
 * to VOLATILITY_UNKNOWN.  That allows this function to redetermine the
 * correct value during the next call, should we need to redetermine if the
 * node contains any volatile functions again in the future.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_volatile_functions(clause: *mut Node) -> bool {
    contain_volatile_functions_walker(clause, null_mut::<c_void>())
}

/* extern "C": check_functions_in_node calls it through a function pointer */
#[allow(unused_variables)]
unsafe extern "C" fn contain_volatile_functions_checker(
    func_id: Oid,
    context: *mut c_void,
) -> bool {
    func_volatile(func_id) as c_int == PROVOLATILE_VOLATILE as c_int
}

unsafe extern "C" fn contain_volatile_functions_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    if node.is_null() {
        return false;
    }
    /* Check for volatile functions in node itself */
    if check_functions_in_node(node, Some(contain_volatile_functions_checker), context) {
        return true;
    }

    if IsA(node, T_NextValueExpr) {
        /* NextValueExpr is volatile */
        return true;
    }

    if IsA(node, T_RestrictInfo) {
        let rinfo: *mut RestrictInfo = node as *mut RestrictInfo;

        /*
         * For RestrictInfo, check if we've checked the volatility of it
         * before.  If so, we can just use the cached value and not bother
         * checking it again.  Otherwise, check it and cache if whether we
         * found any volatile functions.
         */
        if (*rinfo).has_volatile == VOLATILITY_NOVOLATILE {
            return false;
        } else if (*rinfo).has_volatile == VOLATILITY_VOLATILE {
            return true;
        } else {
            let hasvolatile: bool;

            hasvolatile = contain_volatile_functions_walker((*rinfo).clause as *mut Node, context);
            if hasvolatile {
                (*rinfo).has_volatile = VOLATILITY_VOLATILE;
            } else {
                (*rinfo).has_volatile = VOLATILITY_NOVOLATILE;
            }

            return hasvolatile;
        }
    }

    if IsA(node, T_PathTarget) {
        let target: *mut PathTarget = node as *mut PathTarget;

        /*
         * We also do caching for PathTarget the same as we do above for
         * RestrictInfos.
         */
        if (*target).has_volatile_expr == VOLATILITY_NOVOLATILE {
            return false;
        } else if (*target).has_volatile_expr == VOLATILITY_VOLATILE {
            return true;
        } else {
            let hasvolatile: bool;

            hasvolatile = contain_volatile_functions_walker((*target).exprs as *mut Node, context);

            if hasvolatile {
                (*target).has_volatile_expr = VOLATILITY_VOLATILE;
            } else {
                (*target).has_volatile_expr = VOLATILITY_NOVOLATILE;
            }

            return hasvolatile;
        }
    }

    /*
     * See notes in contain_mutable_functions_walker about why we treat
     * MinMaxExpr and CoerceToDomain as immutable.  SQLValueFunction is
     * stable, and XmlExpr might be immutable or stable, but it should never
     * be volatile.  Hence, none of them are of interest here.
     */

    /* Recurse to check arguments */
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        return query_tree_walker(
            node as *mut Query,
            contain_volatile_functions_walker,
            context,
            0,
        );
    }
    expression_tree_walker(node, contain_volatile_functions_walker, context)
}

/*
 * contain_volatile_functions_after_planning
 *	  Test whether given expression contains volatile functions.
 *
 * This is a wrapper for contain_volatile_functions() that is safe to use from
 * outside the planner.  The difference is that it first runs the expression
 * through expression_planner().  There are two key reasons why we need that:
 *
 * First, function default arguments will get inserted, which may affect
 * volatility (consider "default random()").
 *
 * Second, inline-able functions will get inlined, which may allow us to
 * conclude that the function is really less volatile than it's marked.
 * As an example, polymorphic functions must be marked with the most volatile
 * behavior that they have for any input type, but once we inline the
 * function we may be able to conclude that it's not so volatile for the
 * particular input type we're dealing with.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_volatile_functions_after_planning(mut expr: *mut Expr) -> bool {
    /* We assume here that expression_planner() won't scribble on its input */
    expr = expression_planner(expr);

    /* Now we can search for volatile functions */
    contain_volatile_functions(expr as *mut Node)
}

/*
 * Special purpose version of contain_volatile_functions() for use in COPY:
 * ignore nextval(), but treat all other functions normally.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_volatile_functions_not_nextval(clause: *mut Node) -> bool {
    contain_volatile_functions_not_nextval_walker(clause, null_mut::<c_void>())
}

/* extern "C": check_functions_in_node calls it through a function pointer */
#[allow(unused_variables)]
unsafe extern "C" fn contain_volatile_functions_not_nextval_checker(
    func_id: Oid,
    context: *mut c_void,
) -> bool {
    func_id != F_NEXTVAL as Oid && func_volatile(func_id) as c_int == PROVOLATILE_VOLATILE as c_int
}

unsafe extern "C" fn contain_volatile_functions_not_nextval_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    if node.is_null() {
        return false;
    }
    /* Check for volatile functions in node itself */
    if check_functions_in_node(
        node,
        Some(contain_volatile_functions_not_nextval_checker),
        context,
    ) {
        return true;
    }

    /*
     * See notes in contain_mutable_functions_walker about why we treat
     * MinMaxExpr and CoerceToDomain as immutable.  SQLValueFunction is
     * stable, and XmlExpr might be immutable or stable, but it should never
     * be volatile.  Hence, none of them are of interest here.  Also, since
     * we're intentionally ignoring nextval(), presumably we should ignore
     * NextValueExpr.
     */

    /* Recurse to check arguments */
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        return query_tree_walker(
            node as *mut Query,
            contain_volatile_functions_not_nextval_walker,
            context,
            0,
        );
    }
    expression_tree_walker(node, contain_volatile_functions_not_nextval_walker, context)
}

/*****************************************************************************
 *		Check queries for parallel unsafe and/or restricted constructs
 *****************************************************************************/

/*
 * max_parallel_hazard
 *		Find the worst parallel-hazard level in the given query
 *
 * Returns the worst function hazard property (the earliest in this list:
 * PROPARALLEL_UNSAFE, PROPARALLEL_RESTRICTED, PROPARALLEL_SAFE) that can
 * be found in the given parsetree.  We use this to find out whether the query
 * can be parallelized at all.  The caller will also save the result in
 * PlannerGlobal so as to short-circuit checks of portions of the querytree
 * later, in the common case where everything is SAFE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn max_parallel_hazard(parse: *mut Query) -> c_char {
    /* uninitialized in the C */
    let mut context: max_parallel_hazard_context = core::mem::zeroed();

    context.max_hazard = PROPARALLEL_SAFE as c_char;
    context.max_interesting = PROPARALLEL_UNSAFE as c_char;
    context.safe_param_ids = NIL;
    let _ = max_parallel_hazard_walker(parse as *mut Node, &raw mut context);
    context.max_hazard
}

/*
 * is_parallel_safe
 *		Detect whether the given expr contains only parallel-safe functions
 *
 * root->glob->maxParallelHazard must previously have been set to the
 * result of max_parallel_hazard() on the whole query.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_parallel_safe(root: *mut PlannerInfo, node: *mut Node) -> bool {
    /* uninitialized in the C */
    let mut context: max_parallel_hazard_context = core::mem::zeroed();
    let mut proot: *mut PlannerInfo;
    let mut l: *mut ListCell;

    /*
     * Even if the original querytree contained nothing unsafe, we need to
     * search the expression if we have generated any PARAM_EXEC Params while
     * planning, because those are parallel-restricted and there might be one
     * in this expression.  But otherwise we don't need to look.
     */
    if (*(*root).glob).maxParallelHazard as c_int == PROPARALLEL_SAFE as c_int
        && (*(*root).glob).paramExecTypes == NIL
    {
        return true;
    }
    /* Else use max_parallel_hazard's search logic, but stop on RESTRICTED */
    context.max_hazard = PROPARALLEL_SAFE as c_char;
    context.max_interesting = PROPARALLEL_RESTRICTED as c_char;
    context.safe_param_ids = NIL;

    /*
     * The params that refer to the same or parent query level are considered
     * parallel-safe.  The idea is that we compute such params at Gather or
     * Gather Merge node and pass their value to workers.
     */
    proot = root;
    while !proot.is_null() {
        foreach!(l, (*proot).init_plans, {
            let initsubplan: *mut SubPlan = *lfirst(l) as *mut SubPlan;

            context.safe_param_ids = list_concat(context.safe_param_ids, (*initsubplan).setParam);
        });
        proot = (*proot).parent_root;
    }

    !max_parallel_hazard_walker(node, &raw mut context)
}

/* core logic for all parallel-hazard checks */
unsafe fn max_parallel_hazard_test(
    proparallel: c_char,
    context: *mut max_parallel_hazard_context,
) -> bool {
    pg_func!(max_parallel_hazard_test);

    /* the labels are ASCII letters, so matching the bits as u8 is the C's int test */
    match proparallel as u8 {
        PROPARALLEL_SAFE => { /* nothing to see here, move along */ }
        PROPARALLEL_RESTRICTED => {
            /* increase max_hazard to RESTRICTED */
            Assert!((*context).max_hazard as c_int != PROPARALLEL_UNSAFE as c_int);
            (*context).max_hazard = proparallel;
            /* done if we are not expecting any unsafe functions */
            if (*context).max_interesting as c_int == proparallel as c_int {
                return true;
            }
        }
        PROPARALLEL_UNSAFE => {
            (*context).max_hazard = proparallel;
            /* we're always done at the first unsafe construct */
            return true;
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized proparallel value \"%c\"",
                proparallel as c_int
            );
        }
    }
    false
}

/* check_functions_in_node callback */
unsafe extern "C" fn max_parallel_hazard_checker(func_id: Oid, context: *mut c_void) -> bool {
    max_parallel_hazard_test(
        func_parallel(func_id),
        context as *mut max_parallel_hazard_context,
    )
}

unsafe extern "C" fn max_parallel_hazard_walker(
    node: *mut Node,
    context: *mut max_parallel_hazard_context,
) -> bool {
    if node.is_null() {
        return false;
    }

    /* Check for hazardous functions in node itself */
    if check_functions_in_node(
        node,
        Some(max_parallel_hazard_checker),
        context as *mut c_void,
    ) {
        return true;
    }

    /*
     * It should be OK to treat MinMaxExpr as parallel-safe, since btree
     * opclass support functions are generally parallel-safe.  XmlExpr is a
     * bit more dubious but we can probably get away with it.  We err on the
     * side of caution by treating CoerceToDomain as parallel-restricted.
     * (Note: in principle that's wrong because a domain constraint could
     * contain a parallel-unsafe function; but useful constraints probably
     * never would have such, and assuming they do would cripple use of
     * parallel query in the presence of domain types.)  SQLValueFunction
     * should be safe in all cases.  NextValueExpr is parallel-unsafe.
     */
    if IsA(node, T_CoerceToDomain) {
        if max_parallel_hazard_test(PROPARALLEL_RESTRICTED as c_char, context) {
            return true;
        }
    } else if IsA(node, T_NextValueExpr) {
        if max_parallel_hazard_test(PROPARALLEL_UNSAFE as c_char, context) {
            return true;
        }
    }
    /*
     * Treat window functions as parallel-restricted because we aren't sure
     * whether the input row ordering is fully deterministic, and the output
     * of window functions might vary across workers if not.  (In some cases,
     * like where the window frame orders by a primary key, we could relax
     * this restriction.  But it doesn't currently seem worth expending extra
     * effort to do so.)
     */
    else if IsA(node, T_WindowFunc) {
        if max_parallel_hazard_test(PROPARALLEL_RESTRICTED as c_char, context) {
            return true;
        }
    }
    /*
     * As a notational convenience for callers, look through RestrictInfo.
     */
    else if IsA(node, T_RestrictInfo) {
        let rinfo: *mut RestrictInfo = node as *mut RestrictInfo;

        return max_parallel_hazard_walker((*rinfo).clause as *mut Node, context);
    }
    /*
     * Really we should not see SubLink during a max_interesting == restricted
     * scan, but if we do, return true.
     */
    else if IsA(node, T_SubLink) {
        if max_parallel_hazard_test(PROPARALLEL_RESTRICTED as c_char, context) {
            return true;
        }
    }
    /*
     * Only parallel-safe SubPlans can be sent to workers.  Within the
     * testexpr of the SubPlan, Params representing the output columns of the
     * subplan can be treated as parallel-safe, so temporarily add their IDs
     * to the safe_param_ids list while examining the testexpr.
     */
    else if IsA(node, T_SubPlan) {
        let subplan: *mut SubPlan = node as *mut SubPlan;
        let save_safe_param_ids: *mut List;

        if !(*subplan).parallel_safe
            && max_parallel_hazard_test(PROPARALLEL_RESTRICTED as c_char, context)
        {
            return true;
        }
        save_safe_param_ids = (*context).safe_param_ids;
        (*context).safe_param_ids =
            list_concat_copy((*context).safe_param_ids, (*subplan).paramIds);
        if max_parallel_hazard_walker((*subplan).testexpr, context) {
            return true; /* no need to restore safe_param_ids */
        }
        list_free((*context).safe_param_ids);
        (*context).safe_param_ids = save_safe_param_ids;
        /* we must also check args, but no special Param treatment there */
        if max_parallel_hazard_walker((*subplan).args as *mut Node, context) {
            return true;
        }
        /* don't want to recurse normally, so we're done */
        return false;
    }
    /*
     * We can't pass Params to workers at the moment either, so they are also
     * parallel-restricted, unless they are PARAM_EXTERN Params or are
     * PARAM_EXEC Params listed in safe_param_ids, meaning they could be
     * either generated within workers or can be computed by the leader and
     * then their value can be passed to workers.
     */
    else if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        if (*param).paramkind == PARAM_EXTERN {
            return false;
        }

        if (*param).paramkind != PARAM_EXEC
            || !list_member_int((*context).safe_param_ids, (*param).paramid)
        {
            if max_parallel_hazard_test(PROPARALLEL_RESTRICTED as c_char, context) {
                return true;
            }
        }
        return false; /* nothing to recurse to */
    }
    /*
     * When we're first invoked on a completely unplanned tree, we must
     * recurse into subqueries so to as to locate parallel-unsafe constructs
     * anywhere in the tree.
     */
    else if IsA(node, T_Query) {
        let query: *mut Query = node as *mut Query;

        /* SELECT FOR UPDATE/SHARE must be treated as unsafe */
        if !(*query).rowMarks.is_null() {
            (*context).max_hazard = PROPARALLEL_UNSAFE as c_char;
            return true;
        }

        /* Recurse into subselects */
        return query_tree_walker(query, max_parallel_hazard_walker, context, 0);
    }

    /* Recurse to check arguments */
    expression_tree_walker(node, max_parallel_hazard_walker, context)
}

/*****************************************************************************
 *		Check clauses for nonstrict functions
 *****************************************************************************/

/*
 * contain_nonstrict_functions
 *	  Recursively search for nonstrict functions within a clause.
 *
 * Returns true if any nonstrict construct is found --- ie, anything that
 * could produce non-NULL output with a NULL input.
 *
 * The idea here is that the caller has verified that the expression contains
 * one or more Var or Param nodes (as appropriate for the caller's need), and
 * now wishes to prove that the expression result will be NULL if any of these
 * inputs is NULL.  If we return false, then the proof succeeded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_nonstrict_functions(clause: *mut Node) -> bool {
    contain_nonstrict_functions_walker(clause, null_mut::<c_void>())
}

/* extern "C": check_functions_in_node calls it through a function pointer */
#[allow(unused_variables)]
unsafe extern "C" fn contain_nonstrict_functions_checker(
    func_id: Oid,
    context: *mut c_void,
) -> bool {
    !func_strict(func_id)
}

#[allow(clippy::if_same_then_else)] /* as the C has it */
unsafe extern "C" fn contain_nonstrict_functions_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Aggref) {
        /* an aggregate could return non-null with null input */
        return true;
    } else if IsA(node, T_GroupingFunc) {
        /*
         * A GroupingFunc doesn't evaluate its arguments, and therefore must
         * be treated as nonstrict.
         */
        return true;
    } else if IsA(node, T_WindowFunc) {
        /* a window function could return non-null with null input */
        return true;
    } else if IsA(node, T_SubscriptingRef) {
        let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;
        let sbsroutines: *const SubscriptRoutines;

        /* Subscripting assignment is always presumed nonstrict */
        if !(*sbsref).refassgnexpr.is_null() {
            return true;
        }
        /* Otherwise we must look up the subscripting support methods */
        sbsroutines = getSubscriptingRoutines((*sbsref).refcontainertype, null_mut());
        if !(!sbsroutines.is_null() && (*sbsroutines).fetch_strict) {
            return true;
        }
        /* else fall through to check args */
    } else if IsA(node, T_DistinctExpr) {
        /* IS DISTINCT FROM is inherently non-strict */
        return true;
    } else if IsA(node, T_NullIfExpr) {
        /* NULLIF is inherently non-strict */
        return true;
    } else if IsA(node, T_ScalarArrayOpExpr) {
        let expr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;

        if !is_strict_saop(expr, false) {
            return true;
        }
        /* else fall through to check args */
    } else if IsA(node, T_BoolExpr) {
        let expr: *mut BoolExpr = node as *mut BoolExpr;

        match (*expr).boolop {
            AND_EXPR | OR_EXPR => {
                /* AND, OR are inherently non-strict */
                return true;
            }
            _ => {}
        }
    } else if IsA(node, T_SubLink) {
        /* In some cases a sublink might be strict, but in general not */
        return true;
    } else if IsA(node, T_SubPlan) {
        return true;
    } else if IsA(node, T_AlternativeSubPlan) {
        return true;
    } else if IsA(node, T_FieldStore) {
        return true;
    } else if IsA(node, T_CoerceViaIO) {
        /*
         * CoerceViaIO is strict regardless of whether the I/O functions are,
         * so we should skip check_functions_in_node() and just fall through
         * to check the arguments.
         */
    } else if IsA(node, T_ArrayCoerceExpr) {
        /*
         * ArrayCoerceExpr is strict at the array level, regardless of what
         * the per-element expression is; so we should ignore elemexpr and
         * recurse only into the arg.
         */
        return contain_nonstrict_functions_walker(
            (*(node as *mut ArrayCoerceExpr)).arg as *mut Node,
            context,
        );
    } else if IsA(node, T_CaseExpr) {
        return true;
    } else if IsA(node, T_ArrayExpr) {
        return true;
    } else if IsA(node, T_RowExpr) {
        return true;
    } else if IsA(node, T_RowCompareExpr) {
        return true;
    } else if IsA(node, T_CoalesceExpr) {
        return true;
    } else if IsA(node, T_MinMaxExpr) {
        return true;
    } else if IsA(node, T_XmlExpr) {
        return true;
    } else if IsA(node, T_NullTest) {
        return true;
    } else if IsA(node, T_BooleanTest) {
        return true;
    } else if IsA(node, T_JsonConstructorExpr) {
        return true;
    } else {
        /* Check other function-containing nodes */
        if check_functions_in_node(node, Some(contain_nonstrict_functions_checker), context) {
            return true;
        }
    }

    expression_tree_walker(node, contain_nonstrict_functions_walker, context)
}

/*****************************************************************************
 *		Check clauses for Params
 *****************************************************************************/

/*
 * contain_exec_param
 *	  Recursively search for PARAM_EXEC Params within a clause.
 *
 * Returns true if the clause contains any PARAM_EXEC Param with a paramid
 * appearing in the given list of Param IDs.  Does not descend into
 * subqueries!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_exec_param(clause: *mut Node, param_ids: *mut List) -> bool {
    contain_exec_param_walker(clause, param_ids)
}

unsafe extern "C" fn contain_exec_param_walker(node: *mut Node, param_ids: *mut List) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Param) {
        let p: *mut Param = node as *mut Param;

        if (*p).paramkind == PARAM_EXEC && list_member_int(param_ids, (*p).paramid) {
            return true;
        }
    }
    expression_tree_walker(node, contain_exec_param_walker, param_ids)
}

/*****************************************************************************
 *		Check clauses for context-dependent nodes
 *****************************************************************************/

/*
 * contain_context_dependent_node
 *	  Recursively search for context-dependent nodes within a clause.
 *
 * CaseTestExpr nodes must appear directly within the corresponding CaseExpr,
 * not nested within another one, or they'll see the wrong test value.  If one
 * appears "bare" in the arguments of a SQL function, then we can't inline the
 * SQL function for fear of creating such a situation.  The same applies for
 * CaseTestExpr used within the elemexpr of an ArrayCoerceExpr or the coercion
 * of a JsonConstructorExpr.
 *
 * CoerceToDomainValue would have the same issue if domain CHECK expressions
 * could get inlined into larger expressions, but presently that's impossible.
 * Still, it might be allowed in future, or other node types with similar
 * issues might get invented.  So give this function a generic name, and set
 * up the recursion state to allow multiple flag bits.
 */
unsafe fn contain_context_dependent_node(clause: *mut Node) -> bool {
    let mut flags: c_int = 0;

    contain_context_dependent_node_walker(clause, &raw mut flags)
}

const CCDN_CASETESTEXPR_OK: c_int = 0x0001; /* CaseTestExpr okay here? */

unsafe extern "C" fn contain_context_dependent_node_walker(
    node: *mut Node,
    flags: *mut c_int,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_CaseTestExpr) {
        return (*flags & CCDN_CASETESTEXPR_OK) == 0;
    } else if IsA(node, T_CaseExpr) {
        let caseexpr: *mut CaseExpr = node as *mut CaseExpr;

        /*
         * If this CASE doesn't have a test expression, then it doesn't create
         * a context in which CaseTestExprs should appear, so just fall
         * through and treat it as a generic expression node.
         */
        if !(*caseexpr).arg.is_null() {
            let save_flags: c_int = *flags;
            let res: bool;

            /*
             * Note: in principle, we could distinguish the various sub-parts
             * of a CASE construct and set the flag bit only for some of them,
             * since we are only expecting CaseTestExprs to appear in the
             * "expr" subtree of the CaseWhen nodes.  But it doesn't really
             * seem worth any extra code.  If there are any bare CaseTestExprs
             * elsewhere in the CASE, something's wrong already.
             */
            *flags |= CCDN_CASETESTEXPR_OK;
            res = expression_tree_walker(node, contain_context_dependent_node_walker, flags);
            *flags = save_flags;
            return res;
        }
    } else if IsA(node, T_ArrayCoerceExpr) {
        let ac: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;
        let save_flags: c_int;
        let res: bool;

        /* Check the array expression */
        if contain_context_dependent_node_walker((*ac).arg as *mut Node, flags) {
            return true;
        }

        /* Check the elemexpr, which is allowed to contain CaseTestExpr */
        save_flags = *flags;
        *flags |= CCDN_CASETESTEXPR_OK;
        res = contain_context_dependent_node_walker((*ac).elemexpr as *mut Node, flags);
        *flags = save_flags;
        return res;
    } else if IsA(node, T_JsonConstructorExpr) {
        let jce: *mut JsonConstructorExpr = node as *mut JsonConstructorExpr;
        let save_flags: c_int;
        let res: bool;

        /* Check the args and func expressions */
        if contain_context_dependent_node_walker((*jce).args as *mut Node, flags) {
            return true;
        }
        if contain_context_dependent_node_walker((*jce).func as *mut Node, flags) {
            return true;
        }

        /* Check the coercion, which is allowed to contain CaseTestExpr */
        save_flags = *flags;
        *flags |= CCDN_CASETESTEXPR_OK;
        res = contain_context_dependent_node_walker((*jce).coercion as *mut Node, flags);
        *flags = save_flags;
        return res;
    }
    expression_tree_walker(node, contain_context_dependent_node_walker, flags)
}

/*****************************************************************************
 *		  Check clauses for Vars passed to non-leakproof functions
 *****************************************************************************/

/*
 * contain_leaked_vars
 *		Recursively scan a clause to discover whether it contains any Var
 *		nodes (of the current query level) that are passed as arguments to
 *		leaky functions.
 *
 * Returns true if the clause contains any non-leakproof functions that are
 * passed Var nodes of the current query level, and which might therefore leak
 * data.  Such clauses must be applied after any lower-level security barrier
 * clauses.
 *
 * We might find a leaky function that is passed a CaseTestExpr or internal
 * Param.  Those cases are dangerous since the CaseTestExpr or Param might
 * represent the value of a Var.  We do not go to the trouble of figuring
 * out whether it actually does; we just deem the clause leaky.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_leaked_vars(clause: *mut Node) -> bool {
    contain_leaked_vars_walker(clause, null_mut::<c_void>())
}

/* extern "C": check_functions_in_node calls it through a function pointer */
#[allow(unused_variables)]
unsafe extern "C" fn contain_leaked_vars_checker(func_id: Oid, context: *mut c_void) -> bool {
    !get_func_leakproof(func_id)
}

unsafe extern "C" fn contain_leaked_vars_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }

    match nodeTag(node) {
        T_Var | T_Const | T_Param | T_ArrayExpr | T_FieldSelect | T_FieldStore | T_NamedArgExpr
        | T_BoolExpr | T_RelabelType | T_CollateExpr | T_CaseExpr | T_CaseTestExpr | T_RowExpr
        | T_SQLValueFunction | T_NullTest | T_BooleanTest | T_NextValueExpr | T_ReturningExpr
        | T_List => {
            /*
             * We know these node types don't contain function calls; but
             * something further down in the node tree might.
             */
        }

        T_FuncExpr | T_OpExpr | T_DistinctExpr | T_NullIfExpr | T_ScalarArrayOpExpr
        | T_CoerceViaIO | T_ArrayCoerceExpr => {
            /*
             * If node contains a leaky function call, and there's any Var or
             * Var-representative node underneath it, reject.
             */
            if check_functions_in_node(node, Some(contain_leaked_vars_checker), context)
                && contain_var_or_representative(node)
            {
                return true;
            }
        }

        T_SubscriptingRef => {
            let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;
            let sbsroutines: *const SubscriptRoutines;

            /* Consult the subscripting support method info */
            sbsroutines = getSubscriptingRoutines((*sbsref).refcontainertype, null_mut());
            if sbsroutines.is_null()
                || !(if !(*sbsref).refassgnexpr.is_null() {
                    (*sbsroutines).store_leakproof
                } else {
                    (*sbsroutines).fetch_leakproof
                })
            {
                /* Node is leaky, so reject if it contains Vars */
                if contain_var_or_representative(node) {
                    return true;
                }
            }
        }

        T_RowCompareExpr => {
            /*
             * It's worth special-casing this because a leaky comparison
             * function only compromises one pair of row elements, which
             * might not contain Vars while others do.
             */
            let rcexpr: *mut RowCompareExpr = node as *mut RowCompareExpr;
            let mut opid: *mut ListCell;
            let mut larg: *mut ListCell;
            let mut rarg: *mut ListCell;

            forthree!(
                opid,
                (*rcexpr).opnos,
                larg,
                (*rcexpr).largs,
                rarg,
                (*rcexpr).rargs,
                {
                    let funcid: Oid = get_opcode(lfirst_oid(opid));

                    if !get_func_leakproof(funcid)
                        && (contain_var_or_representative(*lfirst(larg) as *mut Node)
                            || contain_var_or_representative(*lfirst(rarg) as *mut Node))
                    {
                        return true;
                    }
                }
            );
        }

        T_MinMaxExpr => {
            /*
             * MinMaxExpr is leakproof if the comparison function it calls
             * is leakproof.
             */
            let minmaxexpr: *mut MinMaxExpr = node as *mut MinMaxExpr;
            let typentry: *mut TypeCacheEntry;
            let leakproof: bool;

            /* Look up the btree comparison function for the datatype */
            typentry = lookup_type_cache((*minmaxexpr).minmaxtype, TYPECACHE_CMP_PROC);
            if OidIsValid((*typentry).cmp_proc) {
                leakproof = get_func_leakproof((*typentry).cmp_proc);
            } else {
                /*
                 * The executor will throw an error, but here we just
                 * treat the missing function as leaky.
                 */
                leakproof = false;
            }

            if !leakproof && contain_var_or_representative((*minmaxexpr).args as *mut Node) {
                return true;
            }
        }

        T_CurrentOfExpr => {
            /*
             * WHERE CURRENT OF doesn't contain leaky function calls.
             * Moreover, it is essential that this is considered non-leaky,
             * since the planner must always generate a TID scan when CURRENT
             * OF is present -- cf. cost_tidscan.
             */
            return false;
        }

        _ => {
            /*
             * If we don't recognize the node tag, assume it might be leaky.
             * This prevents an unexpected security hole if someone adds a new
             * node type that can call a function.
             */
            return true;
        }
    }
    expression_tree_walker(node, contain_leaked_vars_walker, context)
}

/*****************************************************************************
 *		  Nullability analysis
 *****************************************************************************/

/*
 * find_nonnullable_rels
 *		Determine which base rels are forced nonnullable by given clause.
 *
 * Returns the set of all Relids that are referenced in the clause in such
 * a way that the clause cannot possibly return TRUE if any of these Relids
 * is an all-NULL row.  (It is OK to err on the side of conservatism; hence
 * the analysis here is simplistic.)
 *
 * The semantics here are subtly different from contain_nonstrict_functions:
 * that function is concerned with NULL results from arbitrary expressions,
 * but here we assume that the input is a Boolean expression, and wish to
 * see if NULL inputs will provably cause a FALSE-or-NULL result.  We expect
 * the expression to have been AND/OR flattened and converted to implicit-AND
 * format.
 *
 * Note: this function is largely duplicative of find_nonnullable_vars().
 * The reason not to simplify this function into a thin wrapper around
 * find_nonnullable_vars() is that the tested conditions really are different:
 * a clause like "t1.v1 IS NOT NULL OR t1.v2 IS NOT NULL" does not prove
 * that either v1 or v2 can't be NULL, but it does prove that the t1 row
 * as a whole can't be all-NULL.  Also, the behavior for PHVs is different.
 *
 * top_level is true while scanning top-level AND/OR structure; here, showing
 * the result is either FALSE or NULL is good enough.  top_level is false when
 * we have descended below a NOT or a strict function: now we must be able to
 * prove that the subexpression goes to NULL.
 *
 * We don't use expression_tree_walker here because we don't want to descend
 * through very many kinds of nodes; only the ones we can be sure are strict.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_nonnullable_rels(clause: *mut Node) -> Relids {
    find_nonnullable_rels_walker(clause, true)
}

unsafe fn find_nonnullable_rels_walker(node: *mut Node, top_level: bool) -> Relids {
    pg_func!(find_nonnullable_rels_walker);
    let mut result: Relids = null_mut();
    let mut l: *mut ListCell;

    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == 0 {
            result = bms_make_singleton((*var).varno);
        }
    } else if IsA(node, T_List) {
        /*
         * At top level, we are examining an implicit-AND list: if any of the
         * arms produces FALSE-or-NULL then the result is FALSE-or-NULL. If
         * not at top level, we are examining the arguments of a strict
         * function: if any of them produce NULL then the result of the
         * function must be NULL.  So in both cases, the set of nonnullable
         * rels is the union of those found in the arms, and we pass down the
         * top_level flag unmodified.
         */
        foreach!(l, node as *mut List, {
            result = bms_join(
                result,
                find_nonnullable_rels_walker(*lfirst(l) as *mut Node, top_level),
            );
        });
    } else if IsA(node, T_FuncExpr) {
        let expr: *mut FuncExpr = node as *mut FuncExpr;

        if func_strict((*expr).funcid) {
            result = find_nonnullable_rels_walker((*expr).args as *mut Node, false);
        }
    } else if IsA(node, T_OpExpr) {
        let expr: *mut OpExpr = node as *mut OpExpr;

        set_opfuncid(expr);
        if func_strict((*expr).opfuncid) {
            result = find_nonnullable_rels_walker((*expr).args as *mut Node, false);
        }
    } else if IsA(node, T_ScalarArrayOpExpr) {
        let expr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;

        if is_strict_saop(expr, top_level) {
            result = find_nonnullable_rels_walker((*expr).args as *mut Node, false);
        }
    } else if IsA(node, T_BoolExpr) {
        let expr: *mut BoolExpr = node as *mut BoolExpr;

        /*
         * The C's AND_EXPR case falls through to OR_EXPR's below top level;
         * the two are one arm here, with AND's top-level test first.
         */
        match (*expr).boolop {
            AND_EXPR | OR_EXPR => 'case: {
                if (*expr).boolop == AND_EXPR {
                    /* At top level we can just recurse (to the List case) */
                    if top_level {
                        result = find_nonnullable_rels_walker((*expr).args as *mut Node, top_level);
                        break 'case;
                    }

                    /*
                     * Below top level, even if one arm produces NULL, the result
                     * could be FALSE (hence not NULL).  However, if *all* the
                     * arms produce NULL then the result is NULL, so we can take
                     * the intersection of the sets of nonnullable rels, just as
                     * for OR.  Fall through to share code.
                     */
                }

                /*
                 * OR is strict if all of its arms are, so we can take the
                 * intersection of the sets of nonnullable rels for each arm.
                 * This works for both values of top_level.
                 */
                foreach!(l, (*expr).args, {
                    let subresult: Relids;

                    subresult = find_nonnullable_rels_walker(*lfirst(l) as *mut Node, top_level);
                    if result.is_null() {
                        /* first subresult? */
                        result = subresult;
                    } else {
                        result = bms_int_members(result, subresult);
                    }

                    /*
                     * If the intersection is empty, we can stop looking. This
                     * also justifies the test for first-subresult above.
                     */
                    if bms_is_empty(result) {
                        break;
                    }
                });
            }
            NOT_EXPR => {
                /* NOT will return null if its arg is null */
                result = find_nonnullable_rels_walker((*expr).args as *mut Node, false);
            }
            _ => {
                elog!(ERROR, "unrecognized boolop: %d", (*expr).boolop as c_int);
            }
        }
    } else if IsA(node, T_RelabelType) {
        let expr: *mut RelabelType = node as *mut RelabelType;

        result = find_nonnullable_rels_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_CoerceViaIO) {
        /* not clear this is useful, but it can't hurt */
        let expr: *mut CoerceViaIO = node as *mut CoerceViaIO;

        result = find_nonnullable_rels_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_ArrayCoerceExpr) {
        /* ArrayCoerceExpr is strict at the array level; ignore elemexpr */
        let expr: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;

        result = find_nonnullable_rels_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_ConvertRowtypeExpr) {
        /* not clear this is useful, but it can't hurt */
        let expr: *mut ConvertRowtypeExpr = node as *mut ConvertRowtypeExpr;

        result = find_nonnullable_rels_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_CollateExpr) {
        let expr: *mut CollateExpr = node as *mut CollateExpr;

        result = find_nonnullable_rels_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_NullTest) {
        /* IS NOT NULL can be considered strict, but only at top level */
        let expr: *mut NullTest = node as *mut NullTest;

        if top_level && (*expr).nulltesttype == IS_NOT_NULL && !(*expr).argisrow {
            result = find_nonnullable_rels_walker((*expr).arg as *mut Node, false);
        }
    } else if IsA(node, T_BooleanTest) {
        /* Boolean tests that reject NULL are strict at top level */
        let expr: *mut BooleanTest = node as *mut BooleanTest;

        if top_level
            && ((*expr).booltesttype == IS_TRUE
                || (*expr).booltesttype == IS_FALSE
                || (*expr).booltesttype == IS_NOT_UNKNOWN)
        {
            result = find_nonnullable_rels_walker((*expr).arg as *mut Node, false);
        }
    } else if IsA(node, T_SubPlan) {
        let splan: *mut SubPlan = node as *mut SubPlan;

        /*
         * For some types of SubPlan, we can infer strictness from Vars in the
         * testexpr (the LHS of the original SubLink).
         *
         * For ANY_SUBLINK, if the subquery produces zero rows, the result is
         * always FALSE.  If the subquery produces more than one row, the
         * per-row results of the testexpr are combined using OR semantics.
         * Hence ANY_SUBLINK can be strict only at top level, but there it's
         * as strict as the testexpr is.
         *
         * For ROWCOMPARE_SUBLINK, if the subquery produces zero rows, the
         * result is always NULL.  Otherwise, the result is as strict as the
         * testexpr is.  So we can check regardless of top_level.
         *
         * We can't prove anything for other sublink types (in particular,
         * note that ALL_SUBLINK will return TRUE if the subquery is empty).
         */
        if (top_level && (*splan).subLinkType == ANY_SUBLINK)
            || (*splan).subLinkType == ROWCOMPARE_SUBLINK
        {
            result = find_nonnullable_rels_walker((*splan).testexpr, top_level);
        }
    } else if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        /*
         * If the contained expression forces any rels non-nullable, so does
         * the PHV.
         */
        result = find_nonnullable_rels_walker((*phv).phexpr as *mut Node, top_level);

        /*
         * If the PHV's syntactic scope is exactly one rel, it will be forced
         * to be evaluated at that rel, and so it will behave like a Var of
         * that rel: if the rel's entire output goes to null, so will the PHV.
         * (If the syntactic scope is a join, we know that the PHV will go to
         * null if the whole join does; but that is AND semantics while we
         * need OR semantics for find_nonnullable_rels' result, so we can't do
         * anything with the knowledge.)
         */
        if (*phv).phlevelsup == 0 && bms_membership((*phv).phrels) == BMS_SINGLETON {
            result = bms_add_members(result, (*phv).phrels);
        }
    }
    result
}

/*
 * find_nonnullable_vars
 *		Determine which Vars are forced nonnullable by given clause.
 *
 * Returns the set of all level-zero Vars that are referenced in the clause in
 * such a way that the clause cannot possibly return TRUE if any of these Vars
 * is NULL.  (It is OK to err on the side of conservatism; hence the analysis
 * here is simplistic.)
 *
 * The semantics here are subtly different from contain_nonstrict_functions:
 * that function is concerned with NULL results from arbitrary expressions,
 * but here we assume that the input is a Boolean expression, and wish to
 * see if NULL inputs will provably cause a FALSE-or-NULL result.  We expect
 * the expression to have been AND/OR flattened and converted to implicit-AND
 * format (but the results are still good if it wasn't AND/OR flattened).
 *
 * Attnos of the identified Vars are returned in a multibitmapset (a List of
 * Bitmapsets).  List indexes correspond to relids (varnos), while the per-rel
 * Bitmapsets hold varattnos offset by FirstLowInvalidHeapAttributeNumber.
 *
 * top_level is true while scanning top-level AND/OR structure; here, showing
 * the result is either FALSE or NULL is good enough.  top_level is false when
 * we have descended below a NOT or a strict function: now we must be able to
 * prove that the subexpression goes to NULL.
 *
 * We don't use expression_tree_walker here because we don't want to descend
 * through very many kinds of nodes; only the ones we can be sure are strict.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_nonnullable_vars(clause: *mut Node) -> *mut List {
    find_nonnullable_vars_walker(clause, true)
}

unsafe fn find_nonnullable_vars_walker(node: *mut Node, top_level: bool) -> *mut List {
    pg_func!(find_nonnullable_vars_walker);
    let mut result: *mut List = NIL;
    let mut l: *mut ListCell;

    if node.is_null() {
        return NIL;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == 0 {
            result = mbms_add_member(
                result,
                (*var).varno,
                (*var).varattno as c_int - FirstLowInvalidHeapAttributeNumber,
            );
        }
    } else if IsA(node, T_List) {
        /*
         * At top level, we are examining an implicit-AND list: if any of the
         * arms produces FALSE-or-NULL then the result is FALSE-or-NULL. If
         * not at top level, we are examining the arguments of a strict
         * function: if any of them produce NULL then the result of the
         * function must be NULL.  So in both cases, the set of nonnullable
         * vars is the union of those found in the arms, and we pass down the
         * top_level flag unmodified.
         */
        foreach!(l, node as *mut List, {
            result = mbms_add_members(
                result,
                find_nonnullable_vars_walker(*lfirst(l) as *mut Node, top_level),
            );
        });
    } else if IsA(node, T_FuncExpr) {
        let expr: *mut FuncExpr = node as *mut FuncExpr;

        if func_strict((*expr).funcid) {
            result = find_nonnullable_vars_walker((*expr).args as *mut Node, false);
        }
    } else if IsA(node, T_OpExpr) {
        let expr: *mut OpExpr = node as *mut OpExpr;

        set_opfuncid(expr);
        if func_strict((*expr).opfuncid) {
            result = find_nonnullable_vars_walker((*expr).args as *mut Node, false);
        }
    } else if IsA(node, T_ScalarArrayOpExpr) {
        let expr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;

        if is_strict_saop(expr, top_level) {
            result = find_nonnullable_vars_walker((*expr).args as *mut Node, false);
        }
    } else if IsA(node, T_BoolExpr) {
        let expr: *mut BoolExpr = node as *mut BoolExpr;

        /*
         * The C's AND_EXPR case falls through to OR_EXPR's below top level;
         * the two are one arm here, with AND's top-level test first.
         */
        match (*expr).boolop {
            AND_EXPR | OR_EXPR => 'case: {
                if (*expr).boolop == AND_EXPR {
                    /*
                     * At top level we can just recurse (to the List case), since
                     * the result should be the union of what we can prove in each
                     * arm.
                     */
                    if top_level {
                        result = find_nonnullable_vars_walker((*expr).args as *mut Node, top_level);
                        break 'case;
                    }

                    /*
                     * Below top level, even if one arm produces NULL, the result
                     * could be FALSE (hence not NULL).  However, if *all* the
                     * arms produce NULL then the result is NULL, so we can take
                     * the intersection of the sets of nonnullable vars, just as
                     * for OR.  Fall through to share code.
                     */
                }

                /*
                 * OR is strict if all of its arms are, so we can take the
                 * intersection of the sets of nonnullable vars for each arm.
                 * This works for both values of top_level.
                 */
                foreach!(l, (*expr).args, {
                    let subresult: *mut List;

                    subresult = find_nonnullable_vars_walker(*lfirst(l) as *mut Node, top_level);
                    if result == NIL {
                        /* first subresult? */
                        result = subresult;
                    } else {
                        result = mbms_int_members(result, subresult);
                    }

                    /*
                     * If the intersection is empty, we can stop looking. This
                     * also justifies the test for first-subresult above.
                     */
                    if result == NIL {
                        break;
                    }
                });
            }
            NOT_EXPR => {
                /* NOT will return null if its arg is null */
                result = find_nonnullable_vars_walker((*expr).args as *mut Node, false);
            }
            _ => {
                elog!(ERROR, "unrecognized boolop: %d", (*expr).boolop as c_int);
            }
        }
    } else if IsA(node, T_RelabelType) {
        let expr: *mut RelabelType = node as *mut RelabelType;

        result = find_nonnullable_vars_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_CoerceViaIO) {
        /* not clear this is useful, but it can't hurt */
        let expr: *mut CoerceViaIO = node as *mut CoerceViaIO;

        result = find_nonnullable_vars_walker((*expr).arg as *mut Node, false);
    } else if IsA(node, T_ArrayCoerceExpr) {
        /* ArrayCoerceExpr is strict at the array level; ignore elemexpr */
        let expr: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;

        result = find_nonnullable_vars_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_ConvertRowtypeExpr) {
        /* not clear this is useful, but it can't hurt */
        let expr: *mut ConvertRowtypeExpr = node as *mut ConvertRowtypeExpr;

        result = find_nonnullable_vars_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_CollateExpr) {
        let expr: *mut CollateExpr = node as *mut CollateExpr;

        result = find_nonnullable_vars_walker((*expr).arg as *mut Node, top_level);
    } else if IsA(node, T_NullTest) {
        /* IS NOT NULL can be considered strict, but only at top level */
        let expr: *mut NullTest = node as *mut NullTest;

        if top_level && (*expr).nulltesttype == IS_NOT_NULL && !(*expr).argisrow {
            result = find_nonnullable_vars_walker((*expr).arg as *mut Node, false);
        }
    } else if IsA(node, T_BooleanTest) {
        /* Boolean tests that reject NULL are strict at top level */
        let expr: *mut BooleanTest = node as *mut BooleanTest;

        if top_level
            && ((*expr).booltesttype == IS_TRUE
                || (*expr).booltesttype == IS_FALSE
                || (*expr).booltesttype == IS_NOT_UNKNOWN)
        {
            result = find_nonnullable_vars_walker((*expr).arg as *mut Node, false);
        }
    } else if IsA(node, T_SubPlan) {
        let splan: *mut SubPlan = node as *mut SubPlan;

        /* See analysis in find_nonnullable_rels_walker */
        if (top_level && (*splan).subLinkType == ANY_SUBLINK)
            || (*splan).subLinkType == ROWCOMPARE_SUBLINK
        {
            result = find_nonnullable_vars_walker((*splan).testexpr, top_level);
        }
    } else if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        result = find_nonnullable_vars_walker((*phv).phexpr as *mut Node, top_level);
    }
    result
}

/*
 * find_forced_null_vars
 *		Determine which Vars must be NULL for the given clause to return TRUE.
 *
 * This is the complement of find_nonnullable_vars: find the level-zero Vars
 * that must be NULL for the clause to return TRUE.  (It is OK to err on the
 * side of conservatism; hence the analysis here is simplistic.  In fact,
 * we only detect simple "var IS NULL" tests at the top level.)
 *
 * As with find_nonnullable_vars, we return the varattnos of the identified
 * Vars in a multibitmapset.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_forced_null_vars(node: *mut Node) -> *mut List {
    let mut result: *mut List = NIL;
    let var: *mut Var;
    let mut l: *mut ListCell;

    if node.is_null() {
        return NIL;
    }
    /* Check single-clause cases using subroutine */
    var = find_forced_null_var(node);
    if !var.is_null() {
        result = mbms_add_member(
            result,
            (*var).varno,
            (*var).varattno as c_int - FirstLowInvalidHeapAttributeNumber,
        );
    }
    /* Otherwise, handle AND-conditions */
    else if IsA(node, T_List) {
        /*
         * At top level, we are examining an implicit-AND list: if any of the
         * arms produces FALSE-or-NULL then the result is FALSE-or-NULL.
         */
        foreach!(l, node as *mut List, {
            result = mbms_add_members(result, find_forced_null_vars(*lfirst(l) as *mut Node));
        });
    } else if IsA(node, T_BoolExpr) {
        let expr: *mut BoolExpr = node as *mut BoolExpr;

        /*
         * We don't bother considering the OR case, because it's fairly
         * unlikely anyone would write "v1 IS NULL OR v1 IS NULL". Likewise,
         * the NOT case isn't worth expending code on.
         */
        if (*expr).boolop == AND_EXPR {
            /* At top level we can just recurse (to the List case) */
            result = find_forced_null_vars((*expr).args as *mut Node);
        }
    }
    result
}

/*
 * find_forced_null_var
 *		Return the Var forced null by the given clause, or NULL if it's
 *		not an IS NULL-type clause.  For success, the clause must enforce
 *		*only* nullness of the particular Var, not any other conditions.
 *
 * This is just the single-clause case of find_forced_null_vars(), without
 * any allowance for AND conditions.  It's used by prepjointree.c on
 * individual qual clauses.  The reason for not just applying
 * find_forced_null_vars() is that if an AND of an IS NULL clause with
 * something else were to somehow survive AND/OR flattening, prepjointree.c
 * might get fooled into discarding the whole clause when only the IS NULL
 * part of it had been proved redundant.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_forced_null_var(node: *mut Node) -> *mut Var {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_NullTest) {
        /* check for var IS NULL */
        let expr: *mut NullTest = node as *mut NullTest;

        if (*expr).nulltesttype == IS_NULL && !(*expr).argisrow {
            let var: *mut Var = (*expr).arg as *mut Var;

            if !var.is_null() && IsA(var, T_Var) && (*var).varlevelsup == 0 {
                return var;
            }
        }
    } else if IsA(node, T_BooleanTest) {
        /* var IS UNKNOWN is equivalent to var IS NULL */
        let expr: *mut BooleanTest = node as *mut BooleanTest;

        if (*expr).booltesttype == IS_UNKNOWN {
            let var: *mut Var = (*expr).arg as *mut Var;

            if !var.is_null() && IsA(var, T_Var) && (*var).varlevelsup == 0 {
                return var;
            }
        }
    }
    null_mut()
}

/*
 * query_outputs_are_not_nullable
 *		Returns TRUE if the output values of the Query are certainly not NULL.
 *		All output columns must return non-NULL to answer TRUE.
 *
 * The reason this takes a Query, and not just an individual tlist expression,
 * is so that we can make use of the query's WHERE/ON clauses to prove it does
 * not return nulls.
 *
 * In current usage, the passed sub-Query hasn't yet been through any planner
 * processing.  This means that applying find_nonnullable_vars() to its WHERE
 * clauses isn't really ideal: for lack of const-simplification, we might be
 * unable to prove not-nullness in some cases where we could have proved it
 * afterwards.  However, we should not get any false positive results.
 *
 * Like the other forms of nullability analysis above, we can err on the
 * side of conservatism: if we're not sure, it's okay to return FALSE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_outputs_are_not_nullable(query: *mut Query) -> bool {
    /* uninitialized in the C (MemSet below zeroes it) */
    let mut subroot: PlannerInfo = core::mem::zeroed();
    let mut safe_quals: *mut List = NIL;
    let mut nonnullable_vars: *mut List = NIL;
    let mut computed_nonnullable_vars: bool = false;

    /*
     * If the query contains set operations, punt.  The set ops themselves
     * couldn't introduce nulls that weren't in their inputs, but the tlist
     * present in the top-level query is just dummy and won't give us useful
     * info.  We could get an answer by recursing to examine each leaf query,
     * but for the moment it doesn't seem worth the extra complication.
     */
    if !(*query).setOperations.is_null() {
        return false;
    }

    /*
     * If the query contains grouping sets, punt.  Grouping sets can introduce
     * NULL values, and we currently lack the PlannerInfo needed to flatten
     * grouping Vars in the query's outputs.
     */
    if !(*query).groupingSets.is_null() {
        return false;
    }

    /*
     * We need a PlannerInfo to pass to expr_is_nonnullable.  Fortunately, we
     * can cons up an entirely dummy one, because only the "parse" link in the
     * struct is used by expr_is_nonnullable.
     */
    MemSet(&raw mut subroot, 0, size_of::<PlannerInfo>());
    subroot.parse = query;

    /*
     * Examine each targetlist entry to prove that it can't produce NULL.
     */
    foreach_node!(
        TargetEntry,
        T_TargetEntry,
        tle,
        tle__state,
        (*query).targetList,
        {
            let mut expr: *mut Expr = (*tle).expr;

            /* Resjunk columns can be ignored: they don't produce output values */
            if (*tle).resjunk {
                continue;
            }

            /*
             * Look through binary relabelings, since we know those don't
             * introduce nulls.
             */
            while !expr.is_null() && IsA(expr, T_RelabelType) {
                expr = (*(expr as *mut RelabelType)).arg;
            }

            if expr.is_null() {
                /* paranoia */
                return false;
            }

            /*
             * Since the subquery hasn't yet been through expression
             * preprocessing, we must explicitly flatten grouping Vars and join
             * alias Vars in the given expression.  Note that flatten_group_exprs
             * must be applied before flatten_join_alias_vars, as grouping Vars
             * can wrap join alias Vars.
             *
             * We must also apply flatten_join_alias_vars to the quals extracted
             * by find_subquery_safe_quals.  We do not need to apply
             * flatten_group_exprs to these quals, though, because grouping Vars
             * cannot appear in jointree quals.
             */

            /*
             * We have verified that the query does not contain grouping sets,
             * meaning the grouping Vars will not have varnullingrels that need
             * preserving, so it's safe to use NULL as the root here.
             */
            if (*query).hasGroupRTE {
                expr = flatten_group_exprs(null_mut(), query, expr as *mut Node) as *mut Expr;
            }

            /*
             * We won't be dealing with arbitrary expressions, so it's safe to use
             * NULL as the root, so long as adjust_standard_join_alias_expression
             * can handle everything the parser would make as a join alias
             * expression.
             */
            expr = flatten_join_alias_vars(null_mut(), query, expr as *mut Node) as *mut Expr;

            /*
             * Check to see if the expr cannot be NULL.  Since we're on a raw
             * parse tree, we need to look up the not-null constraints from the
             * system catalogs.
             */
            if expr_is_nonnullable(&raw mut subroot, expr, NOTNULL_SOURCE_CATALOG) {
                continue;
            }

            /* Note we can only prove things about this query's own Vars */
            if IsA(expr, T_Var) && (*(expr as *mut Var)).varlevelsup == 0 {
                let var: *mut Var = expr as *mut Var;

                /*
                 * For a plain Var, even if that didn't work, we can conclude that
                 * the Var is not nullable if find_nonnullable_vars can find a
                 * "var IS NOT NULL" or similarly strict condition among the quals
                 * on non-outerjoined-rels.  Compute the list of Vars having such
                 * quals if we didn't already.
                 */
                if !computed_nonnullable_vars {
                    find_subquery_safe_quals((*query).jointree as *mut Node, &raw mut safe_quals);
                    safe_quals = flatten_join_alias_vars(null_mut(), query, safe_quals as *mut Node)
                        as *mut List;
                    nonnullable_vars = find_nonnullable_vars(safe_quals as *mut Node);
                    computed_nonnullable_vars = true;
                }

                if !mbms_is_member(
                    (*var).varno,
                    (*var).varattno as c_int - FirstLowInvalidHeapAttributeNumber,
                    nonnullable_vars,
                ) {
                    return false; /* we failed to prove the Var non-null */
                }
            } else {
                /* Punt otherwise */
                return false;
            }
        }
    );

    true
}

/*
 * find_subquery_safe_quals
 *		Traverse jointree to locate quals on non-outerjoined-rels.
 *
 * We locate all WHERE and JOIN/ON quals that constrain the rels that are not
 * below the nullable side of any outer join, and add them to the *safe_quals
 * list (forming a list with implicit-AND semantics).  These quals can be used
 * to prove non-nullability of the subquery's outputs.
 *
 * Top-level caller must initialize *safe_quals to NIL.
 */
unsafe fn find_subquery_safe_quals(jtnode: *mut Node, safe_quals: *mut *mut List) {
    pg_func!(find_subquery_safe_quals);

    if jtnode.is_null() {
        return;
    }
    if IsA(jtnode, T_RangeTblRef) {
        /* Leaf node: nothing to do */
        return;
    } else if IsA(jtnode, T_FromExpr) {
        let f: *mut FromExpr = jtnode as *mut FromExpr;

        /* All elements of the FROM list are allowable */
        foreach_ptr!(Node, child_node, child_node__state, (*f).fromlist, {
            find_subquery_safe_quals(child_node, safe_quals);
        });
        /* ... and its WHERE quals are too */
        if !(*f).quals.is_null() {
            *safe_quals = lappend(*safe_quals, (*f).quals as *mut c_void);
        }
    } else if IsA(jtnode, T_JoinExpr) {
        let j: *mut JoinExpr = jtnode as *mut JoinExpr;

        match (*j).jointype {
            JOIN_INNER => {
                /* visit both children */
                find_subquery_safe_quals((*j).larg, safe_quals);
                find_subquery_safe_quals((*j).rarg, safe_quals);
                /* and grab the ON quals too */
                if !(*j).quals.is_null() {
                    *safe_quals = lappend(*safe_quals, (*j).quals as *mut c_void);
                }
            }

            JOIN_LEFT | JOIN_SEMI | JOIN_ANTI => {
                /*
                 * Only the left input is possibly non-nullable; furthermore,
                 * the quals of this join don't constrain the left input.
                 * Note: we probably can't see SEMI or ANTI joins at this
                 * point, but if we do, we can treat them like LEFT joins.
                 */
                find_subquery_safe_quals((*j).larg, safe_quals);
            }

            JOIN_RIGHT => {
                /* Reverse of the above case */
                find_subquery_safe_quals((*j).rarg, safe_quals);
            }

            JOIN_FULL => { /* Neither side is non-nullable, so stop descending */ }

            _ => {
                elog!(ERROR, "unrecognized join type: %d", (*j).jointype as c_int);
            }
        }
    } else {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag(jtnode) as c_int
        );
    }
}

/*
 * Can we treat a ScalarArrayOpExpr as strict?
 *
 * If "falseOK" is true, then a "false" result can be considered strict,
 * else we need to guarantee an actual NULL result for NULL input.
 *
 * "foo op ALL array" is strict if the op is strict *and* we can prove
 * that the array input isn't an empty array.  We can check that
 * for the cases of an array constant and an ARRAY[] construct.
 *
 * "foo op ANY array" is strict in the falseOK sense if the op is strict.
 * If not falseOK, the test is the same as for "foo op ALL array".
 */
unsafe fn is_strict_saop(expr: *mut ScalarArrayOpExpr, falseOK: bool) -> bool {
    let rightop: *mut Node;

    /* The contained operator must be strict. */
    set_sa_opfuncid(expr);
    if !func_strict((*expr).opfuncid) {
        return false;
    }
    /* If ANY and falseOK, that's all we need to check. */
    if (*expr).useOr && falseOK {
        return true;
    }
    /* Else, we have to see if the array is provably non-empty. */
    Assert!(list_length((*expr).args) == 2);
    rightop = *lsecond((*expr).args) as *mut Node;
    if !rightop.is_null() && IsA(rightop, T_Const) {
        let arraydatum: Datum = (*(rightop as *mut Const)).constvalue;
        let arrayisnull: bool = (*(rightop as *mut Const)).constisnull;
        let arrayval: *mut ArrayType;
        let nitems: c_int;

        if arrayisnull {
            return false;
        }
        arrayval = DatumGetArrayTypeP(arraydatum);
        nitems = ArrayGetNItems(ARR_NDIM(arrayval), ARR_DIMS(arrayval));
        if nitems > 0 {
            return true;
        }
    } else if !rightop.is_null() && IsA(rightop, T_ArrayExpr) {
        let arrayexpr: *mut ArrayExpr = rightop as *mut ArrayExpr;

        if (*arrayexpr).elements != NIL && !(*arrayexpr).multidims {
            return true;
        }
    }
    false
}

/*****************************************************************************
 *		Check for "pseudo-constant" clauses
 *****************************************************************************/

/*
 * is_pseudo_constant_clause
 *	  Detect whether an expression is "pseudo constant", ie, it contains no
 *	  variables of the current query level and no uses of volatile functions.
 *	  Such an expr is not necessarily a true constant: it can still contain
 *	  Params and outer-level Vars, not to mention functions whose results
 *	  may vary from one statement to the next.  However, the expr's value
 *	  will be constant over any one scan of the current query, so it can be
 *	  used as, eg, an indexscan key.  (Actually, the condition for indexscan
 *	  keys is weaker than this; see is_pseudo_constant_for_index().)
 *
 * CAUTION: this function omits to test for one very important class of
 * not-constant expressions, namely aggregates (Aggrefs).  In current usage
 * this is only applied to WHERE clauses and so a check for Aggrefs would be
 * a waste of cycles; but be sure to also check contain_agg_clause() if you
 * want to know about pseudo-constness in other contexts.  The same goes
 * for window functions (WindowFuncs).
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* as the C has it */
pub unsafe extern "C" fn is_pseudo_constant_clause(clause: *mut Node) -> bool {
    /*
     * We could implement this check in one recursive scan.  But since the
     * check for volatile functions is both moderately expensive and unlikely
     * to fail, it seems better to look for Vars first and only check for
     * volatile functions if we find no Vars.
     */
    if !contain_var_clause(clause) && !contain_volatile_functions(clause) {
        return true;
    }
    false
}

/*
 * is_pseudo_constant_clause_relids
 *	  Same as above, except caller already has available the var membership
 *	  of the expression; this lets us avoid the contain_var_clause() scan.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* as the C has it */
pub unsafe extern "C" fn is_pseudo_constant_clause_relids(
    clause: *mut Node,
    relids: Relids,
) -> bool {
    if bms_is_empty(relids) && !contain_volatile_functions(clause) {
        return true;
    }
    false
}

/*****************************************************************************
 *																			 *
 *		General clause-manipulating routines								 *
 *																			 *
 *****************************************************************************/

/*
 * NumRelids
 *		(formerly clause_relids)
 *
 * Returns the number of different base relations referenced in 'clause'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NumRelids(root: *mut PlannerInfo, clause: *mut Node) -> c_int {
    let result: c_int;
    let mut varnos: Relids = pull_varnos(root, clause);

    varnos = bms_del_members(varnos, (*root).outer_join_rels);
    result = bms_num_members(varnos);
    bms_free(varnos);
    result
}

/*
 * CommuteOpExpr: commute a binary operator clause
 *
 * XXX the clause is destructively modified!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CommuteOpExpr(clause: *mut OpExpr) {
    pg_func!(CommuteOpExpr);
    let opoid: Oid;
    let temp: *mut Node;

    /* Sanity checks: caller is at fault if these fail */
    if !is_opclause(clause) || list_length((*clause).args) != 2 {
        elog!(ERROR, "cannot commute non-binary-operator clause");
    }

    opoid = get_commutator((*clause).opno);

    if !OidIsValid(opoid) {
        elog!(
            ERROR,
            "could not find commutator for operator %u",
            (*clause).opno
        );
    }

    /*
     * modify the clause in-place!
     */
    (*clause).opno = opoid;
    (*clause).opfuncid = InvalidOid;
    /* opresulttype, opretset, opcollid, inputcollid need not change */

    temp = *linitial((*clause).args) as *mut Node;
    *linitial((*clause).args) = *lsecond((*clause).args);
    *lsecond((*clause).args) = temp as *mut c_void;
}

/*
 * Helper for eval_const_expressions: check that datatype of an attribute
 * is still what it was when the expression was parsed.  This is needed to
 * guard against improper simplification after ALTER COLUMN TYPE.  (XXX we
 * may well need to make similar checks elsewhere?)
 *
 * rowtypeid may come from a whole-row Var, and therefore it can be a domain
 * over composite, but for this purpose we only care about checking the type
 * of a contained field.
 */
unsafe fn rowtype_field_matches(
    rowtypeid: Oid,
    fieldnum: c_int,
    expectedtype: Oid,
    expectedtypmod: int32,
    expectedcollation: Oid,
) -> bool {
    let tupdesc: TupleDesc;
    let attr: Form_pg_attribute;

    /* No issue for RECORD, since there is no way to ALTER such a type */
    if rowtypeid == RECORDOID as Oid {
        return true;
    }
    tupdesc = lookup_rowtype_tupdesc_domain(rowtypeid, -1, false);
    if fieldnum <= 0 || fieldnum > (*tupdesc).natts {
        ReleaseTupleDesc(tupdesc);
        return false;
    }
    attr = TupleDescAttr(tupdesc, fieldnum - 1);
    if (*attr).attisdropped
        || (*attr).atttypid != expectedtype
        || (*attr).atttypmod != expectedtypmod
        || (*attr).attcollation != expectedcollation
    {
        ReleaseTupleDesc(tupdesc);
        return false;
    }
    ReleaseTupleDesc(tupdesc);
    true
}

/*--------------------
 * eval_const_expressions
 *
 * Reduce any recognizably constant subexpressions of the given
 * expression tree, for example "2 + 2" => "4".  More interestingly,
 * we can reduce certain boolean expressions even when they contain
 * non-constant subexpressions: "x OR true" => "true" no matter what
 * the subexpression x is.  (XXX We assume that no such subexpression
 * will have important side-effects, which is not necessarily a good
 * assumption in the presence of user-defined functions; do we need a
 * pg_proc flag that prevents discarding the execution of a function?)
 *
 * We do understand that certain functions may deliver non-constant
 * results even with constant inputs, "nextval()" being the classic
 * example.  Functions that are not marked "immutable" in pg_proc
 * will not be pre-evaluated here, although we will reduce their
 * arguments as far as possible.
 *
 * Whenever a function is eliminated from the expression by means of
 * constant-expression evaluation or inlining, we add the function to
 * root->glob->invalItems.  This ensures the plan is known to depend on
 * such functions, even though they aren't referenced anymore.
 *
 * We assume that the tree has already been type-checked and contains
 * only operators and functions that are reasonable to try to execute.
 *
 * NOTE: "root" can be passed as NULL if the caller never wants to do any
 * Param substitutions nor receive info about inlined functions nor reduce
 * NullTest for Vars to constant true or constant false.
 *
 * NOTE: the planner assumes that this will always flatten nested AND and
 * OR clauses into N-argument form.  See comments in prepqual.c.
 *
 * NOTE: another critical effect is that any function calls that require
 * default arguments will be expanded, and named-argument calls will be
 * converted to positional notation.  The executor won't handle either.
 *--------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn eval_const_expressions(
    root: *mut PlannerInfo,
    node: *mut Node,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: eval_const_expressions_context = core::mem::zeroed();

    if !root.is_null() {
        context.boundParams = (*(*root).glob).boundParams; /* bound Params */
    } else {
        context.boundParams = null_mut();
    }
    context.root = root; /* for inlined-function dependencies */
    context.active_fns = NIL; /* nothing being recursively simplified */
    context.case_val = null_mut(); /* no CASE being examined */
    context.estimate = false; /* safe transformations only */
    eval_const_expressions_mutator(node, &raw mut context)
}

const MIN_ARRAY_SIZE_FOR_HASHED_SAOP: c_int = 9;
/*--------------------
 * convert_saop_to_hashed_saop
 *
 * Recursively search 'node' for ScalarArrayOpExprs and fill in the hash
 * function for any ScalarArrayOpExpr that looks like it would be useful to
 * evaluate using a hash table rather than a linear search.
 *
 * We'll use a hash table if all of the following conditions are met:
 * 1. The 2nd argument of the array contain only Consts.
 * 2. useOr is true or there is a valid negator operator for the
 *	  ScalarArrayOpExpr's opno.
 * 3. There's valid hash function for both left and righthand operands and
 *	  these hash functions are the same.
 * 4. If the array contains enough elements for us to consider it to be
 *	  worthwhile using a hash table rather than a linear search.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert_saop_to_hashed_saop(node: *mut Node) {
    let _ = convert_saop_to_hashed_saop_walker(node, null_mut::<c_void>());
}

#[allow(unused_variables)]
unsafe extern "C" fn convert_saop_to_hashed_saop_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    if node.is_null() {
        return false;
    }

    if IsA(node, T_ScalarArrayOpExpr) {
        let saop: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;
        let leftarg: *mut Node = *linitial((*saop).args) as *mut Node;
        let arrayarg: *mut Node = *lsecond((*saop).args) as *mut Node;
        let mut lefthashfunc: Oid = 0;
        let mut righthashfunc: Oid = 0;

        if !arrayarg.is_null() && IsA(arrayarg, T_Const) && !(*(arrayarg as *mut Const)).constisnull
        {
            if (*saop).useOr {
                if get_op_hash_functions_ext(
                    (*saop).opno,
                    exprType(leftarg),
                    &raw mut lefthashfunc,
                    &raw mut righthashfunc,
                ) && lefthashfunc == righthashfunc
                {
                    let arrdatum: Datum = (*(arrayarg as *mut Const)).constvalue;
                    let arr: *mut ArrayType = DatumGetPointer(arrdatum) as *mut ArrayType;
                    let nitems: c_int;

                    /*
                     * Only fill in the hash functions if the array looks
                     * large enough for it to be worth hashing instead of
                     * doing a linear search.
                     */
                    nitems = ArrayGetNItems(ARR_NDIM(arr), ARR_DIMS(arr));

                    if nitems >= MIN_ARRAY_SIZE_FOR_HASHED_SAOP {
                        /* Looks good. Fill in the hash functions */
                        (*saop).hashfuncid = lefthashfunc;
                    }
                    return false;
                }
            } else {
                /* !saop->useOr */
                let negator: Oid = get_negator((*saop).opno);

                /*
                 * Check if this is a NOT IN using an operator whose negator
                 * is hashable.  If so we can still build a hash table and
                 * just ensure the lookup items are not in the hash table.
                 */
                if OidIsValid(negator)
                    && get_op_hash_functions_ext(
                        negator,
                        exprType(leftarg),
                        &raw mut lefthashfunc,
                        &raw mut righthashfunc,
                    )
                    && lefthashfunc == righthashfunc
                {
                    let arrdatum: Datum = (*(arrayarg as *mut Const)).constvalue;
                    let arr: *mut ArrayType = DatumGetPointer(arrdatum) as *mut ArrayType;
                    let nitems: c_int;

                    /*
                     * Only fill in the hash functions if the array looks
                     * large enough for it to be worth hashing instead of
                     * doing a linear search.
                     */
                    nitems = ArrayGetNItems(ARR_NDIM(arr), ARR_DIMS(arr));

                    if nitems >= MIN_ARRAY_SIZE_FOR_HASHED_SAOP {
                        /* Looks good. Fill in the hash functions */
                        (*saop).hashfuncid = lefthashfunc;

                        /*
                         * Also set the negfuncid.  The executor will need
                         * that to perform hashtable lookups.
                         */
                        (*saop).negfuncid = get_opcode(negator);
                    }
                    return false;
                }
            }
        }
    }

    expression_tree_walker(
        node,
        convert_saop_to_hashed_saop_walker,
        null_mut::<c_void>(),
    )
}

/*--------------------
 * estimate_expression_value
 *
 * This function attempts to estimate the value of an expression for
 * planning purposes.  It is in essence a more aggressive version of
 * eval_const_expressions(): we will perform constant reductions that are
 * not necessarily 100% safe, but are reasonable for estimation purposes.
 *
 * Currently the extra steps that are taken in this mode are:
 * 1. Substitute values for Params, where a bound Param value has been made
 *	  available by the caller of planner(), even if the Param isn't marked
 *	  constant.  This effectively means that we plan using the first supplied
 *	  value of the Param.
 * 2. Fold stable, as well as immutable, functions to constants.
 * 3. Reduce PlaceHolderVar nodes to their contained expressions.
 *--------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn estimate_expression_value(
    root: *mut PlannerInfo,
    node: *mut Node,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: eval_const_expressions_context = core::mem::zeroed();

    context.boundParams = (*(*root).glob).boundParams; /* bound Params */
    /* we do not need to mark the plan as depending on inlined functions */
    context.root = null_mut();
    context.active_fns = NIL; /* nothing being recursively simplified */
    context.case_val = null_mut(); /* no CASE being examined */
    context.estimate = true; /* unsafe transformations OK */
    eval_const_expressions_mutator(node, &raw mut context)
}

/*
 * The generic case in eval_const_expressions_mutator is to recurse using
 * expression_tree_mutator, which will copy the given node unchanged but
 * const-simplify its arguments (if any) as far as possible.  If the node
 * itself does immutable processing, and each of its arguments were reduced
 * to a Const, we can then reduce it to a Const using evaluate_expr.  (Some
 * node types need more complicated logic; for example, a CASE expression
 * might be reducible to a constant even if not all its subtrees are.)
 */
/*
 * #define ece_generic_processing(node) \
 *     expression_tree_mutator((Node *) (node), eval_const_expressions_mutator, \
 *                             context)
 *
 * The macro uses its caller's "context"; the function takes it.
 */
#[inline(always)]
unsafe fn ece_generic_processing<T>(
    node: *mut T,
    context: *mut eval_const_expressions_context,
) -> *mut Node {
    expression_tree_mutator(node as *mut Node, eval_const_expressions_mutator, context)
}

/*
 * Check whether all arguments of the given node were reduced to Consts.
 * By going directly to expression_tree_walker, contain_non_const_walker
 * is not applied to the node itself, only to its children.
 */
/*
 * #define ece_all_arguments_const(node) \
 *     (!expression_tree_walker((Node *) (node), contain_non_const_walker, NULL))
 */
#[inline(always)]
unsafe fn ece_all_arguments_const<T>(node: *mut T) -> bool {
    !expression_tree_walker(
        node as *mut Node,
        contain_non_const_walker,
        null_mut::<c_void>(),
    )
}

/* Generic macro for applying evaluate_expr */
/*
 * #define ece_evaluate_expr(node) \
 *     ((Node *) evaluate_expr((Expr *) (node), \
 *                             exprType((Node *) (node)), \
 *                             exprTypmod((Node *) (node)), \
 *                             exprCollation((Node *) (node))))
 */
#[inline(always)]
unsafe fn ece_evaluate_expr<T>(node: *mut T) -> *mut Node {
    evaluate_expr(
        node as *mut Expr,
        exprType(node as *const Node),
        exprTypmod(node as *const Node),
        exprCollation(node as *const Node),
    ) as *mut Node
}

/*
 * Recursive guts of eval_const_expressions/estimate_expression_value
 */
unsafe extern "C" fn eval_const_expressions_mutator(
    mut node: *mut Node,
    context: *mut eval_const_expressions_context,
) -> *mut Node {
    pg_func!(eval_const_expressions_mutator);

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    if node.is_null() {
        return null_mut();
    }
    match nodeTag(node) {
        T_Param => {
            let param: *mut Param = node as *mut Param;
            let paramLI: ParamListInfo = (*context).boundParams;

            /* Look to see if we've been given a value for this Param */
            if (*param).paramkind == PARAM_EXTERN
                && !paramLI.is_null()
                && (*param).paramid > 0
                && (*param).paramid <= (*paramLI).numParams
            {
                let prm: *mut ParamExternData;
                let mut prmdata = MaybeUninit::<ParamExternData>::uninit();

                /*
                 * Give hook a chance in case parameter is dynamic.  Tell
                 * it that this fetch is speculative, so it should avoid
                 * erroring out if parameter is unavailable.
                 */
                if (*paramLI).paramFetch.is_some() {
                    prm = (*paramLI).paramFetch.unwrap_unchecked()(
                        paramLI,
                        (*param).paramid,
                        true,
                        prmdata.as_mut_ptr(),
                    );
                } else {
                    /* &paramLI->params[param->paramid - 1] */
                    prm = (&raw mut (*paramLI).params)
                        .cast::<ParamExternData>()
                        .offset(((*param).paramid - 1) as isize);
                }

                /*
                 * We don't just check OidIsValid, but insist that the
                 * fetched type match the Param, just in case the hook did
                 * something unexpected.  No need to throw an error here
                 * though; leave that for runtime.
                 */
                if OidIsValid((*prm).ptype) && (*prm).ptype == (*param).paramtype {
                    /* OK to substitute parameter value? */
                    if (*context).estimate || ((*prm).pflags as c_int & PARAM_FLAG_CONST) != 0 {
                        /*
                         * Return a Const representing the param value.
                         * Must copy pass-by-ref datatypes, since the
                         * Param might be in a memory context
                         * shorter-lived than our output plan should be.
                         */
                        let mut typLen: int16 = 0;
                        let mut typByVal: bool = false;
                        let pval: Datum;
                        let con: *mut Const;

                        get_typlenbyval((*param).paramtype, &raw mut typLen, &raw mut typByVal);
                        if (*prm).isnull || typByVal {
                            pval = (*prm).value;
                        } else {
                            pval = datumCopy((*prm).value, typByVal, typLen as c_int);
                        }
                        con = makeConst(
                            (*param).paramtype,
                            (*param).paramtypmod,
                            (*param).paramcollid,
                            typLen as c_int,
                            pval,
                            (*prm).isnull,
                            typByVal,
                        );
                        (*con).location = (*param).location;
                        return con as *mut Node;
                    }
                }
            }

            /*
             * Not replaceable, so just copy the Param (no need to
             * recurse)
             */
            return copyObject(param) as *mut Node;
        }
        T_WindowFunc => {
            let expr: *mut WindowFunc = node as *mut WindowFunc;
            let funcid: Oid = (*expr).winfnoid;
            let mut args: *mut List;
            let aggfilter: *mut Expr;
            let func_tuple: HeapTuple;
            let newexpr: *mut WindowFunc;

            /*
             * We can't really simplify a WindowFunc node, but we mustn't
             * just fall through to the default processing, because we
             * have to apply expand_function_arguments to its argument
             * list.  That takes care of inserting default arguments and
             * expanding named-argument notation.
             */
            func_tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
            if !HeapTupleIsValid(func_tuple) {
                elog!(ERROR, "cache lookup failed for function %u", funcid);
            }

            args = expand_function_arguments((*expr).args, false, (*expr).wintype, func_tuple);

            ReleaseSysCache(func_tuple);

            /* Now, recursively simplify the args (which are a List) */
            args =
                expression_tree_mutator(args as *mut Node, eval_const_expressions_mutator, context)
                    as *mut List;
            /* ... and the filter expression, which isn't */
            aggfilter = eval_const_expressions_mutator((*expr).aggfilter as *mut Node, context)
                as *mut Expr;

            /* And build the replacement WindowFunc node */
            newexpr = makeNode::<WindowFunc>(T_WindowFunc);
            (*newexpr).winfnoid = (*expr).winfnoid;
            (*newexpr).wintype = (*expr).wintype;
            (*newexpr).wincollid = (*expr).wincollid;
            (*newexpr).inputcollid = (*expr).inputcollid;
            (*newexpr).args = args;
            (*newexpr).aggfilter = aggfilter;
            (*newexpr).runCondition = (*expr).runCondition;
            (*newexpr).winref = (*expr).winref;
            (*newexpr).winstar = (*expr).winstar;
            (*newexpr).winagg = (*expr).winagg;
            (*newexpr).ignore_nulls = (*expr).ignore_nulls;
            (*newexpr).location = (*expr).location;

            return newexpr as *mut Node;
        }
        T_FuncExpr => {
            let expr: *mut FuncExpr = node as *mut FuncExpr;
            let mut args: *mut List = (*expr).args;
            let simple: *mut Expr;
            let newexpr: *mut FuncExpr;

            /*
             * Code for op/func reduction is pretty bulky, so split it out
             * as a separate function.  Note: exprTypmod normally returns
             * -1 for a FuncExpr, but not when the node is recognizably a
             * length coercion; we want to preserve the typmod in the
             * eventual Const if so.
             */
            simple = simplify_function(
                (*expr).funcid,
                (*expr).funcresulttype,
                exprTypmod(node),
                (*expr).funccollid,
                (*expr).inputcollid,
                &raw mut args,
                (*expr).funcvariadic,
                true,
                true,
                context,
            );
            if !simple.is_null() {
                /* successfully simplified it */
                return simple as *mut Node;
            }

            /*
             * The expression cannot be simplified any further, so build
             * and return a replacement FuncExpr node using the
             * possibly-simplified arguments.  Note that we have also
             * converted the argument list to positional notation.
             */
            newexpr = makeNode::<FuncExpr>(T_FuncExpr);
            (*newexpr).funcid = (*expr).funcid;
            (*newexpr).funcresulttype = (*expr).funcresulttype;
            (*newexpr).funcretset = (*expr).funcretset;
            (*newexpr).funcvariadic = (*expr).funcvariadic;
            (*newexpr).funcformat = (*expr).funcformat;
            (*newexpr).funccollid = (*expr).funccollid;
            (*newexpr).inputcollid = (*expr).inputcollid;
            (*newexpr).args = args;
            (*newexpr).location = (*expr).location;
            return newexpr as *mut Node;
        }
        T_Aggref => {
            node = ece_generic_processing(node, context);
            if !(*context).root.is_null() {
                return simplify_aggref(node as *mut Aggref, context);
            }
            return node;
        }
        T_OpExpr => {
            let expr: *mut OpExpr = node as *mut OpExpr;
            let mut args: *mut List = (*expr).args;
            let mut simple: *mut Expr;
            let newexpr: *mut OpExpr;

            /*
             * Need to get OID of underlying function.  Okay to scribble
             * on input to this extent.
             */
            set_opfuncid(expr);

            /*
             * Code for op/func reduction is pretty bulky, so split it out
             * as a separate function.
             */
            simple = simplify_function(
                (*expr).opfuncid,
                (*expr).opresulttype,
                -1,
                (*expr).opcollid,
                (*expr).inputcollid,
                &raw mut args,
                false,
                true,
                true,
                context,
            );
            if !simple.is_null() {
                /* successfully simplified it */
                return simple as *mut Node;
            }

            /*
             * If the operator is boolean equality or inequality, we know
             * how to simplify cases involving one constant and one
             * non-constant argument.
             */
            if (*expr).opno == BooleanEqualOperator as Oid
                || (*expr).opno == BooleanNotEqualOperator as Oid
            {
                simple = simplify_boolean_equality((*expr).opno, args) as *mut Expr;
                if !simple.is_null() {
                    /* successfully simplified it */
                    return simple as *mut Node;
                }
            }

            /*
             * The expression cannot be simplified any further, so build
             * and return a replacement OpExpr node using the
             * possibly-simplified arguments.
             */
            newexpr = makeNode::<OpExpr>(T_OpExpr);
            (*newexpr).opno = (*expr).opno;
            (*newexpr).opfuncid = (*expr).opfuncid;
            (*newexpr).opresulttype = (*expr).opresulttype;
            (*newexpr).opretset = (*expr).opretset;
            (*newexpr).opcollid = (*expr).opcollid;
            (*newexpr).inputcollid = (*expr).inputcollid;
            (*newexpr).args = args;
            (*newexpr).location = (*expr).location;
            return newexpr as *mut Node;
        }
        T_DistinctExpr => {
            let expr: *mut DistinctExpr = node as *mut DistinctExpr;
            let mut args: *mut List;
            let mut arg: *mut ListCell;
            let mut has_null_input: bool = false;
            let mut all_null_input: bool = true;
            let mut has_nonconst_input: bool = false;
            let mut has_nullable_nonconst: bool = false;
            let simple: *mut Expr;
            let newexpr: *mut DistinctExpr;

            /*
             * Reduce constants in the DistinctExpr's arguments.  We know
             * args is either NIL or a List node, so we can call
             * expression_tree_mutator directly rather than recursing to
             * self.
             */
            args = expression_tree_mutator(
                (*expr).args as *mut Node,
                eval_const_expressions_mutator,
                context,
            ) as *mut List;

            /*
             * We must do our own check for NULLs because DistinctExpr has
             * different results for NULL input than the underlying
             * operator does.  We also check if any non-constant input is
             * potentially nullable.
             */
            foreach!(arg, args, {
                if IsA(*lfirst(arg), T_Const) {
                    has_null_input |= (*(*lfirst(arg) as *mut Const)).constisnull;
                    all_null_input &= (*(*lfirst(arg) as *mut Const)).constisnull;
                } else {
                    has_nonconst_input = true;
                    all_null_input = false;

                    if !has_nullable_nonconst
                        && !expr_is_nonnullable(
                            (*context).root,
                            *lfirst(arg) as *mut Expr,
                            NOTNULL_SOURCE_HASHTABLE,
                        )
                    {
                        has_nullable_nonconst = true;
                    }
                }
            });

            if !has_nonconst_input {
                /*
                 * All inputs are constants.  We can optimize this out
                 * completely.
                 */

                /* all nulls? then not distinct */
                if all_null_input {
                    return makeBoolConst(false, false);
                }

                /* one null? then distinct */
                if has_null_input {
                    return makeBoolConst(true, false);
                }

                /* otherwise try to evaluate the '=' operator */
                /* (NOT okay to try to inline it, though!) */

                /*
                 * Need to get OID of underlying function.  Okay to
                 * scribble on input to this extent.
                 */
                /* (OpExpr *) expr: DistinctExpr is a typedef of OpExpr */
                set_opfuncid(expr); /* rely on struct equivalence */

                /*
                 * Code for op/func reduction is pretty bulky, so split it
                 * out as a separate function.
                 */
                simple = simplify_function(
                    (*expr).opfuncid,
                    (*expr).opresulttype,
                    -1,
                    (*expr).opcollid,
                    (*expr).inputcollid,
                    &raw mut args,
                    false,
                    false,
                    false,
                    context,
                );
                if !simple.is_null() {
                    /* successfully simplified it */
                    /*
                     * Since the underlying operator is "=", must negate
                     * its result
                     */
                    let csimple: *mut Const = castNode::<Const, Expr>(T_Const, simple);

                    (*csimple).constvalue = BoolGetDatum(!DatumGetBool((*csimple).constvalue));
                    return csimple as *mut Node;
                }
            } else if !has_nullable_nonconst {
                /*
                 * There are non-constant inputs, but since all of them
                 * are proven non-nullable, "IS DISTINCT FROM" semantics
                 * are much simpler.
                 */

                let eqexpr: *mut OpExpr;

                /*
                 * If one input is an explicit NULL constant, and the
                 * other is a non-nullable expression, the result is
                 * always TRUE.
                 */
                if has_null_input {
                    return makeBoolConst(true, false);
                }

                /*
                 * Otherwise, both inputs are known non-nullable.  In this
                 * case, "IS DISTINCT FROM" is equivalent to the standard
                 * inequality operator (usually "<>").  We convert this to
                 * an OpExpr, which is a more efficient representation for
                 * the planner.  It can enable the use of partial indexes
                 * and constraint exclusion.  Furthermore, if the clause
                 * is negated (ie, "IS NOT DISTINCT FROM"), the resulting
                 * "=" operator can allow the planner to use index scans,
                 * merge joins, hash joins, and EC-based qual deductions.
                 */
                eqexpr = makeNode::<OpExpr>(T_OpExpr);
                (*eqexpr).opno = (*expr).opno;
                (*eqexpr).opfuncid = (*expr).opfuncid;
                (*eqexpr).opresulttype = BOOLOID as Oid;
                (*eqexpr).opretset = (*expr).opretset;
                (*eqexpr).opcollid = (*expr).opcollid;
                (*eqexpr).inputcollid = (*expr).inputcollid;
                (*eqexpr).args = args;
                (*eqexpr).location = (*expr).location;

                return eval_const_expressions_mutator(negate_clause(eqexpr as *mut Node), context);
            } else if has_null_input {
                /*
                 * One input is a nullable non-constant expression, and
                 * the other is an explicit NULL constant.  We can
                 * transform this to a NullTest with !argisrow, which is
                 * much more amenable to optimization.
                 */

                let nt: *mut NullTest = makeNode::<NullTest>(T_NullTest);

                (*nt).arg = (if IsA(*linitial(args), T_Const) {
                    *lsecond(args)
                } else {
                    *linitial(args)
                }) as *mut Expr;
                (*nt).nulltesttype = IS_NOT_NULL;

                /*
                 * argisrow = false is correct whether or not arg is
                 * composite
                 */
                (*nt).argisrow = false;
                (*nt).location = (*expr).location;

                return eval_const_expressions_mutator(nt as *mut Node, context);
            }

            /*
             * The expression cannot be simplified any further, so build
             * and return a replacement DistinctExpr node using the
             * possibly-simplified arguments.
             */
            newexpr = makeNode::<DistinctExpr>(T_DistinctExpr);
            (*newexpr).opno = (*expr).opno;
            (*newexpr).opfuncid = (*expr).opfuncid;
            (*newexpr).opresulttype = (*expr).opresulttype;
            (*newexpr).opretset = (*expr).opretset;
            (*newexpr).opcollid = (*expr).opcollid;
            (*newexpr).inputcollid = (*expr).inputcollid;
            (*newexpr).args = args;
            (*newexpr).location = (*expr).location;
            return newexpr as *mut Node;
        }
        T_NullIfExpr => {
            let expr: *mut NullIfExpr;
            let mut arg: *mut ListCell;
            let mut has_nonconst_input: bool = false;

            /* Copy the node and const-simplify its arguments */
            expr = ece_generic_processing(node, context) as *mut NullIfExpr;

            /*
             * If either argument is NULL they can't be equal, so the
             * result is the first argument, relabeled if needed to expose
             * the NULLIF's typmod and collation
             */
            foreach!(arg, (*expr).args, {
                if !IsA(*lfirst(arg), T_Const) {
                    has_nonconst_input = true;
                } else if (*(*lfirst(arg) as *mut Const)).constisnull {
                    return applyRelabelType(
                        *linitial((*expr).args) as *mut Node,
                        (*expr).opresulttype,
                        exprTypmod(node),
                        (*expr).opcollid,
                        COERCE_IMPLICIT_CAST,
                        -1,
                        false,
                    );
                }
            });

            /*
             * Need to get OID of underlying function before checking if
             * the function is OK to evaluate.
             */
            /* (OpExpr *) expr: NullIfExpr is a typedef of OpExpr */
            set_opfuncid(expr);

            if !has_nonconst_input && ece_function_is_safe((*expr).opfuncid, context) {
                return ece_evaluate_expr(expr);
            }

            return expr as *mut Node;
        }
        T_ScalarArrayOpExpr => {
            let saop: *mut ScalarArrayOpExpr;

            /* Copy the node and const-simplify its arguments */
            saop = ece_generic_processing(node, context) as *mut ScalarArrayOpExpr;

            /* Make sure we know underlying function */
            set_sa_opfuncid(saop);

            /*
             * If all arguments are Consts, and it's a safe function, we
             * can fold to a constant
             */
            if ece_all_arguments_const(saop) && ece_function_is_safe((*saop).opfuncid, context) {
                return ece_evaluate_expr(saop);
            }
            return saop as *mut Node;
        }
        T_BoolExpr => {
            let expr: *mut BoolExpr = node as *mut BoolExpr;

            match (*expr).boolop {
                OR_EXPR => {
                    let mut newargs: *mut List;
                    let mut haveNull: bool = false;
                    let mut forceTrue: bool = false;

                    newargs = simplify_or_arguments(
                        (*expr).args,
                        context,
                        &raw mut haveNull,
                        &raw mut forceTrue,
                    );
                    if forceTrue {
                        return makeBoolConst(true, false);
                    }
                    if haveNull {
                        newargs = lappend(newargs, makeBoolConst(false, true) as *mut c_void);
                    }
                    /* If all the inputs are FALSE, result is FALSE */
                    if newargs == NIL {
                        return makeBoolConst(false, false);
                    }

                    /*
                     * If only one nonconst-or-NULL input, it's the
                     * result
                     */
                    if list_length(newargs) == 1 {
                        return *linitial(newargs) as *mut Node;
                    }
                    /* Else we still need an OR node */
                    return make_orclause(newargs) as *mut Node;
                }
                AND_EXPR => {
                    let mut newargs: *mut List;
                    let mut haveNull: bool = false;
                    let mut forceFalse: bool = false;

                    newargs = simplify_and_arguments(
                        (*expr).args,
                        context,
                        &raw mut haveNull,
                        &raw mut forceFalse,
                    );
                    if forceFalse {
                        return makeBoolConst(false, false);
                    }
                    if haveNull {
                        newargs = lappend(newargs, makeBoolConst(false, true) as *mut c_void);
                    }
                    /* If all the inputs are TRUE, result is TRUE */
                    if newargs == NIL {
                        return makeBoolConst(true, false);
                    }

                    /*
                     * If only one nonconst-or-NULL input, it's the
                     * result
                     */
                    if list_length(newargs) == 1 {
                        return *linitial(newargs) as *mut Node;
                    }
                    /* Else we still need an AND node */
                    return make_andclause(newargs) as *mut Node;
                }
                NOT_EXPR => {
                    let arg: *mut Node;

                    Assert!(list_length((*expr).args) == 1);
                    arg = eval_const_expressions_mutator(
                        *linitial((*expr).args) as *mut Node,
                        context,
                    );

                    /*
                     * Use negate_clause() to see if we can simplify
                     * away the NOT.
                     */
                    return negate_clause(arg);
                }
                _ => {
                    elog!(ERROR, "unrecognized boolop: %d", (*expr).boolop as c_int);
                    /* break; (not reached) */
                }
            }
            /* break; (not reached: every case above returns or raises an error) */
        }
        T_JsonValueExpr => {
            let jve: *mut JsonValueExpr = node as *mut JsonValueExpr;
            let mut raw_expr: *mut Node = (*jve).raw_expr as *mut Node;
            let mut formatted_expr: *mut Node = (*jve).formatted_expr as *mut Node;

            /*
             * If we can fold formatted_expr to a constant, we can elide
             * the JsonValueExpr altogether.  Otherwise we must process
             * raw_expr too.  But JsonFormat is a flat node and requires
             * no simplification, only copying.
             */
            formatted_expr = eval_const_expressions_mutator(formatted_expr, context);
            if !formatted_expr.is_null() && IsA(formatted_expr, T_Const) {
                return formatted_expr;
            }

            raw_expr = eval_const_expressions_mutator(raw_expr, context);

            return makeJsonValueExpr(
                raw_expr as *mut Expr,
                formatted_expr as *mut Expr,
                copyObject((*jve).format),
            ) as *mut Node;
        }
        T_JsonConstructorExpr => {
            let jce: *mut JsonConstructorExpr = node as *mut JsonConstructorExpr;
            let newjce: *mut JsonConstructorExpr;
            let save_case_val: *mut Node;

            /*
             * JSCTOR_JSON_ARRAY_QUERY carries a pre-built executable form
             * in its func field (a COALESCE-wrapped JSON_ARRAYAGG
             * subquery, constructed during parse analysis).  Replace the
             * node with that expression and continue simplifying.
             */
            if (*jce).type_ == JSCTOR_JSON_ARRAY_QUERY {
                return eval_const_expressions_mutator((*jce).func as *mut Node, context);
            }

            /*
             * Copy the node and const-simplify its arguments.  We can't
             * use ece_generic_processing() here because we need to mess
             * with case_val only while processing the coercion.
             */
            newjce = makeNode::<JsonConstructorExpr>(T_JsonConstructorExpr);
            memcpy(
                newjce as *mut c_void,
                jce as *const c_void,
                size_of::<JsonConstructorExpr>(),
            );
            (*newjce).args =
                eval_const_expressions_mutator((*jce).args as *mut Node, context) as *mut List;
            (*newjce).func =
                eval_const_expressions_mutator((*jce).func as *mut Node, context) as *mut Expr;

            /*
             * Set up for the CaseTestExpr node contained in the coercion.
             * We must prevent it from absorbing any outer CASE value.
             */
            save_case_val = (*context).case_val;
            (*context).case_val = null_mut();

            (*newjce).coercion =
                eval_const_expressions_mutator((*jce).coercion as *mut Node, context) as *mut Expr;

            (*context).case_val = save_case_val;

            return newjce as *mut Node;
        }
        T_SubPlan | T_AlternativeSubPlan => {
            /*
             * Return a SubPlan unchanged --- too late to do anything with it.
             * This can happen in estimation mode, which runs after SubPlans
             * have been created.
             */
            return node;
        }
        T_RelabelType => {
            let relabel: *mut RelabelType = node as *mut RelabelType;
            let arg: *mut Node;

            /* Simplify the input ... */
            arg = eval_const_expressions_mutator((*relabel).arg as *mut Node, context);
            /* ... and attach a new RelabelType node, if needed */
            return applyRelabelType(
                arg,
                (*relabel).resulttype,
                (*relabel).resulttypmod,
                (*relabel).resultcollid,
                (*relabel).relabelformat,
                (*relabel).location,
                true,
            );
        }
        T_CoerceViaIO => {
            let expr: *mut CoerceViaIO = node as *mut CoerceViaIO;
            let mut args: *mut List;
            let mut outfunc: Oid = 0;
            let mut outtypisvarlena: bool = false;
            let mut infunc: Oid = 0;
            let mut intypioparam: Oid = 0;
            let mut simple: *mut Expr;
            let newexpr: *mut CoerceViaIO;

            /* Make a List so we can use simplify_function */
            args = list_make1((*expr).arg);

            /*
             * CoerceViaIO represents calling the source type's output
             * function then the result type's input function.  So, try to
             * simplify it as though it were a stack of two such function
             * calls.  First we need to know what the functions are.
             *
             * Note that the coercion functions are assumed not to care
             * about input collation, so we just pass InvalidOid for that.
             */
            getTypeOutputInfo(
                exprType((*expr).arg as *const Node),
                &raw mut outfunc,
                &raw mut outtypisvarlena,
            );
            getTypeInputInfo((*expr).resulttype, &raw mut infunc, &raw mut intypioparam);

            simple = simplify_function(
                outfunc,
                CSTRINGOID as Oid,
                -1,
                InvalidOid,
                InvalidOid,
                &raw mut args,
                false,
                true,
                true,
                context,
            );
            if !simple.is_null() {
                /* successfully simplified output fn */
                /*
                 * Input functions may want 1 to 3 arguments.  We always
                 * supply all three, trusting that nothing downstream will
                 * complain.
                 */
                args = list_make3(
                    simple,
                    makeConst(
                        OIDOID as Oid,
                        -1,
                        InvalidOid,
                        size_of::<Oid>() as c_int,
                        ObjectIdGetDatum(intypioparam),
                        false,
                        true,
                    ),
                    makeConst(
                        INT4OID as Oid,
                        -1,
                        InvalidOid,
                        size_of::<int32>() as c_int,
                        Int32GetDatum(-1),
                        false,
                        true,
                    ),
                );

                simple = simplify_function(
                    infunc,
                    (*expr).resulttype,
                    -1,
                    (*expr).resultcollid,
                    InvalidOid,
                    &raw mut args,
                    false,
                    false,
                    true,
                    context,
                );
                if !simple.is_null() {
                    /* successfully simplified input fn */
                    return simple as *mut Node;
                }
            }

            /*
             * The expression cannot be simplified any further, so build
             * and return a replacement CoerceViaIO node using the
             * possibly-simplified argument.
             */
            newexpr = makeNode::<CoerceViaIO>(T_CoerceViaIO);
            (*newexpr).arg = *linitial(args) as *mut Expr;
            (*newexpr).resulttype = (*expr).resulttype;
            (*newexpr).resultcollid = (*expr).resultcollid;
            (*newexpr).coerceformat = (*expr).coerceformat;
            (*newexpr).location = (*expr).location;
            return newexpr as *mut Node;
        }
        T_ArrayCoerceExpr => {
            let ac: *mut ArrayCoerceExpr = makeNode::<ArrayCoerceExpr>(T_ArrayCoerceExpr);
            let save_case_val: *mut Node;

            /*
             * Copy the node and const-simplify its arguments.  We can't
             * use ece_generic_processing() here because we need to mess
             * with case_val only while processing the elemexpr.
             */
            memcpy(
                ac as *mut c_void,
                node as *const c_void,
                size_of::<ArrayCoerceExpr>(),
            );
            (*ac).arg =
                eval_const_expressions_mutator((*ac).arg as *mut Node, context) as *mut Expr;

            /*
             * Set up for the CaseTestExpr node contained in the elemexpr.
             * We must prevent it from absorbing any outer CASE value.
             */
            save_case_val = (*context).case_val;
            (*context).case_val = null_mut();

            (*ac).elemexpr =
                eval_const_expressions_mutator((*ac).elemexpr as *mut Node, context) as *mut Expr;

            (*context).case_val = save_case_val;

            /*
             * If constant argument and the per-element expression is
             * immutable, we can simplify the whole thing to a constant.
             * Exception: although contain_mutable_functions considers
             * CoerceToDomain immutable for historical reasons, let's not
             * do so here; this ensures coercion to an array-over-domain
             * does not apply the domain's constraints until runtime.
             */
            if !(*ac).arg.is_null()
                && IsA((*ac).arg, T_Const)
                && !(*ac).elemexpr.is_null()
                && !IsA((*ac).elemexpr, T_CoerceToDomain)
                && !contain_mutable_functions((*ac).elemexpr as *mut Node)
            {
                return ece_evaluate_expr(ac);
            }

            return ac as *mut Node;
        }
        T_CollateExpr => {
            /*
             * We replace CollateExpr with RelabelType, so as to improve
             * uniformity of expression representation and thus simplify
             * comparison of expressions.  Hence this looks very nearly
             * the same as the RelabelType case, and we can apply the same
             * optimizations to avoid unnecessary RelabelTypes.
             */
            let collate: *mut CollateExpr = node as *mut CollateExpr;
            let arg: *mut Node;

            /* Simplify the input ... */
            arg = eval_const_expressions_mutator((*collate).arg as *mut Node, context);
            /* ... and attach a new RelabelType node, if needed */
            return applyRelabelType(
                arg,
                exprType(arg),
                exprTypmod(arg),
                (*collate).collOid,
                COERCE_IMPLICIT_CAST,
                (*collate).location,
                true,
            );
        }
        T_CaseExpr => {
            /*----------
             * CASE expressions can be simplified if there are constant
             * condition clauses:
             *		FALSE (or NULL): drop the alternative
             *		TRUE: drop all remaining alternatives
             * If the first non-FALSE alternative is a constant TRUE,
             * we can simplify the entire CASE to that alternative's
             * expression.  If there are no non-FALSE alternatives,
             * we simplify the entire CASE to the default result (ELSE).
             *
             * If we have a simple-form CASE with constant test
             * expression, we substitute the constant value for contained
             * CaseTestExpr placeholder nodes, so that we have the
             * opportunity to reduce constant test conditions.  For
             * example this allows
             *		CASE 0 WHEN 0 THEN 1 ELSE 1/0 END
             * to reduce to 1 rather than drawing a divide-by-0 error.
             * Note that when the test expression is constant, we don't
             * have to include it in the resulting CASE; for example
             *		CASE 0 WHEN x THEN y ELSE z END
             * is transformed by the parser to
             *		CASE 0 WHEN CaseTestExpr = x THEN y ELSE z END
             * which we can simplify to
             *		CASE WHEN 0 = x THEN y ELSE z END
             * It is not necessary for the executor to evaluate the "arg"
             * expression when executing the CASE, since any contained
             * CaseTestExprs that might have referred to it will have been
             * replaced by the constant.
             *----------
             */
            let caseexpr: *mut CaseExpr = node as *mut CaseExpr;
            let newcase: *mut CaseExpr;
            let save_case_val: *mut Node;
            let mut newarg: *mut Node;
            let mut newargs: *mut List;
            let mut const_true_cond: bool;
            let mut defresult: *mut Node = null_mut();
            let mut arg: *mut ListCell;

            /* Simplify the test expression, if any */
            newarg = eval_const_expressions_mutator((*caseexpr).arg as *mut Node, context);

            /* Set up for contained CaseTestExpr nodes */
            save_case_val = (*context).case_val;
            if !newarg.is_null() && IsA(newarg, T_Const) {
                (*context).case_val = newarg;
                newarg = null_mut(); /* not needed anymore, see above */
            } else {
                (*context).case_val = null_mut();
            }

            /* Simplify the WHEN clauses */
            newargs = NIL;
            const_true_cond = false;
            foreach!(arg, (*caseexpr).args, {
                let oldcasewhen: *mut CaseWhen = lfirst_node::<CaseWhen>(T_CaseWhen, arg);
                let casecond: *mut Node;
                let caseresult: *mut Node;

                /* Simplify this alternative's test condition */
                casecond =
                    eval_const_expressions_mutator((*oldcasewhen).expr as *mut Node, context);

                /*
                 * If the test condition is constant FALSE (or NULL), then
                 * drop this WHEN clause completely, without processing
                 * the result.
                 */
                if !casecond.is_null() && IsA(casecond, T_Const) {
                    let const_input: *mut Const = casecond as *mut Const;

                    if (*const_input).constisnull || !DatumGetBool((*const_input).constvalue) {
                        continue; /* drop alternative with FALSE cond */
                    }
                    /* Else it's constant TRUE */
                    const_true_cond = true;
                }

                /* Simplify this alternative's result value */
                caseresult =
                    eval_const_expressions_mutator((*oldcasewhen).result as *mut Node, context);

                /* If non-constant test condition, emit a new WHEN node */
                if !const_true_cond {
                    let newcasewhen: *mut CaseWhen = makeNode::<CaseWhen>(T_CaseWhen);

                    (*newcasewhen).expr = casecond as *mut Expr;
                    (*newcasewhen).result = caseresult as *mut Expr;
                    (*newcasewhen).location = (*oldcasewhen).location;
                    newargs = lappend(newargs, newcasewhen as *mut c_void);
                    continue;
                }

                /*
                 * Found a TRUE condition, so none of the remaining
                 * alternatives can be reached.  We treat the result as
                 * the default result.
                 */
                defresult = caseresult;
                break;
            });

            /* Simplify the default result, unless we replaced it above */
            if !const_true_cond {
                defresult =
                    eval_const_expressions_mutator((*caseexpr).defresult as *mut Node, context);
            }

            (*context).case_val = save_case_val;

            /*
             * If no non-FALSE alternatives, CASE reduces to the default
             * result, relabeled if needed to expose the CASE's typmod and
             * collation
             */
            if newargs == NIL {
                return applyRelabelType(
                    defresult,
                    (*caseexpr).casetype,
                    exprTypmod(node),
                    (*caseexpr).casecollid,
                    COERCE_IMPLICIT_CAST,
                    -1,
                    false,
                );
            }
            /* Otherwise we need a new CASE node */
            newcase = makeNode::<CaseExpr>(T_CaseExpr);
            (*newcase).casetype = (*caseexpr).casetype;
            (*newcase).casecollid = (*caseexpr).casecollid;
            (*newcase).arg = newarg as *mut Expr;
            (*newcase).args = newargs;
            (*newcase).defresult = defresult as *mut Expr;
            (*newcase).location = (*caseexpr).location;
            return newcase as *mut Node;
        }
        T_CaseTestExpr => {
            /*
             * If we know a constant test value for the current CASE
             * construct, substitute it for the placeholder.  Else just
             * return the placeholder as-is.
             */
            if !(*context).case_val.is_null() {
                return copyObject((*context).case_val);
            } else {
                return copyObject(node);
            }
        }
        T_SubscriptingRef | T_ArrayExpr | T_RowExpr | T_MinMaxExpr => {
            /*
             * Generic handling for node types whose own processing is
             * known to be immutable, and for which we need no smarts
             * beyond "simplify if all inputs are constants".
             *
             * Treating SubscriptingRef this way assumes that subscripting
             * fetch and assignment are both immutable.  This constrains
             * type-specific subscripting implementations; maybe we should
             * relax it someday.
             *
             * Treating MinMaxExpr this way amounts to assuming that the
             * btree comparison function it calls is immutable; see the
             * reasoning in contain_mutable_functions_walker.
             */

            /* Copy the node and const-simplify its arguments */
            node = ece_generic_processing(node, context);
            /* If all arguments are Consts, we can fold to a constant */
            if ece_all_arguments_const(node) {
                return ece_evaluate_expr(node);
            }
            return node;
        }
        T_CoalesceExpr => {
            let coalesceexpr: *mut CoalesceExpr = node as *mut CoalesceExpr;
            let newcoalesce: *mut CoalesceExpr;
            let mut newargs: *mut List;
            let mut arg: *mut ListCell;

            newargs = NIL;
            foreach!(arg, (*coalesceexpr).args, {
                let e: *mut Node;

                e = eval_const_expressions_mutator(*lfirst(arg) as *mut Node, context);

                /*
                 * We can remove null constants from the list.  For a
                 * nonnullable expression, we can drop following arguments
                 * since they will never be reached.
                 */
                if IsA(e, T_Const) {
                    if (*(e as *mut Const)).constisnull {
                        continue; /* drop null constant */
                    }
                    newargs = lappend(newargs, e as *mut c_void);
                    break;
                }
                if expr_is_nonnullable((*context).root, e as *mut Expr, NOTNULL_SOURCE_HASHTABLE) {
                    newargs = lappend(newargs, e as *mut c_void);
                    break;
                }

                newargs = lappend(newargs, e as *mut c_void);
            });

            /*
             * If all the arguments were constant null, the result is just
             * null
             */
            if newargs == NIL {
                return makeNullConst(
                    (*coalesceexpr).coalescetype,
                    -1,
                    (*coalesceexpr).coalescecollid,
                ) as *mut Node;
            }

            /*
             * If there's exactly one surviving argument, we no longer
             * need COALESCE at all: the result is that argument,
             * relabeled if needed to expose the COALESCE's typmod and
             * collation
             */
            if list_length(newargs) == 1 {
                return applyRelabelType(
                    *linitial(newargs) as *mut Node,
                    (*coalesceexpr).coalescetype,
                    exprTypmod(node),
                    (*coalesceexpr).coalescecollid,
                    COERCE_IMPLICIT_CAST,
                    -1,
                    false,
                );
            }

            newcoalesce = makeNode::<CoalesceExpr>(T_CoalesceExpr);
            (*newcoalesce).coalescetype = (*coalesceexpr).coalescetype;
            (*newcoalesce).coalescecollid = (*coalesceexpr).coalescecollid;
            (*newcoalesce).args = newargs;
            (*newcoalesce).location = (*coalesceexpr).location;
            return newcoalesce as *mut Node;
        }
        T_SQLValueFunction => {
            /*
             * All variants of SQLValueFunction are stable, so if we are
             * estimating the expression's value, we should evaluate the
             * current function value.  Otherwise just copy.
             */
            let svf: *mut SQLValueFunction = node as *mut SQLValueFunction;

            if (*context).estimate {
                return evaluate_expr(svf as *mut Expr, (*svf).type_, (*svf).typmod, InvalidOid)
                    as *mut Node;
            } else {
                return copyObject(svf as *mut Node);
            }
        }
        T_XmlExpr => {
            /*
             * Some variants of XmlExpr are immutable.  Others are only
             * stable, but in estimation mode those are still fair game to
             * simplify.
             */
            node = ece_generic_processing(node, context);
            if ((*context).estimate || xmlexpr_is_immutable(node as *mut XmlExpr))
                && ece_all_arguments_const(node)
            {
                return ece_evaluate_expr(node);
            }
            return node;
        }
        T_FieldSelect => {
            /*
             * We can optimize field selection from a whole-row Var into a
             * simple Var.  (This case won't be generated directly by the
             * parser, because ParseComplexProjection short-circuits it.
             * But it can arise while simplifying functions.)  Also, we
             * can optimize field selection from a RowExpr construct, or
             * of course from a constant.
             *
             * However, replacing a whole-row Var in this way has a
             * pitfall: if we've already built the rel targetlist for the
             * source relation, then the whole-row Var is scheduled to be
             * produced by the relation scan, but the simple Var probably
             * isn't, which will lead to a failure in setrefs.c.  This is
             * not a problem when handling simple single-level queries, in
             * which expression simplification always happens first.  It
             * is a risk for lateral references from subqueries, though.
             * To avoid such failures, don't optimize uplevel references.
             *
             * We must also check that the declared type of the field is
             * still the same as when the FieldSelect was created --- this
             * can change if someone did ALTER COLUMN TYPE on the rowtype.
             * If it isn't, we skip the optimization; the case will
             * probably fail at runtime, but that's not our problem here.
             */
            let fselect: *mut FieldSelect = node as *mut FieldSelect;
            let newfselect: *mut FieldSelect;
            let arg: *mut Node;

            arg = eval_const_expressions_mutator((*fselect).arg as *mut Node, context);
            if !arg.is_null()
                && IsA(arg, T_Var)
                && (*(arg as *mut Var)).varattno as c_int == InvalidAttrNumber
                && (*(arg as *mut Var)).varlevelsup == 0
            {
                if rowtype_field_matches(
                    (*(arg as *mut Var)).vartype,
                    (*fselect).fieldnum as c_int,
                    (*fselect).resulttype,
                    (*fselect).resulttypmod,
                    (*fselect).resultcollid,
                ) {
                    let newvar: *mut Var;

                    newvar = makeVar(
                        (*(arg as *mut Var)).varno,
                        (*fselect).fieldnum,
                        (*fselect).resulttype,
                        (*fselect).resulttypmod,
                        (*fselect).resultcollid,
                        (*(arg as *mut Var)).varlevelsup,
                    );
                    /* New Var has same OLD/NEW returning as old one */
                    (*newvar).varreturningtype = (*(arg as *mut Var)).varreturningtype;
                    /* New Var is nullable by same rels as the old one */
                    (*newvar).varnullingrels = (*(arg as *mut Var)).varnullingrels;
                    return newvar as *mut Node;
                }
            }
            if !arg.is_null() && IsA(arg, T_RowExpr) {
                let rowexpr: *mut RowExpr = arg as *mut RowExpr;

                if (*fselect).fieldnum as c_int > 0
                    && (*fselect).fieldnum as c_int <= list_length((*rowexpr).args)
                {
                    let fld: *mut Node =
                        list_nth((*rowexpr).args, (*fselect).fieldnum as c_int - 1) as *mut Node;

                    if rowtype_field_matches(
                        (*rowexpr).row_typeid,
                        (*fselect).fieldnum as c_int,
                        (*fselect).resulttype,
                        (*fselect).resulttypmod,
                        (*fselect).resultcollid,
                    ) && (*fselect).resulttype == exprType(fld)
                        && (*fselect).resulttypmod == exprTypmod(fld)
                        && (*fselect).resultcollid == exprCollation(fld)
                    {
                        return fld;
                    }
                }
            }
            newfselect = makeNode::<FieldSelect>(T_FieldSelect);
            (*newfselect).arg = arg as *mut Expr;
            (*newfselect).fieldnum = (*fselect).fieldnum;
            (*newfselect).resulttype = (*fselect).resulttype;
            (*newfselect).resulttypmod = (*fselect).resulttypmod;
            (*newfselect).resultcollid = (*fselect).resultcollid;
            if !arg.is_null() && IsA(arg, T_Const) {
                let con: *mut Const = arg as *mut Const;

                if rowtype_field_matches(
                    (*con).consttype,
                    (*newfselect).fieldnum as c_int,
                    (*newfselect).resulttype,
                    (*newfselect).resulttypmod,
                    (*newfselect).resultcollid,
                ) {
                    return ece_evaluate_expr(newfselect);
                }
            }
            return newfselect as *mut Node;
        }
        T_NullTest => {
            let ntest: *mut NullTest = node as *mut NullTest;
            let mut newntest: *mut NullTest;
            let arg: *mut Node;

            arg = eval_const_expressions_mutator((*ntest).arg as *mut Node, context);
            if (*ntest).argisrow && !arg.is_null() && IsA(arg, T_RowExpr) {
                /*
                 * We break ROW(...) IS [NOT] NULL into separate tests on
                 * its component fields.  This form is usually more
                 * efficient to evaluate, as well as being more amenable
                 * to optimization.
                 */
                let rarg: *mut RowExpr = arg as *mut RowExpr;
                let mut newargs: *mut List = NIL;
                let mut l: *mut ListCell;

                foreach!(l, (*rarg).args, {
                    let relem: *mut Node = *lfirst(l) as *mut Node;

                    /*
                     * A constant field refutes the whole NullTest if it's
                     * of the wrong nullness; else we can discard it.
                     */
                    if !relem.is_null() && IsA(relem, T_Const) {
                        let carg: *mut Const = relem as *mut Const;

                        if if (*carg).constisnull {
                            (*ntest).nulltesttype == IS_NOT_NULL
                        } else {
                            (*ntest).nulltesttype == IS_NULL
                        } {
                            return makeBoolConst(false, false);
                        }
                        continue;
                    }

                    /*
                     * A proven non-nullable field refutes the whole
                     * NullTest if the test is IS NULL; else we can
                     * discard it.
                     */
                    if !relem.is_null()
                        && expr_is_nonnullable(
                            (*context).root,
                            relem as *mut Expr,
                            NOTNULL_SOURCE_HASHTABLE,
                        )
                    {
                        if (*ntest).nulltesttype == IS_NULL {
                            return makeBoolConst(false, false);
                        }
                        continue;
                    }

                    /*
                     * Else, make a scalar (argisrow == false) NullTest
                     * for this field.  Scalar semantics are required
                     * because IS [NOT] NULL doesn't recurse; see comments
                     * in ExecEvalRowNullInt().
                     */
                    newntest = makeNode::<NullTest>(T_NullTest);
                    (*newntest).arg = relem as *mut Expr;
                    (*newntest).nulltesttype = (*ntest).nulltesttype;
                    (*newntest).argisrow = false;
                    (*newntest).location = (*ntest).location;
                    newargs = lappend(newargs, newntest as *mut c_void);
                });
                /* If all the inputs were constants, result is TRUE */
                if newargs == NIL {
                    return makeBoolConst(true, false);
                }
                /* If only one nonconst input, it's the result */
                if list_length(newargs) == 1 {
                    return *linitial(newargs) as *mut Node;
                }
                /* Else we need an AND node */
                return make_andclause(newargs) as *mut Node;
            }
            if !(*ntest).argisrow && !arg.is_null() && IsA(arg, T_Const) {
                let carg: *mut Const = arg as *mut Const;
                let result: bool;

                match (*ntest).nulltesttype {
                    IS_NULL => {
                        result = (*carg).constisnull;
                    }
                    IS_NOT_NULL => {
                        result = !(*carg).constisnull;
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized nulltesttype: %d",
                            (*ntest).nulltesttype as c_int
                        );
                        /* result = false;  keep compiler quiet */
                    }
                }

                return makeBoolConst(result, false);
            }
            if !(*ntest).argisrow
                && !arg.is_null()
                && expr_is_nonnullable((*context).root, arg as *mut Expr, NOTNULL_SOURCE_HASHTABLE)
            {
                let result: bool;

                match (*ntest).nulltesttype {
                    IS_NULL => {
                        result = false;
                    }
                    IS_NOT_NULL => {
                        result = true;
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized nulltesttype: %d",
                            (*ntest).nulltesttype as c_int
                        );
                        /* result = false;  keep compiler quiet */
                    }
                }

                return makeBoolConst(result, false);
            }

            newntest = makeNode::<NullTest>(T_NullTest);
            (*newntest).arg = arg as *mut Expr;
            (*newntest).nulltesttype = (*ntest).nulltesttype;
            (*newntest).argisrow = (*ntest).argisrow;
            (*newntest).location = (*ntest).location;
            return newntest as *mut Node;
        }
        T_BooleanTest => {
            /*
             * This case could be folded into the generic handling used
             * for ArrayExpr etc.  But because the simplification logic is
             * so trivial, applying evaluate_expr() to perform it would be
             * a heavy overhead.  BooleanTest is probably common enough to
             * justify keeping this bespoke implementation.
             */
            let btest: *mut BooleanTest = node as *mut BooleanTest;
            let newbtest: *mut BooleanTest;
            let arg: *mut Node;

            arg = eval_const_expressions_mutator((*btest).arg as *mut Node, context);
            if !arg.is_null() && IsA(arg, T_Const) {
                /*
                 * If arg is Const, simplify to constant.
                 */
                let carg: *mut Const = arg as *mut Const;
                let result: bool;

                match (*btest).booltesttype {
                    IS_TRUE => {
                        result = !(*carg).constisnull && DatumGetBool((*carg).constvalue);
                    }
                    IS_NOT_TRUE => {
                        result = (*carg).constisnull || !DatumGetBool((*carg).constvalue);
                    }
                    IS_FALSE => {
                        result = !(*carg).constisnull && !DatumGetBool((*carg).constvalue);
                    }
                    IS_NOT_FALSE => {
                        result = (*carg).constisnull || DatumGetBool((*carg).constvalue);
                    }
                    IS_UNKNOWN => {
                        result = (*carg).constisnull;
                    }
                    IS_NOT_UNKNOWN => {
                        result = !(*carg).constisnull;
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized booltesttype: %d",
                            (*btest).booltesttype as c_int
                        );
                        /* result = false;  keep compiler quiet */
                    }
                }

                return makeBoolConst(result, false);
            }
            if !arg.is_null()
                && expr_is_nonnullable((*context).root, arg as *mut Expr, NOTNULL_SOURCE_HASHTABLE)
            {
                /*
                 * If arg is proven non-nullable, simplify to boolean
                 * expression or constant.
                 */
                match (*btest).booltesttype {
                    IS_TRUE | IS_NOT_FALSE => {
                        return arg;
                    }

                    IS_FALSE | IS_NOT_TRUE => {
                        return make_notclause(arg as *mut Expr) as *mut Node;
                    }

                    IS_UNKNOWN => {
                        return makeBoolConst(false, false);
                    }

                    IS_NOT_UNKNOWN => {
                        return makeBoolConst(true, false);
                    }

                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized booltesttype: %d",
                            (*btest).booltesttype as c_int
                        );
                        /* break; (not reached) */
                    }
                }
            }

            newbtest = makeNode::<BooleanTest>(T_BooleanTest);
            (*newbtest).arg = arg as *mut Expr;
            (*newbtest).booltesttype = (*btest).booltesttype;
            (*newbtest).location = (*btest).location;
            return newbtest as *mut Node;
        }
        T_CoerceToDomain => {
            /*
             * If the domain currently has no constraints, we replace the
             * CoerceToDomain node with a simple RelabelType, which is
             * both far faster to execute and more amenable to later
             * optimization.  We must then mark the plan as needing to be
             * rebuilt if the domain's constraints change.
             *
             * Also, in estimation mode, always replace CoerceToDomain
             * nodes, effectively assuming that the coercion will succeed.
             */
            let cdomain: *mut CoerceToDomain = node as *mut CoerceToDomain;
            let newcdomain: *mut CoerceToDomain;
            let arg: *mut Node;

            arg = eval_const_expressions_mutator((*cdomain).arg as *mut Node, context);
            if (*context).estimate || !DomainHasConstraints((*cdomain).resulttype, null_mut()) {
                /* Record dependency, if this isn't estimation mode */
                if !(*context).root.is_null() && !(*context).estimate {
                    record_plan_type_dependency((*context).root, (*cdomain).resulttype);
                }

                /* Generate RelabelType to substitute for CoerceToDomain */
                return applyRelabelType(
                    arg,
                    (*cdomain).resulttype,
                    (*cdomain).resulttypmod,
                    (*cdomain).resultcollid,
                    (*cdomain).coercionformat,
                    (*cdomain).location,
                    true,
                );
            }

            newcdomain = makeNode::<CoerceToDomain>(T_CoerceToDomain);
            (*newcdomain).arg = arg as *mut Expr;
            (*newcdomain).resulttype = (*cdomain).resulttype;
            (*newcdomain).resulttypmod = (*cdomain).resulttypmod;
            (*newcdomain).resultcollid = (*cdomain).resultcollid;
            (*newcdomain).coercionformat = (*cdomain).coercionformat;
            (*newcdomain).location = (*cdomain).location;
            return newcdomain as *mut Node;
        }
        T_PlaceHolderVar => {
            let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

            /*
             * Leave a PHV of an upper query level alone: its expression
             * belongs to that level, which has already preprocessed it.
             * But we do copy the subtree, just to conform to this
             * function's API spec.
             */
            if (*phv).phlevelsup > 0 {
                return copyObject(node);
            }

            /*
             * In estimation mode, just strip the PlaceHolderVar node
             * altogether; this amounts to estimating that the contained
             * value won't be forced to null by an outer join.  In regular
             * mode we just use the default behavior (ie, simplify the
             * expression but leave the PlaceHolderVar node intact).
             */
            if (*context).estimate {
                return eval_const_expressions_mutator((*phv).phexpr as *mut Node, context);
            }
            /* break; */
        }
        T_ConvertRowtypeExpr => {
            let cre: *mut ConvertRowtypeExpr =
                castNode::<ConvertRowtypeExpr, Node>(T_ConvertRowtypeExpr, node);
            let mut arg: *mut Node;
            let newcre: *mut ConvertRowtypeExpr;

            arg = eval_const_expressions_mutator((*cre).arg as *mut Node, context);

            newcre = makeNode::<ConvertRowtypeExpr>(T_ConvertRowtypeExpr);
            (*newcre).resulttype = (*cre).resulttype;
            (*newcre).convertformat = (*cre).convertformat;
            (*newcre).location = (*cre).location;

            /*
             * In case of a nested ConvertRowtypeExpr, we can convert the
             * leaf row directly to the topmost row format without any
             * intermediate conversions. (This works because
             * ConvertRowtypeExpr is used only for child->parent
             * conversion in inheritance trees, which works by exact match
             * of column name, and a column absent in an intermediate
             * result can't be present in the final result.)
             *
             * No need to check more than one level deep, because the
             * above recursion will have flattened anything else.
             */
            if !arg.is_null() && IsA(arg, T_ConvertRowtypeExpr) {
                let argcre: *mut ConvertRowtypeExpr = arg as *mut ConvertRowtypeExpr;

                arg = (*argcre).arg as *mut Node;

                /*
                 * Make sure an outer implicit conversion can't hide an
                 * inner explicit one.
                 */
                if (*newcre).convertformat == COERCE_IMPLICIT_CAST {
                    (*newcre).convertformat = (*argcre).convertformat;
                }
            }

            (*newcre).arg = arg as *mut Expr;

            if !arg.is_null() && IsA(arg, T_Const) {
                return ece_evaluate_expr(newcre as *mut Node);
            }
            return newcre as *mut Node;
        }
        _ => {}
    }

    /*
     * For any node type not handled above, copy the node unchanged but
     * const-simplify its subexpressions.  This is the correct thing for node
     * types whose behavior might change between planning and execution, such
     * as CurrentOfExpr.  It's also a safe default for new node types not
     * known to this routine.
     */
    ece_generic_processing(node, context)
}

/*
 * Subroutine for eval_const_expressions: check for non-Const nodes.
 *
 * We can abort recursion immediately on finding a non-Const node.  This is
 * critical for performance, else eval_const_expressions_mutator would take
 * O(N^2) time on non-simplifiable trees.  However, we do need to descend
 * into List nodes since expression_tree_walker sometimes invokes the walker
 * function directly on List subtrees.
 */
unsafe extern "C" fn contain_non_const_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Const) {
        return false;
    }
    if IsA(node, T_List) {
        return expression_tree_walker(node, contain_non_const_walker, context);
    }
    /* Otherwise, abort the tree traversal and return true */
    true
}

/*
 * Subroutine for eval_const_expressions: check if a function is OK to evaluate
 */
unsafe fn ece_function_is_safe(funcid: Oid, context: *mut eval_const_expressions_context) -> bool {
    let provolatile: c_char = func_volatile(funcid);

    /*
     * Ordinarily we are only allowed to simplify immutable functions. But for
     * purposes of estimation, we consider it okay to simplify functions that
     * are merely stable; the risk that the result might change from planning
     * time to execution time is worth taking in preference to not being able
     * to estimate the value at all.
     */
    if provolatile == PROVOLATILE_IMMUTABLE as c_char {
        return true;
    }
    if (*context).estimate && provolatile == PROVOLATILE_STABLE as c_char {
        return true;
    }
    false
}

/*
 * Subroutine for eval_const_expressions: process arguments of an OR clause
 *
 * This includes flattening of nested ORs as well as recursion to
 * eval_const_expressions to simplify the OR arguments.
 *
 * After simplification, OR arguments are handled as follows:
 *		non constant: keep
 *		FALSE: drop (does not affect result)
 *		TRUE: force result to TRUE
 *		NULL: keep only one
 * We must keep one NULL input because OR expressions evaluate to NULL when no
 * input is TRUE and at least one is NULL.  We don't actually include the NULL
 * here, that's supposed to be done by the caller.
 *
 * The output arguments *haveNull and *forceTrue must be initialized false
 * by the caller.  They will be set true if a NULL constant or TRUE constant,
 * respectively, is detected anywhere in the argument list.
 */
unsafe fn simplify_or_arguments(
    args: *mut List,
    context: *mut eval_const_expressions_context,
    haveNull: *mut bool,
    forceTrue: *mut bool,
) -> *mut List {
    let mut newargs: *mut List = NIL;
    let mut unprocessed_args: *mut List;

    /*
     * We want to ensure that any OR immediately beneath another OR gets
     * flattened into a single OR-list, so as to simplify later reasoning.
     *
     * To avoid stack overflow from recursion of eval_const_expressions, we
     * resort to some tenseness here: we keep a list of not-yet-processed
     * inputs, and handle flattening of nested ORs by prepending to the to-do
     * list instead of recursing.  Now that the parser generates N-argument
     * ORs from simple lists, this complexity is probably less necessary than
     * it once was, but we might as well keep the logic.
     */
    unprocessed_args = list_copy(args);
    while !unprocessed_args.is_null() {
        let mut arg: *mut Node = *linitial(unprocessed_args) as *mut Node;

        unprocessed_args = list_delete_first(unprocessed_args);

        /* flatten nested ORs as per above comment */
        if is_orclause(arg) {
            let subargs: *mut List = (*(arg as *mut BoolExpr)).args;
            let oldlist: *mut List = unprocessed_args;

            unprocessed_args = list_concat_copy(subargs, unprocessed_args);
            /* perhaps-overly-tense code to avoid leaking old lists */
            list_free(oldlist);
            continue;
        }

        /* If it's not an OR, simplify it */
        arg = eval_const_expressions_mutator(arg, context);

        /*
         * It is unlikely but not impossible for simplification of a non-OR
         * clause to produce an OR.  Recheck, but don't be too tense about it
         * since it's not a mainstream case.  In particular we don't worry
         * about const-simplifying the input twice, nor about list leakage.
         */
        if is_orclause(arg) {
            let subargs: *mut List = (*(arg as *mut BoolExpr)).args;

            unprocessed_args = list_concat_copy(subargs, unprocessed_args);
            continue;
        }

        /*
         * OK, we have a const-simplified non-OR argument.  Process it per
         * comments above.
         */
        if IsA(arg, T_Const) {
            let const_input: *mut Const = arg as *mut Const;

            if (*const_input).constisnull {
                *haveNull = true;
            } else if DatumGetBool((*const_input).constvalue) {
                *forceTrue = true;

                /*
                 * Once we detect a TRUE result we can just exit the loop
                 * immediately.  However, if we ever add a notion of
                 * non-removable functions, we'd need to keep scanning.
                 */
                return NIL;
            }
            /* otherwise, we can drop the constant-false input */
            continue;
        }

        /* else emit the simplified arg into the result list */
        newargs = lappend(newargs, arg as *mut c_void);
    }

    newargs
}

/*
 * Subroutine for eval_const_expressions: process arguments of an AND clause
 *
 * This includes flattening of nested ANDs as well as recursion to
 * eval_const_expressions to simplify the AND arguments.
 *
 * After simplification, AND arguments are handled as follows:
 *		non constant: keep
 *		TRUE: drop (does not affect result)
 *		FALSE: force result to FALSE
 *		NULL: keep only one
 * We must keep one NULL input because AND expressions evaluate to NULL when
 * no input is FALSE and at least one is NULL.  We don't actually include the
 * NULL here, that's supposed to be done by the caller.
 *
 * The output arguments *haveNull and *forceFalse must be initialized false
 * by the caller.  They will be set true if a null constant or false constant,
 * respectively, is detected anywhere in the argument list.
 */
unsafe fn simplify_and_arguments(
    args: *mut List,
    context: *mut eval_const_expressions_context,
    haveNull: *mut bool,
    forceFalse: *mut bool,
) -> *mut List {
    let mut newargs: *mut List = NIL;
    let mut unprocessed_args: *mut List;

    /* See comments in simplify_or_arguments */
    unprocessed_args = list_copy(args);
    while !unprocessed_args.is_null() {
        let mut arg: *mut Node = *linitial(unprocessed_args) as *mut Node;

        unprocessed_args = list_delete_first(unprocessed_args);

        /* flatten nested ANDs as per above comment */
        if is_andclause(arg) {
            let subargs: *mut List = (*(arg as *mut BoolExpr)).args;
            let oldlist: *mut List = unprocessed_args;

            unprocessed_args = list_concat_copy(subargs, unprocessed_args);
            /* perhaps-overly-tense code to avoid leaking old lists */
            list_free(oldlist);
            continue;
        }

        /* If it's not an AND, simplify it */
        arg = eval_const_expressions_mutator(arg, context);

        /*
         * It is unlikely but not impossible for simplification of a non-AND
         * clause to produce an AND.  Recheck, but don't be too tense about it
         * since it's not a mainstream case.  In particular we don't worry
         * about const-simplifying the input twice, nor about list leakage.
         */
        if is_andclause(arg) {
            let subargs: *mut List = (*(arg as *mut BoolExpr)).args;

            unprocessed_args = list_concat_copy(subargs, unprocessed_args);
            continue;
        }

        /*
         * OK, we have a const-simplified non-AND argument.  Process it per
         * comments above.
         */
        if IsA(arg, T_Const) {
            let const_input: *mut Const = arg as *mut Const;

            if (*const_input).constisnull {
                *haveNull = true;
            } else if !DatumGetBool((*const_input).constvalue) {
                *forceFalse = true;

                /*
                 * Once we detect a FALSE result we can just exit the loop
                 * immediately.  However, if we ever add a notion of
                 * non-removable functions, we'd need to keep scanning.
                 */
                return NIL;
            }
            /* otherwise, we can drop the constant-true input */
            continue;
        }

        /* else emit the simplified arg into the result list */
        newargs = lappend(newargs, arg as *mut c_void);
    }

    newargs
}

/*
 * Subroutine for eval_const_expressions: try to simplify boolean equality
 * or inequality condition
 *
 * Inputs are the operator OID and the simplified arguments to the operator.
 * Returns a simplified expression if successful, or NULL if cannot
 * simplify the expression.
 *
 * The idea here is to reduce "x = true" to "x" and "x = false" to "NOT x",
 * or similarly "x <> true" to "NOT x" and "x <> false" to "x".
 * This is only marginally useful in itself, but doing it in constant folding
 * ensures that we will recognize these forms as being equivalent in, for
 * example, partial index matching.
 *
 * We come here only if simplify_function has failed; therefore we cannot
 * see two constant inputs, nor a constant-NULL input.
 */
unsafe fn simplify_boolean_equality(opno: Oid, args: *mut List) -> *mut Node {
    let leftop: *mut Node;
    let rightop: *mut Node;

    Assert!(list_length(args) == 2);
    leftop = *linitial(args) as *mut Node;
    rightop = *lsecond(args) as *mut Node;
    if !leftop.is_null() && IsA(leftop, T_Const) {
        Assert!(!(*(leftop as *mut Const)).constisnull);
        if opno == BooleanEqualOperator as Oid {
            if DatumGetBool((*(leftop as *mut Const)).constvalue) {
                return rightop; /* true = foo */
            } else {
                return negate_clause(rightop); /* false = foo */
            }
        } else {
            if DatumGetBool((*(leftop as *mut Const)).constvalue) {
                return negate_clause(rightop); /* true <> foo */
            } else {
                return rightop; /* false <> foo */
            }
        }
    }
    if !rightop.is_null() && IsA(rightop, T_Const) {
        Assert!(!(*(rightop as *mut Const)).constisnull);
        if opno == BooleanEqualOperator as Oid {
            if DatumGetBool((*(rightop as *mut Const)).constvalue) {
                return leftop; /* foo = true */
            } else {
                return negate_clause(leftop); /* foo = false */
            }
        } else {
            if DatumGetBool((*(rightop as *mut Const)).constvalue) {
                return negate_clause(leftop); /* foo <> true */
            } else {
                return leftop; /* foo <> false */
            }
        }
    }
    null_mut()
}

/*
 * Subroutine for eval_const_expressions: try to simplify a function call
 * (which might originally have been an operator; we don't care)
 *
 * Inputs are the function OID, actual result type OID (which is needed for
 * polymorphic functions), result typmod, result collation, the input
 * collation to use for the function, the original argument list (not
 * const-simplified yet, unless process_args is false), and some flags;
 * also the context data for eval_const_expressions.
 *
 * Returns a simplified expression if successful, or NULL if cannot
 * simplify the function call.
 *
 * This function is also responsible for converting named-notation argument
 * lists into positional notation and/or adding any needed default argument
 * expressions; which is a bit grotty, but it avoids extra fetches of the
 * function's pg_proc tuple.  For this reason, the args list is
 * pass-by-reference.  Conversion and const-simplification of the args list
 * will be done even if simplification of the function call itself is not
 * possible.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn simplify_function(
    funcid: Oid,
    result_type: Oid,
    result_typmod: int32,
    result_collid: Oid,
    input_collid: Oid,
    args_p: *mut *mut List,
    funcvariadic: bool,
    process_args: bool,
    allow_non_const: bool,
    context: *mut eval_const_expressions_context,
) -> *mut Expr {
    pg_func!(simplify_function);
    let mut args: *mut List = *args_p;
    let func_tuple: HeapTuple;
    let func_form: Form_pg_proc;
    let mut newexpr: *mut Expr;

    /*
     * We have three strategies for simplification: execute the function to
     * deliver a constant result, use a transform function to generate a
     * substitute node tree, or expand in-line the body of the function
     * definition (which only works for simple SQL-language functions, but
     * that is a common case).  Each case needs access to the function's
     * pg_proc tuple, so fetch it just once.
     *
     * Note: the allow_non_const flag suppresses both the second and third
     * strategies; so if !allow_non_const, simplify_function can only return a
     * Const or NULL.  Argument-list rewriting happens anyway, though.
     */
    func_tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(func_tuple) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }
    func_form = GETSTRUCT(func_tuple) as Form_pg_proc;

    /*
     * Process the function arguments, unless the caller did it already.
     *
     * Here we must deal with named or defaulted arguments, and then
     * recursively apply eval_const_expressions to the whole argument list.
     */
    if process_args {
        args = expand_function_arguments(args, false, result_type, func_tuple);
        args = expression_tree_mutator(args as *mut Node, eval_const_expressions_mutator, context)
            as *mut List;
        /* Argument processing done, give it back to the caller */
        *args_p = args;
    }

    /* Now attempt simplification of the function call proper. */

    newexpr = evaluate_function(
        funcid,
        result_type,
        result_typmod,
        result_collid,
        input_collid,
        args,
        funcvariadic,
        func_tuple,
        context,
    );

    if newexpr.is_null() && allow_non_const && OidIsValid((*func_form).prosupport) {
        /*
         * Build a SupportRequestSimplify node to pass to the support
         * function, pointing to a dummy FuncExpr node containing the
         * simplified arg list.  We use this approach to present a uniform
         * interface to the support function regardless of how the target
         * function is actually being invoked.
         */
        /* uninitialized in the C */
        let mut req: SupportRequestSimplify = core::mem::zeroed();
        /* uninitialized in the C */
        let mut fexpr: FuncExpr = core::mem::zeroed();

        fexpr.xpr.type_ = T_FuncExpr;
        fexpr.funcid = funcid;
        fexpr.funcresulttype = result_type;
        fexpr.funcretset = (*func_form).proretset;
        fexpr.funcvariadic = funcvariadic;
        fexpr.funcformat = COERCE_EXPLICIT_CALL;
        fexpr.funccollid = result_collid;
        fexpr.inputcollid = input_collid;
        fexpr.args = args;
        fexpr.location = -1;

        req.type_ = T_SupportRequestSimplify;
        req.root = (*context).root;
        req.fcall = &raw mut fexpr;

        newexpr = DatumGetPointer(OidFunctionCall1(
            (*func_form).prosupport,
            PointerGetDatum(&raw mut req),
        )) as *mut Expr;

        /* catch a possible API misunderstanding */
        Assert!(newexpr != &raw mut fexpr as *mut Expr);
    }

    if newexpr.is_null() && allow_non_const {
        newexpr = inline_function(
            funcid,
            result_type,
            result_collid,
            input_collid,
            args,
            funcvariadic,
            func_tuple,
            context,
        );
    }

    ReleaseSysCache(func_tuple);

    newexpr
}

/*
 * simplify_aggref
 *		Call the Aggref.aggfnoid's prosupport function to allow it to
 *		determine if simplification of the Aggref is possible.  Returns the
 *		newly simplified node if conversion took place; otherwise, returns the
 *		original Aggref.
 *
 * See SupportRequestSimplifyAggref comments in supportnodes.h for further
 * details.
 */
unsafe fn simplify_aggref(
    aggref: *mut Aggref,
    context: *mut eval_const_expressions_context,
) -> *mut Node {
    let prosupport: Oid = get_func_support((*aggref).aggfnoid);

    if OidIsValid(prosupport) {
        /* uninitialized in the C */
        let mut req: SupportRequestSimplifyAggref = core::mem::zeroed();
        let newnode: *mut Node;

        /*
         * Build a SupportRequestSimplifyAggref node to pass to the support
         * function.
         */
        req.type_ = T_SupportRequestSimplifyAggref;
        req.root = (*context).root;
        req.aggref = aggref;

        newnode = DatumGetPointer(OidFunctionCall1(prosupport, PointerGetDatum(&raw mut req)))
            as *mut Node;

        /*
         * We expect the support function to return either a new Node or NULL
         * (when simplification isn't possible).
         */
        Assert!(newnode != aggref as *mut Node || newnode.is_null());

        if !newnode.is_null() {
            return newnode;
        }
    }

    aggref as *mut Node
}

/*
 * var_is_nonnullable: check to see if the Var cannot be NULL
 *
 * If the Var is defined NOT NULL and meanwhile is not nulled by any outer
 * joins or grouping sets, then we can know that it cannot be NULL.
 *
 * "source" specifies where we should look for NOT NULL proofs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn var_is_nonnullable(
    root: *mut PlannerInfo,
    var: *mut Var,
    source: NotNullSource,
) -> bool {
    pg_func!(var_is_nonnullable);

    Assert!(IsA(var, T_Var));

    /* skip upper-level Vars */
    if (*var).varlevelsup != 0 {
        return false;
    }

    /* could the Var be nulled by any outer joins or grouping sets? */
    if !bms_is_empty((*var).varnullingrels) {
        return false;
    }

    /*
     * If the Var has a non-default returning type, it could be NULL
     * regardless of any NOT NULL constraint.  For example, OLD.col is NULL
     * for INSERT, and NEW.col is NULL for DELETE.
     */
    if (*var).varreturningtype != VAR_RETURNING_DEFAULT {
        return false;
    }

    /* system columns cannot be NULL */
    if (*var).varattno < 0 {
        return true;
    }

    /* we don't trust whole-row Vars */
    if (*var).varattno == 0 {
        return false;
    }

    /* Check if the Var is defined as NOT NULL. */
    match source {
        NOTNULL_SOURCE_RELOPT => {
            /*
             * We retrieve the column NOT NULL constraint information from
             * the corresponding RelOptInfo.
             */
            let rel: *mut RelOptInfo;
            let notnullattnums: *mut Bitmapset;

            rel = find_base_rel(root, (*var).varno);
            notnullattnums = (*rel).notnullattnums;

            return bms_is_member((*var).varattno as c_int, notnullattnums);
        }
        NOTNULL_SOURCE_HASHTABLE => {
            /*
             * We retrieve the column NOT NULL constraint information from
             * the hash table.
             */
            let rte: *mut RangeTblEntry;
            let notnullattnums: *mut Bitmapset;

            rte = planner_rt_fetch((*var).varno as Index, root);

            /* We can only reason about ordinary relations */
            if (*rte).rtekind != RTE_RELATION {
                return false;
            }

            /*
             * We must skip inheritance parent tables, as some child
             * tables may have a NOT NULL constraint for a column while
             * others may not.  This cannot happen with partitioned
             * tables, though.
             */
            if (*rte).inh && (*rte).relkind != RELKIND_PARTITIONED_TABLE as c_char {
                return false;
            }

            notnullattnums = find_relation_notnullatts(root, (*rte).relid);

            return bms_is_member((*var).varattno as c_int, notnullattnums);
        }
        NOTNULL_SOURCE_CATALOG => {
            /*
             * We check the attnullability field in the tuple descriptor.
             * This is necessary rather than checking the attnotnull field
             * from the attribute relation, because attnotnull is also set
             * for invalid (NOT VALID) NOT NULL constraints, which do not
             * guarantee the absence of NULLs.
             */
            let rte: *mut RangeTblEntry;
            let rel: Relation;
            let attr: *mut CompactAttribute;
            let mut result: bool;

            rte = planner_rt_fetch((*var).varno as Index, root);

            /* We can only reason about ordinary relations */
            if (*rte).rtekind != RTE_RELATION {
                return false;
            }

            /*
             * We must skip inheritance parent tables, as some child
             * tables may have a NOT NULL constraint for a column while
             * others may not.  This cannot happen with partitioned
             * tables, though.
             *
             * Note that we need to check if the relation actually has any
             * children, as we might not have done that yet.
             */
            if (*rte).relkind != RELKIND_PARTITIONED_TABLE as c_char
                && (*rte).inh
                && has_subclass((*rte).relid)
            {
                return false;
            }

            /* We need not lock the relation since it was already locked */
            rel = table_open((*rte).relid, NoLock);
            attr = TupleDescCompactAttr(RelationGetDescr(rel), (*var).varattno as c_int - 1);
            result = (*attr).attnullability == ATTNULLABLE_VALID as c_char;

            /*
             * We cannot trust a NOT NULL constraint on a virtual
             * generated column of a partitioned table.  Each partition
             * enforces it against its own generation expression, which
             * can differ from the parent's expression used by the query.
             */
            if result
                && (*rte).relkind == RELKIND_PARTITIONED_TABLE as c_char
                && (*TupleDescAttr(RelationGetDescr(rel), (*var).varattno as c_int - 1))
                    .attgenerated
                    == ATTRIBUTE_GENERATED_VIRTUAL as c_char
            {
                result = false;
            }

            table_close(rel, NoLock);

            return result;
        }
        _ => {
            elog!(ERROR, "unrecognized NotNullSource: %d", source as c_int);
            /* break; (not reached) */
        }
    }

    /* return false;  (not reached: every case above returns or raises an error) */
}

/*
 * expr_is_nonnullable: check to see if the Expr cannot be NULL
 *
 * Returns true iff the given 'expr' cannot produce SQL NULLs.
 *
 * source: specifies where we should look for NOT NULL proofs for Vars.
 *	- NOTNULL_SOURCE_RELOPT: Used when RelOptInfos have been generated.  We
 *	retrieve nullability information directly from the RelOptInfo corresponding
 *	to the Var.
 *	- NOTNULL_SOURCE_HASHTABLE: Used when RelOptInfos are not yet available,
 *	but we have already collected relation-level not-null constraints into the
 *	global hash table.
 *	- NOTNULL_SOURCE_CATALOG: Used for raw parse trees where neither
 *	RelOptInfos nor the hash table are available.  In this case, we check the
 *	column's attnullability in the tuple descriptor.
 *
 * For now, we support only a limited set of expression types.  Support for
 * additional node types can be added in the future.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expr_is_nonnullable(
    root: *mut PlannerInfo,
    expr: *mut Expr,
    source: NotNullSource,
) -> bool {
    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    match nodeTag(expr) {
        T_Var => {
            if !root.is_null() {
                return var_is_nonnullable(root, expr as *mut Var, source);
            }
            /* break; */
        }
        T_Const => {
            return !(*(expr as *mut Const)).constisnull;
        }
        T_CoalesceExpr => {
            /*
             * A CoalesceExpr returns NULL if and only if all its
             * arguments are NULL.  Therefore, we can determine that a
             * CoalesceExpr cannot be NULL if at least one of its
             * arguments can be proven non-nullable.
             */
            let coalesceexpr: *mut CoalesceExpr = expr as *mut CoalesceExpr;

            foreach_ptr!(Expr, arg, arg__state, (*coalesceexpr).args, {
                if expr_is_nonnullable(root, arg, source) {
                    return true;
                }
            });
            /* break; */
        }
        T_MinMaxExpr => {
            /*
             * Like CoalesceExpr, a MinMaxExpr returns NULL only if all
             * its arguments evaluate to NULL.
             */
            let minmaxexpr: *mut MinMaxExpr = expr as *mut MinMaxExpr;

            foreach_ptr!(Expr, arg, arg__state, (*minmaxexpr).args, {
                if expr_is_nonnullable(root, arg, source) {
                    return true;
                }
            });
            /* break; */
        }
        T_CaseExpr => {
            /*
             * A CASE expression is non-nullable if all branch results are
             * non-nullable.  We must also verify that the default result
             * (ELSE) exists and is non-nullable.
             */
            let caseexpr: *mut CaseExpr = expr as *mut CaseExpr;

            /* The default result must be present and non-nullable */
            if (*caseexpr).defresult.is_null()
                || !expr_is_nonnullable(root, (*caseexpr).defresult, source)
            {
                return false;
            }

            /* All branch results must be non-nullable */
            foreach_ptr!(CaseWhen, casewhen, casewhen__state, (*caseexpr).args, {
                if !expr_is_nonnullable(root, (*casewhen).result, source) {
                    return false;
                }
            });

            return true;
            /* break; */
        }
        T_ArrayExpr => {
            /*
             * An ARRAY[] expression always returns a valid Array object,
             * even if it is empty (ARRAY[]) or contains NULLs
             * (ARRAY[NULL]).  It never evaluates to a SQL NULL.
             */
            return true;
        }
        T_NullTest => {
            /*
             * An IS NULL / IS NOT NULL expression always returns a
             * boolean value.  It never returns SQL NULL.
             */
            return true;
        }
        T_BooleanTest => {
            /*
             * A BooleanTest expression always evaluates to a boolean
             * value.  It never returns SQL NULL.
             */
            return true;
        }
        T_RelabelType => {
            /*
             * RelabelType does not change the nullability of the data.
             * The result is non-nullable if and only if the argument is
             * non-nullable.
             */
            return expr_is_nonnullable(root, (*(expr as *mut RelabelType)).arg, source);
        }
        _ => {}
    }

    false
}

/*
 * expand_function_arguments: convert named-notation args to positional args
 * and/or insert default args, as needed
 *
 * Returns a possibly-transformed version of the args list.
 *
 * If include_out_arguments is true, then the args list and the result
 * include OUT arguments.
 *
 * The expected result type of the call must be given, for sanity-checking
 * purposes.  Also, we ask the caller to provide the function's actual
 * pg_proc tuple, not just its OID.
 *
 * If we need to change anything, the input argument list is copied, not
 * modified.
 *
 * Note: this gets applied to operator argument lists too, even though the
 * cases it handles should never occur there.  This should be OK since it
 * will fall through very quickly if there's nothing to do.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expand_function_arguments(
    mut args: *mut List,
    include_out_arguments: bool,
    result_type: Oid,
    func_tuple: HeapTuple,
) -> *mut List {
    pg_func!(expand_function_arguments);
    let funcform: Form_pg_proc = GETSTRUCT(func_tuple) as Form_pg_proc;
    let mut proargtypes: *mut Oid = (&raw mut (*funcform).proargtypes.values).cast::<Oid>();
    let mut pronargs: c_int = (*funcform).pronargs as c_int;
    let mut has_named_args: bool = false;
    let mut lc: *mut ListCell;

    /*
     * If we are asked to match to OUT arguments, then use the proallargtypes
     * array (which includes those); otherwise use proargtypes (which
     * doesn't).  Of course, if proallargtypes is null, we always use
     * proargtypes.  (Fetching proallargtypes is annoyingly expensive
     * considering that we may have nothing to do here, but fortunately the
     * common case is include_out_arguments == false.)
     */
    if include_out_arguments {
        let proallargtypes: Datum;
        let mut isNull: bool = false;

        proallargtypes = SysCacheGetAttr(
            PROCOID,
            func_tuple,
            Anum_pg_proc_proallargtypes as AttrNumber,
            &raw mut isNull,
        );
        if !isNull {
            let arr: *mut ArrayType = DatumGetArrayTypeP(proallargtypes);

            pronargs = *ARR_DIMS(arr);
            if ARR_NDIM(arr) != 1
                || pronargs < 0
                || ARR_HASNULL(arr)
                || ARR_ELEMTYPE(arr) != OIDOID as Oid
            {
                elog!(
                    ERROR,
                    "proallargtypes is not a 1-D Oid array or it contains nulls"
                );
            }
            Assert!(pronargs >= (*funcform).pronargs as c_int);
            proargtypes = ARR_DATA_PTR(arr) as *mut Oid;
        }
    }

    /* Do we have any named arguments? */
    foreach!(lc, args, {
        let arg: *mut Node = *lfirst(lc) as *mut Node;

        if IsA(arg, T_NamedArgExpr) {
            has_named_args = true;
            break;
        }
    });

    /* If so, we must apply reorder_function_arguments */
    if has_named_args {
        args = reorder_function_arguments(args, pronargs, func_tuple);
        /* Recheck argument types and add casts if needed */
        recheck_cast_function_args(args, result_type, proargtypes, pronargs, func_tuple);
    } else if list_length(args) < pronargs {
        /* No named args, but we seem to be short some defaults */
        args = add_function_defaults(args, pronargs, func_tuple);
        /* Recheck argument types and add casts if needed */
        recheck_cast_function_args(args, result_type, proargtypes, pronargs, func_tuple);
    }

    args
}

/*
 * reorder_function_arguments: convert named-notation args to positional args
 *
 * This function also inserts default argument values as needed, since it's
 * impossible to form a truly valid positional call without that.
 */
unsafe fn reorder_function_arguments(
    mut args: *mut List,
    pronargs: c_int,
    func_tuple: HeapTuple,
) -> *mut List {
    pg_func!(reorder_function_arguments);
    let funcform: Form_pg_proc = GETSTRUCT(func_tuple) as Form_pg_proc;
    let nargsprovided: c_int = list_length(args);
    /* uninitialized in the C, but for the first pronargs elements (memset below) */
    let mut argarray: [*mut Node; FUNC_MAX_ARGS as usize] = [null_mut(); FUNC_MAX_ARGS as usize];
    let mut lc: *mut ListCell;
    let mut i: c_int;

    Assert!(nargsprovided <= pronargs);
    if pronargs < 0 || pronargs > FUNC_MAX_ARGS {
        elog!(ERROR, "too many function arguments");
    }
    memset(
        argarray.as_mut_ptr() as *mut c_void,
        0,
        (pronargs as usize).wrapping_mul(size_of::<*mut Node>()),
    );

    /*
     * argarray[n] is written *argarray.as_mut_ptr().offset(n) below: the C
     * does not check the index, and RULES section 7 forbids indexing that
     * can panic.
     */

    /* Deconstruct the argument list into an array indexed by argnumber */
    i = 0;
    foreach!(lc, args, {
        let arg: *mut Node = *lfirst(lc) as *mut Node;

        if !IsA(arg, T_NamedArgExpr) {
            /* positional argument, assumed to precede all named args */
            Assert!((*argarray.as_mut_ptr().offset(i as isize)).is_null());
            *argarray.as_mut_ptr().offset(i as isize) = arg;
            i += 1;
        } else {
            let na: *mut NamedArgExpr = arg as *mut NamedArgExpr;

            Assert!((*na).argnumber >= 0 && (*na).argnumber < pronargs);
            Assert!((*argarray.as_mut_ptr().offset((*na).argnumber as isize)).is_null());
            *argarray.as_mut_ptr().offset((*na).argnumber as isize) = (*na).arg as *mut Node;
        }
    });

    /*
     * Fetch default expressions, if needed, and insert into array at proper
     * locations (they aren't necessarily consecutive or all used)
     */
    if nargsprovided < pronargs {
        let defaults: *mut List = fetch_function_defaults(func_tuple);

        i = pronargs - (*funcform).pronargdefaults as c_int;
        foreach!(lc, defaults, {
            if (*argarray.as_mut_ptr().offset(i as isize)).is_null() {
                *argarray.as_mut_ptr().offset(i as isize) = *lfirst(lc) as *mut Node;
            }
            i += 1;
        });
    }

    /* Now reconstruct the args list in proper order */
    args = NIL;
    i = 0;
    while i < pronargs {
        Assert!(!(*argarray.as_mut_ptr().offset(i as isize)).is_null());
        args = lappend(
            args,
            *argarray.as_mut_ptr().offset(i as isize) as *mut c_void,
        );
        i += 1;
    }

    args
}

/*
 * add_function_defaults: add missing function arguments from its defaults
 *
 * This is used only when the argument list was positional to begin with,
 * and so we know we just need to add defaults at the end.
 */
unsafe fn add_function_defaults(
    args: *mut List,
    pronargs: c_int,
    func_tuple: HeapTuple,
) -> *mut List {
    pg_func!(add_function_defaults);
    let nargsprovided: c_int = list_length(args);
    let mut defaults: *mut List;
    let ndelete: c_int;

    /* Get all the default expressions from the pg_proc tuple */
    defaults = fetch_function_defaults(func_tuple);

    /* Delete any unused defaults from the list */
    ndelete = nargsprovided + list_length(defaults) - pronargs;
    if ndelete < 0 {
        elog!(ERROR, "not enough default arguments");
    }
    if ndelete > 0 {
        defaults = list_delete_first_n(defaults, ndelete);
    }

    /* And form the combined argument list, not modifying the input list */
    list_concat_copy(args, defaults)
}

/*
 * fetch_function_defaults: get function's default arguments as expression list
 */
unsafe fn fetch_function_defaults(func_tuple: HeapTuple) -> *mut List {
    let defaults: *mut List;
    let proargdefaults: Datum;
    let str: *mut c_char;

    proargdefaults = SysCacheGetAttrNotNull(
        PROCOID,
        func_tuple,
        Anum_pg_proc_proargdefaults as AttrNumber,
    );
    str = TextDatumGetCString(proargdefaults);
    defaults = castNode::<List, c_void>(T_List, stringToNode(str));
    pfree(str as *mut c_void);
    defaults
}

/*
 * recheck_cast_function_args: recheck function args and typecast as needed
 * after adding defaults.
 *
 * It is possible for some of the defaulted arguments to be polymorphic;
 * therefore we can't assume that the default expressions have the correct
 * data types already.  We have to re-resolve polymorphics and do coercion
 * just like the parser did.
 *
 * This should be a no-op if there are no polymorphic arguments,
 * but we do it anyway to be sure.
 *
 * Note: if any casts are needed, the args list is modified in-place;
 * caller should have already copied the list structure.
 */
unsafe fn recheck_cast_function_args(
    args: *mut List,
    result_type: Oid,
    proargtypes: *mut Oid,
    pronargs: c_int,
    func_tuple: HeapTuple,
) {
    pg_func!(recheck_cast_function_args);
    let funcform: Form_pg_proc = GETSTRUCT(func_tuple) as Form_pg_proc;
    let mut nargs: c_int;
    let mut actual_arg_types: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];
    /* uninitialized in the C */
    let mut declared_arg_types: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];
    let rettype: Oid;
    let mut lc: *mut ListCell;

    if list_length(args) > FUNC_MAX_ARGS {
        elog!(ERROR, "too many function arguments");
    }
    nargs = 0;
    foreach!(lc, args, {
        /* actual_arg_types[nargs++] = ...; the test above bounds nargs */
        *actual_arg_types.as_mut_ptr().offset(nargs as isize) =
            exprType(*lfirst(lc) as *const Node);
        nargs += 1;
    });
    Assert!(nargs == pronargs);
    memcpy(
        declared_arg_types.as_mut_ptr() as *mut c_void,
        proargtypes as *const c_void,
        (pronargs as usize).wrapping_mul(size_of::<Oid>()),
    );
    rettype = enforce_generic_type_consistency(
        actual_arg_types.as_ptr(),
        declared_arg_types.as_mut_ptr(),
        nargs,
        (*funcform).prorettype,
        false,
    );
    /* let's just check we got the same answer as the parser did ... */
    if rettype != result_type {
        elog!(
            ERROR,
            "function's resolved result type changed during planning"
        );
    }

    /* perform any necessary typecasting of arguments */
    make_fn_arguments(
        null_mut(),
        args,
        actual_arg_types.as_mut_ptr(),
        declared_arg_types.as_mut_ptr(),
    );
}

/*
 * evaluate_function: try to pre-evaluate a function call
 *
 * We can do this if the function is strict and has any constant-null inputs
 * (just return a null constant), or if the function is immutable and has all
 * constant inputs (call it and return the result as a Const node).  In
 * estimation mode we are willing to pre-evaluate stable functions too.
 *
 * Returns a simplified expression if successful, or NULL if cannot
 * simplify the function.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
#[allow(clippy::if_same_then_else)] /* the two empty "okay" branches, as the C has them */
unsafe fn evaluate_function(
    funcid: Oid,
    result_type: Oid,
    result_typmod: int32,
    result_collid: Oid,
    input_collid: Oid,
    args: *mut List,
    funcvariadic: bool,
    func_tuple: HeapTuple,
    context: *mut eval_const_expressions_context,
) -> *mut Expr {
    let funcform: Form_pg_proc = GETSTRUCT(func_tuple) as Form_pg_proc;
    let mut has_nonconst_input: bool = false;
    let mut has_null_input: bool = false;
    let mut arg: *mut ListCell;
    let newexpr: *mut FuncExpr;

    /*
     * Can't simplify if it returns a set.
     */
    if (*funcform).proretset {
        return null_mut();
    }

    /*
     * Can't simplify if it returns RECORD.  The immediate problem is that it
     * will be needing an expected tupdesc which we can't supply here.
     *
     * In the case where it has OUT parameters, we could build an expected
     * tupdesc from those, but there may be other gotchas lurking.  In
     * particular, if the function were to return NULL, we would produce a
     * null constant with no remaining indication of which concrete record
     * type it is.  For now, seems best to leave the function call unreduced.
     */
    if (*funcform).prorettype == RECORDOID as Oid {
        return null_mut();
    }

    /*
     * Check for constant inputs and especially constant-NULL inputs.
     */
    foreach!(arg, args, {
        if IsA(*lfirst(arg), T_Const) {
            has_null_input |= (*(*lfirst(arg) as *mut Const)).constisnull;
        } else {
            has_nonconst_input = true;
        }
    });

    /*
     * If the function is strict and has a constant-NULL input, it will never
     * be called at all, so we can replace the call by a NULL constant, even
     * if there are other inputs that aren't constant, and even if the
     * function is not otherwise immutable.
     */
    if (*funcform).proisstrict && has_null_input {
        return makeNullConst(result_type, result_typmod, result_collid) as *mut Expr;
    }

    /*
     * Otherwise, can simplify only if all inputs are constants. (For a
     * non-strict function, constant NULL inputs are treated the same as
     * constant non-NULL inputs.)
     */
    if has_nonconst_input {
        return null_mut();
    }

    /*
     * Ordinarily we are only allowed to simplify immutable functions. But for
     * purposes of estimation, we consider it okay to simplify functions that
     * are merely stable; the risk that the result might change from planning
     * time to execution time is worth taking in preference to not being able
     * to estimate the value at all.
     */
    if (*funcform).provolatile == PROVOLATILE_IMMUTABLE as c_char {
        /* okay */
    } else if (*context).estimate && (*funcform).provolatile == PROVOLATILE_STABLE as c_char {
        /* okay */
    } else {
        return null_mut();
    }

    /*
     * OK, looks like we can simplify this operator/function.
     *
     * Build a new FuncExpr node containing the already-simplified arguments.
     */
    newexpr = makeNode::<FuncExpr>(T_FuncExpr);
    (*newexpr).funcid = funcid;
    (*newexpr).funcresulttype = result_type;
    (*newexpr).funcretset = false;
    (*newexpr).funcvariadic = funcvariadic;
    (*newexpr).funcformat = COERCE_EXPLICIT_CALL; /* doesn't matter */
    (*newexpr).funccollid = result_collid; /* doesn't matter */
    (*newexpr).inputcollid = input_collid;
    (*newexpr).args = args;
    (*newexpr).location = -1;

    evaluate_expr(
        newexpr as *mut Expr,
        result_type,
        result_typmod,
        result_collid,
    )
}

/*
 * inline_function: try to expand a function call inline
 *
 * If the function is a sufficiently simple SQL-language function
 * (just "SELECT expression"), then we can inline it and avoid the rather
 * high per-call overhead of SQL functions.  Furthermore, this can expose
 * opportunities for constant-folding within the function expression.
 *
 * We have to beware of some special cases however.  A directly or
 * indirectly recursive function would cause us to recurse forever,
 * so we keep track of which functions we are already expanding and
 * do not re-expand them.  Also, if a parameter is used more than once
 * in the SQL-function body, we require it not to contain any volatile
 * functions (volatiles might deliver inconsistent answers) nor to be
 * unreasonably expensive to evaluate.  The expensiveness check not only
 * prevents us from doing multiple evaluations of an expensive parameter
 * at runtime, but is a safety value to limit growth of an expression due
 * to repeated inlining.
 *
 * We must also beware of changing the volatility or strictness status of
 * functions by inlining them.
 *
 * Also, at the moment we can't inline functions returning RECORD.  This
 * doesn't work in the general case because it discards information such
 * as OUT-parameter declarations.
 *
 * Also, context-dependent expression nodes in the argument list are trouble.
 *
 * Returns a simplified expression if successful, or NULL if cannot
 * simplify the function.
 *
 * The C's "goto fail" is a "break 'fail" out of the labelled block that
 * runs from the first goto to the success return; the code after the block
 * is the C's code after the "fail:" label.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
#[allow(clippy::if_same_then_else)] /* the volatility test's two "goto fail" arms, as the C has them */
unsafe fn inline_function(
    funcid: Oid,
    result_type: Oid,
    result_collid: Oid,
    input_collid: Oid,
    args: *mut List,
    funcvariadic: bool,
    func_tuple: HeapTuple,
    context: *mut eval_const_expressions_context,
) -> *mut Expr {
    let funcform: Form_pg_proc = GETSTRUCT(func_tuple) as Form_pg_proc;
    let src: *mut c_char;
    let mut tmp: Datum;
    let mut isNull: bool = false;
    let oldcxt: MemoryContext;
    let mycxt: MemoryContext;
    /* uninitialized in the C */
    let mut callback_arg: inline_error_callback_arg = core::mem::zeroed();
    /* uninitialized in the C */
    let mut sqlerrcontext: ErrorContextCallback = core::mem::zeroed();
    let fexpr: *mut FuncExpr;
    let pinfo: SQLFunctionParseInfoPtr;
    let mut rettupdesc: TupleDesc = null_mut();
    let pstate: *mut ParseState;
    let raw_parsetree_list: *mut List;
    let querytree_list: *mut List;
    let querytree: *mut Query;
    let mut newexpr: *mut Node;
    let usecounts: *mut c_int;
    let mut arg: *mut ListCell;
    let mut i: c_int;

    /*
     * Forget it if the function is not SQL-language or has other showstopper
     * properties.  (The prokind and nargs checks are just paranoia.)
     */
    if (*funcform).prolang != SQLlanguageId as Oid
        || (*funcform).prokind != PROKIND_FUNCTION as c_char
        || (*funcform).prosecdef
        || (*funcform).proretset
        || (*funcform).prorettype == RECORDOID as Oid
        || !heap_attisnull(func_tuple, Anum_pg_proc_proconfig, null_mut())
        || (*funcform).pronargs as c_int != list_length(args)
    {
        return null_mut();
    }

    /* Check for recursive function, and give up trying to expand if so */
    if list_member_oid((*context).active_fns, funcid) {
        return null_mut();
    }

    /* Check permission to call function (fail later, if not) */
    if object_aclcheck(
        ProcedureRelationId as Oid,
        funcid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    ) != ACLCHECK_OK
    {
        return null_mut();
    }

    /* Check whether a plugin wants to hook function entry/exit */
    if FmgrHookIsNeeded(funcid) {
        return null_mut();
    }

    /*
     * Make a temporary memory context, so that we don't leak all the stuff
     * that parsing might create.
     */
    mycxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"inline_function",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(mycxt);

    /*
     * We need a dummy FuncExpr node containing the already-simplified
     * arguments.  (In some cases we don't really need it, but building it is
     * cheap enough that it's not worth contortions to avoid.)
     */
    fexpr = makeNode::<FuncExpr>(T_FuncExpr);
    (*fexpr).funcid = funcid;
    (*fexpr).funcresulttype = result_type;
    (*fexpr).funcretset = false;
    (*fexpr).funcvariadic = funcvariadic;
    (*fexpr).funcformat = COERCE_EXPLICIT_CALL; /* doesn't matter */
    (*fexpr).funccollid = result_collid; /* doesn't matter */
    (*fexpr).inputcollid = input_collid;
    (*fexpr).args = args;
    (*fexpr).location = -1;

    /* Fetch the function body */
    tmp = SysCacheGetAttrNotNull(PROCOID, func_tuple, Anum_pg_proc_prosrc as AttrNumber);
    src = TextDatumGetCString(tmp);

    /*
     * Setup error traceback support for ereport().  This is so that we can
     * finger the function that bad information came from.
     */
    callback_arg.proname = NameStr(&raw const (*funcform).proname);
    callback_arg.prosrc = src;

    sqlerrcontext.callback = Some(sql_inline_error_callback);
    sqlerrcontext.arg = &raw mut callback_arg as *mut c_void;
    sqlerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut sqlerrcontext;

    'fail: {
        /* If we have prosqlbody, pay attention to that not prosrc */
        tmp = SysCacheGetAttr(
            PROCOID,
            func_tuple,
            Anum_pg_proc_prosqlbody as AttrNumber,
            &raw mut isNull,
        );
        if !isNull {
            let n: *mut Node;
            let query_list: *mut List;

            n = stringToNode(TextDatumGetCString(tmp)) as *mut Node;
            if IsA(n, T_List) {
                query_list = linitial_node::<List>(T_List, castNode::<List, Node>(T_List, n));
            } else {
                query_list = list_make1(n);
            }
            if list_length(query_list) != 1 {
                break 'fail;
            }
            querytree = *linitial(query_list) as *mut Query;

            /*
             * Because we'll insist below that the querytree have an empty rtable
             * and no sublinks, it cannot have any relation references that need
             * to be locked or rewritten.  So we can omit those steps.
             */
        } else {
            /* Set up to handle parameters while parsing the function body. */
            pinfo = prepare_sql_fn_parse_info(func_tuple, fexpr as *mut Node, input_collid);

            /*
             * We just do parsing and parse analysis, not rewriting, because
             * rewriting will not affect table-free-SELECT-only queries, which is
             * all that we care about.  Also, we can punt as soon as we detect
             * more than one command in the function body.
             */
            raw_parsetree_list = pg_parse_query(src);
            if list_length(raw_parsetree_list) != 1 {
                break 'fail;
            }

            pstate = make_parsestate(null_mut());
            (*pstate).p_sourcetext = src;
            sql_fn_parser_setup(pstate, pinfo);

            querytree =
                transformTopLevelStmt(pstate, *linitial(raw_parsetree_list) as *mut RawStmt);

            free_parsestate(pstate);
        }

        /*
         * The single command must be a simple "SELECT expression".
         *
         * Note: if you change the tests involved in this, see also plpgsql's
         * exec_simple_check_plan().  That generally needs to have the same idea
         * of what's a "simple expression", so that inlining a function that
         * previously wasn't inlined won't change plpgsql's conclusion.
         */
        if !IsA(querytree, T_Query)
            || (*querytree).commandType != CMD_SELECT
            || (*querytree).hasAggs
            || (*querytree).hasWindowFuncs
            || (*querytree).hasTargetSRFs
            || (*querytree).hasSubLinks
            || !(*querytree).cteList.is_null()
            || !(*querytree).rtable.is_null()
            || !(*(*querytree).jointree).fromlist.is_null()
            || !(*(*querytree).jointree).quals.is_null()
            || !(*querytree).groupClause.is_null()
            || !(*querytree).groupingSets.is_null()
            || !(*querytree).havingQual.is_null()
            || !(*querytree).windowClause.is_null()
            || !(*querytree).distinctClause.is_null()
            || !(*querytree).sortClause.is_null()
            || !(*querytree).limitOffset.is_null()
            || !(*querytree).limitCount.is_null()
            || !(*querytree).setOperations.is_null()
            || list_length((*querytree).targetList) != 1
        {
            break 'fail;
        }

        /* If the function result is composite, resolve it */
        let _ = get_expr_result_type(fexpr as *mut Node, null_mut(), &raw mut rettupdesc);

        /*
         * Make sure the function (still) returns what it's declared to.  This
         * will raise an error if wrong, but that's okay since the function would
         * fail at runtime anyway.  Note that check_sql_fn_retval will also insert
         * a coercion if needed to make the tlist expression match the declared
         * type of the function.
         *
         * Note: we do not try this until we have verified that no rewriting was
         * needed; that's probably not important, but let's be careful.
         */
        querytree_list = list_make1(querytree);
        if check_sql_fn_retval(
            list_make1(querytree_list),
            result_type,
            rettupdesc,
            (*funcform).prokind,
            false,
        ) {
            break 'fail; /* reject whole-tuple-result cases */
        }

        /*
         * Given the tests above, check_sql_fn_retval shouldn't have decided to
         * inject a projection step, but let's just make sure.
         */
        if querytree != *linitial(querytree_list) as *mut Query {
            break 'fail;
        }

        /* Now we can grab the tlist expression */
        newexpr = (*(*linitial((*querytree).targetList) as *mut TargetEntry)).expr as *mut Node;

        /*
         * If the SQL function returns VOID, we can only inline it if it is a
         * SELECT of an expression returning VOID (ie, it's just a redirection to
         * another VOID-returning function).  In all non-VOID-returning cases,
         * check_sql_fn_retval should ensure that newexpr returns the function's
         * declared result type, so this test shouldn't fail otherwise; but we may
         * as well cope gracefully if it does.
         */
        if exprType(newexpr) != result_type {
            break 'fail;
        }

        /*
         * Additional validity checks on the expression.  It mustn't be more
         * volatile than the surrounding function (this is to avoid breaking hacks
         * that involve pretending a function is immutable when it really ain't).
         * If the surrounding function is declared strict, then the expression
         * must contain only strict constructs and must use all of the function
         * parameters (this is overkill, but an exact analysis is hard).
         */
        if (*funcform).provolatile == PROVOLATILE_IMMUTABLE as c_char
            && contain_mutable_functions(newexpr)
        {
            break 'fail;
        } else if (*funcform).provolatile == PROVOLATILE_STABLE as c_char
            && contain_volatile_functions(newexpr)
        {
            break 'fail;
        }

        if (*funcform).proisstrict && contain_nonstrict_functions(newexpr) {
            break 'fail;
        }

        /*
         * If any parameter expression contains a context-dependent node, we can't
         * inline, for fear of putting such a node into the wrong context.
         */
        if contain_context_dependent_node(args as *mut Node) {
            break 'fail;
        }

        /*
         * We may be able to do it; there are still checks on parameter usage to
         * make, but those are most easily done in combination with the actual
         * substitution of the inputs.  So start building expression with inputs
         * substituted.
         */
        usecounts =
            palloc0(((*funcform).pronargs as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
        newexpr =
            substitute_actual_parameters(newexpr, (*funcform).pronargs as c_int, args, usecounts);

        /* Now check for parameter usage */
        i = 0;
        foreach!(arg, args, {
            let param: *mut Node = *lfirst(arg) as *mut Node;

            if *usecounts.offset(i as isize) == 0 {
                /* Param not used at all: uncool if func is strict */
                if (*funcform).proisstrict {
                    break 'fail;
                }
            } else if *usecounts.offset(i as isize) != 1 {
                /* Param used multiple times: uncool if expensive or volatile */
                let mut eval_cost = MaybeUninit::<QualCost>::uninit();

                /*
                 * We define "expensive" as "contains any subplan or more than 10
                 * operators".  Note that the subplan search has to be done
                 * explicitly, since cost_qual_eval() will barf on unplanned
                 * subselects.
                 */
                if contain_subplans(param) {
                    break 'fail;
                }
                cost_qual_eval(eval_cost.as_mut_ptr(), list_make1(param), null_mut());
                if (*eval_cost.as_ptr()).startup + (*eval_cost.as_ptr()).per_tuple
                    > 10.0 * cpu_operator_cost
                /* the C's int 10, converted to double */
                {
                    break 'fail;
                }

                /*
                 * Check volatility last since this is more expensive than the
                 * above tests
                 */
                if contain_volatile_functions(param) {
                    break 'fail;
                }
            }
            i += 1;
        });

        /*
         * Whew --- we can make the substitution.  Copy the modified expression
         * out of the temporary memory context, and clean up.
         */
        MemoryContextSwitchTo(oldcxt);

        newexpr = copyObject(newexpr);

        MemoryContextDelete(mycxt);

        /*
         * If the result is of a collatable type, force the result to expose the
         * correct collation.  In most cases this does not matter, but it's
         * possible that the function result is used directly as a sort key or in
         * other places where we expect exprCollation() to tell the truth.
         */
        if OidIsValid(result_collid) {
            let exprcoll: Oid = exprCollation(newexpr);

            if OidIsValid(exprcoll) && exprcoll != result_collid {
                let newnode: *mut CollateExpr = makeNode::<CollateExpr>(T_CollateExpr);

                (*newnode).arg = newexpr as *mut Expr;
                (*newnode).collOid = result_collid;
                (*newnode).location = -1;

                newexpr = newnode as *mut Node;
            }
        }

        /*
         * Since there is now no trace of the function in the plan tree, we must
         * explicitly record the plan's dependency on the function.
         */
        if !(*context).root.is_null() {
            record_plan_function_dependency((*context).root, funcid);
        }

        /*
         * Recursively try to simplify the modified expression.  Here we must add
         * the current function to the context list of active functions.
         */
        (*context).active_fns = lappend_oid((*context).active_fns, funcid);
        newexpr = eval_const_expressions_mutator(newexpr, context);
        (*context).active_fns = list_delete_last((*context).active_fns);

        error_context_stack = sqlerrcontext.previous;

        return newexpr as *mut Expr;
    }

    /* Here if func is not inlinable: release temp memory and return NULL */
    /* fail: */
    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(mycxt);
    error_context_stack = sqlerrcontext.previous;

    null_mut()
}

/*
 * Replace Param nodes by appropriate actual parameters
 */
unsafe fn substitute_actual_parameters(
    expr: *mut Node,
    nargs: c_int,
    args: *mut List,
    usecounts: *mut c_int,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: substitute_actual_parameters_context = core::mem::zeroed();

    context.nargs = nargs;
    context.args = args;
    context.usecounts = usecounts;

    substitute_actual_parameters_mutator(expr, &raw mut context)
}

unsafe extern "C" fn substitute_actual_parameters_mutator(
    node: *mut Node,
    context: *mut substitute_actual_parameters_context,
) -> *mut Node {
    pg_func!(substitute_actual_parameters_mutator);

    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        if (*param).paramkind != PARAM_EXTERN {
            elog!(
                ERROR,
                "unexpected paramkind: %d",
                (*param).paramkind as c_int
            );
        }
        if (*param).paramid <= 0 || (*param).paramid > (*context).nargs {
            elog!(ERROR, "invalid paramid: %d", (*param).paramid);
        }

        /* Count usage of parameter */
        *(*context).usecounts.offset(((*param).paramid - 1) as isize) += 1;

        /* Select the appropriate actual arg and replace the Param with it */
        /* We don't need to copy at this time (it'll get done later) */
        return list_nth((*context).args, (*param).paramid - 1) as *mut Node;
    }
    expression_tree_mutator(node, substitute_actual_parameters_mutator, context)
}

/*
 * error context callback to let us supply a call-stack traceback
 */
unsafe extern "C" fn sql_inline_error_callback(arg: *mut c_void) {
    let callback_arg: *mut inline_error_callback_arg = arg as *mut inline_error_callback_arg;
    let syntaxerrposition: c_int;

    /* If it's a syntax error, convert to internal syntax error report */
    syntaxerrposition = geterrposition();
    if syntaxerrposition > 0 {
        errposition(0);
        internalerrposition(syntaxerrposition);
        internalerrquery((*callback_arg).prosrc);
    }

    errcontext!(
        "SQL function \"%s\" during inlining",
        (*callback_arg).proname
    );
}

/*
 * evaluate_expr: pre-evaluate a constant expression
 *
 * We use the executor's routine ExecEvalExpr() to avoid duplication of
 * code and ensure we get the same result as the executor would get.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn evaluate_expr(
    expr: *mut Expr,
    result_type: Oid,
    result_typmod: int32,
    result_collation: Oid,
) -> *mut Expr {
    let estate: *mut EState;
    let exprstate: *mut ExprState;
    let oldcontext: MemoryContext;
    let mut const_val: Datum;
    let mut const_is_null: bool = false;
    let mut resultTypLen: int16 = 0;
    let mut resultTypByVal: bool = false;

    /*
     * To use the executor, we need an EState.
     */
    estate = CreateExecutorState();

    /* We can use the estate's working context to avoid memory leaks. */
    oldcontext = MemoryContextSwitchTo((*estate).es_query_cxt);

    /* Make sure any opfuncids are filled in. */
    fix_opfuncids(expr as *mut Node);

    /*
     * Prepare expr for execution.  (Note: we can't use ExecPrepareExpr
     * because it'd result in recursively invoking eval_const_expressions.)
     */
    exprstate = ExecInitExpr(expr, null_mut());

    /*
     * And evaluate it.
     *
     * It is OK to use a default econtext because none of the ExecEvalExpr()
     * code used in this situation will use econtext.  That might seem
     * fortuitous, but it's not so unreasonable --- a constant expression does
     * not depend on context, by definition, n'est ce pas?
     */
    const_val = ExecEvalExprSwitchContext(
        exprstate,
        GetPerTupleExprContext(estate),
        &raw mut const_is_null,
    );

    /* Get info needed about result datatype */
    get_typlenbyval(result_type, &raw mut resultTypLen, &raw mut resultTypByVal);

    /* Get back to outer memory context */
    MemoryContextSwitchTo(oldcontext);

    /*
     * Must copy result out of sub-context used by expression eval.
     *
     * Also, if it's varlena, forcibly detoast it.  This protects us against
     * storing TOAST pointers into plans that might outlive the referenced
     * data.  (makeConst would handle detoasting anyway, but it's worth a few
     * extra lines here so that we can do the copy and detoast in one step.)
     */
    if !const_is_null {
        if resultTypLen == -1 {
            const_val = PointerGetDatum(PG_DETOAST_DATUM_COPY(const_val));
        } else {
            const_val = datumCopy(const_val, resultTypByVal, resultTypLen as c_int);
        }
    }

    /* Release all the junk we just created */
    FreeExecutorState(estate);

    /*
     * Make the constant result node.
     */
    makeConst(
        result_type,
        result_typmod,
        result_collation,
        resultTypLen as c_int,
        const_val,
        const_is_null,
        resultTypByVal,
    ) as *mut Expr
}

/*
 * inline_function_in_from
 *		Attempt to "inline" a function in the FROM clause.
 *
 * "rte" is an RTE_FUNCTION rangetable entry.  If it represents a call of a
 * function that can be inlined, expand the function and return the
 * substitute Query structure.  Otherwise, return NULL.
 *
 * We assume that the RTE's expression has already been put through
 * eval_const_expressions(), which among other things will take care of
 * default arguments and named-argument notation.
 *
 * This has a good deal of similarity to inline_function(), but that's
 * for the general-expression case, and there are enough differences to
 * justify separate functions.
 *
 * The C's "goto fail" is a "break 'fail", as in inline_function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inline_function_in_from(
    root: *mut PlannerInfo,
    rte: *mut RangeTblEntry,
) -> *mut Query {
    pg_func!(inline_function_in_from);
    let rtfunc: *mut RangeTblFunction;
    let fexpr: *mut FuncExpr;
    let func_oid: Oid;
    let func_tuple: HeapTuple;
    let funcform: Form_pg_proc;
    let oldcxt: MemoryContext;
    let mycxt: MemoryContext;
    let tmp: Datum;
    let src: *mut c_char;
    /* uninitialized in the C */
    let mut callback_arg: inline_error_callback_arg = core::mem::zeroed();
    /* uninitialized in the C */
    let mut sqlerrcontext: ErrorContextCallback = core::mem::zeroed();
    let mut querytree: *mut Query = null_mut();

    Assert!((*rte).rtekind == RTE_FUNCTION);

    /*
     * Guard against infinite recursion during expansion by checking for stack
     * overflow.  (There's no need to do more.)
     */
    check_stack_depth();

    /* Fail if the RTE has ORDINALITY - we don't implement that here. */
    if (*rte).funcordinality {
        return null_mut();
    }

    /* Fail if RTE isn't a single, simple FuncExpr */
    if list_length((*rte).functions) != 1 {
        return null_mut();
    }
    rtfunc = *linitial((*rte).functions) as *mut RangeTblFunction;

    if !IsA((*rtfunc).funcexpr, T_FuncExpr) {
        return null_mut();
    }
    fexpr = (*rtfunc).funcexpr as *mut FuncExpr;

    func_oid = (*fexpr).funcid;

    /*
     * Refuse to inline if the arguments contain any volatile functions or
     * sub-selects.  Volatile functions are rejected because inlining may
     * result in the arguments being evaluated multiple times, risking a
     * change in behavior.  Sub-selects are rejected partly for implementation
     * reasons (pushing them down another level might change their behavior)
     * and partly because they're likely to be expensive and so multiple
     * evaluation would be bad.
     */
    if contain_volatile_functions((*fexpr).args as *mut Node)
        || contain_subplans((*fexpr).args as *mut Node)
    {
        return null_mut();
    }

    /* Check permission to call function (fail later, if not) */
    if object_aclcheck(
        ProcedureRelationId as Oid,
        func_oid,
        GetUserId(),
        ACL_EXECUTE as AclMode,
    ) != ACLCHECK_OK
    {
        return null_mut();
    }

    /* Check whether a plugin wants to hook function entry/exit */
    if FmgrHookIsNeeded(func_oid) {
        return null_mut();
    }

    /*
     * OK, let's take a look at the function's pg_proc entry.
     */
    func_tuple = SearchSysCache1(PROCOID, ObjectIdGetDatum(func_oid));
    if !HeapTupleIsValid(func_tuple) {
        elog!(ERROR, "cache lookup failed for function %u", func_oid);
    }
    funcform = GETSTRUCT(func_tuple) as Form_pg_proc;

    /*
     * If the function SETs any configuration parameters, inlining would cause
     * us to miss making those changes.
     */
    if !heap_attisnull(func_tuple, Anum_pg_proc_proconfig, null_mut()) {
        ReleaseSysCache(func_tuple);
        return null_mut();
    }

    /*
     * Make a temporary memory context, so that we don't leak all the stuff
     * that parsing and rewriting might create.  If we succeed, we'll copy
     * just the finished query tree back up to the caller's context.
     */
    mycxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"inline_function_in_from",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(mycxt);

    /* Fetch the function body */
    tmp = SysCacheGetAttrNotNull(PROCOID, func_tuple, Anum_pg_proc_prosrc as AttrNumber);
    src = TextDatumGetCString(tmp);

    /*
     * If the function has an attached support function that can handle
     * SupportRequestInlineInFrom, then attempt to inline with that.
     */
    if (*funcform).prosupport != 0 {
        /* uninitialized in the C */
        let mut req: SupportRequestInlineInFrom = core::mem::zeroed();

        req.type_ = T_SupportRequestInlineInFrom;
        req.root = root;
        req.rtfunc = rtfunc;
        req.proc_ = func_tuple;

        querytree = DatumGetPointer(OidFunctionCall1(
            (*funcform).prosupport,
            PointerGetDatum(&raw mut req),
        )) as *mut Query;
    }

    /*
     * Setup error traceback support for ereport().  This is so that we can
     * finger the function that bad information came from.  We don't install
     * this while running the support function, since it'd be likely to do the
     * wrong thing: any parse errors reported during that are very likely not
     * against the raw function source text.
     */
    callback_arg.proname = NameStr(&raw const (*funcform).proname);
    callback_arg.prosrc = src;

    sqlerrcontext.callback = Some(sql_inline_error_callback);
    sqlerrcontext.arg = &raw mut callback_arg as *mut c_void;
    sqlerrcontext.previous = error_context_stack;
    error_context_stack = &raw mut sqlerrcontext;

    'fail: {
        /*
         * If SupportRequestInlineInFrom didn't work, try our built-in inlining
         * mechanism.
         */
        if querytree.is_null() {
            querytree = inline_sql_function_in_from(root, rtfunc, fexpr, func_tuple, funcform, src);
        }

        if querytree.is_null() {
            break 'fail; /* no luck there either, fail */
        }

        /*
         * The result had better be a SELECT Query.
         */
        Assert!(IsA(querytree, T_Query));
        Assert!((*querytree).commandType == CMD_SELECT);

        /*
         * Looks good --- substitute parameters into the query.
         */
        querytree = substitute_actual_parameters_in_from(
            querytree,
            (*funcform).pronargs as c_int,
            (*fexpr).args,
        );

        /*
         * Copy the modified query out of the temporary memory context, and clean
         * up.
         */
        MemoryContextSwitchTo(oldcxt);

        querytree = copyObject(querytree);

        MemoryContextDelete(mycxt);
        error_context_stack = sqlerrcontext.previous;
        ReleaseSysCache(func_tuple);

        /*
         * We don't have to fix collations here because the upper query is already
         * parsed, ie, the collations in the RTE are what count.
         */

        /*
         * Since there is now no trace of the function in the plan tree, we must
         * explicitly record the plan's dependency on the function.
         */
        record_plan_function_dependency(root, func_oid);

        /*
         * We must also notice if the inserted query adds a dependency on the
         * calling role due to RLS quals.
         */
        if (*querytree).hasRowSecurity {
            (*(*root).glob).dependsOnRole = true;
        }

        return querytree;
    }

    /* Here if func is not inlinable: release temp memory and return NULL */
    /* fail: */
    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(mycxt);
    error_context_stack = sqlerrcontext.previous;
    ReleaseSysCache(func_tuple);

    null_mut()
}

/*
 * inline_sql_function_in_from
 *
 * This implements inline_function_in_from for SQL-language functions.
 * Returns NULL if the function couldn't be inlined.
 *
 * The division of labor between here and inline_function_in_from is based
 * on the rule that inline_function_in_from should make all checks that are
 * certain to be required in both this case and the support-function case.
 * Support functions might also want to make checks analogous to the ones
 * made here, but then again they might not, or they might just assume that
 * the function they are attached to can validly be inlined.
 */
#[allow(unused_variables)] /* root: the C does not use it either */
unsafe fn inline_sql_function_in_from(
    root: *mut PlannerInfo,
    rtfunc: *mut RangeTblFunction,
    fexpr: *mut FuncExpr,
    func_tuple: HeapTuple,
    funcform: Form_pg_proc,
    src: *const c_char,
) -> *mut Query {
    let sqlbody: Datum;
    let mut isNull: bool = false;
    let mut querytree_list: *mut List;
    let mut querytree: *mut Query;
    let functypclass: TypeFuncClass;
    let mut rettupdesc: TupleDesc = null_mut();

    /*
     * The function must be declared to return a set, else inlining would
     * change the results if the contained SELECT didn't return exactly one
     * row.
     */
    if !(*fexpr).funcretset {
        return null_mut();
    }

    /*
     * Forget it if the function is not SQL-language or has other showstopper
     * properties.  In particular it mustn't be declared STRICT, since we
     * couldn't enforce that.  It also mustn't be VOLATILE, because that is
     * supposed to cause it to be executed with its own snapshot, rather than
     * sharing the snapshot of the calling query.  We also disallow returning
     * SETOF VOID, because inlining would result in exposing the actual result
     * of the function's last SELECT, which should not happen in that case.
     * (Rechecking prokind, proretset, and pronargs is just paranoia.)
     */
    if (*funcform).prolang != SQLlanguageId as Oid
        || (*funcform).prokind != PROKIND_FUNCTION as c_char
        || (*funcform).proisstrict
        || (*funcform).provolatile == PROVOLATILE_VOLATILE as c_char
        || (*funcform).prorettype == VOIDOID as Oid
        || (*funcform).prosecdef
        || !(*funcform).proretset
        || list_length((*fexpr).args) != (*funcform).pronargs as c_int
    {
        return null_mut();
    }

    /* If we have prosqlbody, pay attention to that not prosrc */
    sqlbody = SysCacheGetAttr(
        PROCOID,
        func_tuple,
        Anum_pg_proc_prosqlbody as AttrNumber,
        &raw mut isNull,
    );
    if !isNull {
        let n: *mut Node;

        n = stringToNode(TextDatumGetCString(sqlbody)) as *mut Node;
        if IsA(n, T_List) {
            querytree_list = linitial_node::<List>(T_List, castNode::<List, Node>(T_List, n));
        } else {
            querytree_list = list_make1(n);
        }
        if list_length(querytree_list) != 1 {
            return null_mut();
        }
        querytree = *linitial(querytree_list) as *mut Query;

        /* Acquire necessary locks, then apply rewriter. */
        AcquireRewriteLocks(querytree, true, false);
        querytree_list = pg_rewrite_query(querytree);
        if list_length(querytree_list) != 1 {
            return null_mut();
        }
        querytree = *linitial(querytree_list) as *mut Query;
    } else {
        let pinfo: SQLFunctionParseInfoPtr;
        let raw_parsetree_list: *mut List;

        /*
         * Set up to handle parameters while parsing the function body.  We
         * can use the FuncExpr just created as the input for
         * prepare_sql_fn_parse_info.
         */
        pinfo = prepare_sql_fn_parse_info(func_tuple, fexpr as *mut Node, (*fexpr).inputcollid);

        /*
         * Parse, analyze, and rewrite (unlike inline_function(), we can't
         * skip rewriting here).  We can fail as soon as we find more than one
         * query, though.
         */
        raw_parsetree_list = pg_parse_query(src);
        if list_length(raw_parsetree_list) != 1 {
            return null_mut();
        }

        querytree_list = pg_analyze_and_rewrite_withcb(
            *linitial(raw_parsetree_list) as *mut RawStmt,
            src,
            /*
             * (ParserSetupHook) sql_fn_parser_setup: the C casts the
             * function, whose second parameter is a SQLFunctionParseInfoPtr,
             * to the hook's type, whose second parameter is a void *.
             */
            Some(core::mem::transmute::<
                unsafe extern "C" fn(*mut ParseState, SQLFunctionParseInfoPtr),
                unsafe extern "C" fn(*mut ParseState, *mut c_void),
            >(sql_fn_parser_setup)),
            pinfo as *mut c_void,
            null_mut(),
        );
        if list_length(querytree_list) != 1 {
            return null_mut();
        }
        querytree = *linitial(querytree_list) as *mut Query;
    }

    /*
     * Also resolve the actual function result tupdesc, if composite.  If we
     * have a coldeflist, believe that; otherwise use get_expr_result_type.
     * (This logic should match ExecInitFunctionScan.)
     */
    if (*rtfunc).funccolnames != NIL {
        functypclass = TYPEFUNC_RECORD;
        rettupdesc = BuildDescFromLists(
            (*rtfunc).funccolnames,
            (*rtfunc).funccoltypes,
            (*rtfunc).funccoltypmods,
            (*rtfunc).funccolcollations,
        );
    } else {
        functypclass = get_expr_result_type(fexpr as *mut Node, null_mut(), &raw mut rettupdesc);
    }

    /*
     * The single command must be a plain SELECT.
     */
    if !IsA(querytree, T_Query) || (*querytree).commandType != CMD_SELECT {
        return null_mut();
    }

    /*
     * Make sure the function (still) returns what it's declared to.  This
     * will raise an error if wrong, but that's okay since the function would
     * fail at runtime anyway.  Note that check_sql_fn_retval will also insert
     * coercions if needed to make the tlist expression(s) match the declared
     * type of the function.  We also ask it to insert dummy NULL columns for
     * any dropped columns in rettupdesc, so that the elements of the modified
     * tlist match up to the attribute numbers.
     *
     * If the function returns a composite type, don't inline unless the check
     * shows it's returning a whole tuple result; otherwise what it's
     * returning is a single composite column which is not what we need.
     */
    if !check_sql_fn_retval(
        list_make1(querytree_list),
        (*fexpr).funcresulttype,
        rettupdesc,
        (*funcform).prokind,
        true,
    ) && (functypclass == TYPEFUNC_COMPOSITE
        || functypclass == TYPEFUNC_COMPOSITE_DOMAIN
        || functypclass == TYPEFUNC_RECORD)
    {
        return null_mut(); /* reject not-whole-tuple-result cases */
    }

    /*
     * check_sql_fn_retval might've inserted a projection step, but that's
     * fine; just make sure we use the upper Query.
     */
    querytree = linitial_node::<Query>(T_Query, querytree_list);

    querytree
}

/*
 * Replace Param nodes by appropriate actual parameters
 *
 * This is just enough different from substitute_actual_parameters()
 * that it needs its own code.
 */
unsafe fn substitute_actual_parameters_in_from(
    expr: *mut Query,
    nargs: c_int,
    args: *mut List,
) -> *mut Query {
    /* uninitialized in the C */
    let mut context: substitute_actual_parameters_in_from_context = core::mem::zeroed();

    context.nargs = nargs;
    context.args = args;
    context.sublevels_up = 1;

    query_tree_mutator(
        expr,
        substitute_actual_parameters_in_from_mutator,
        &raw mut context,
        0,
    )
}

unsafe extern "C" fn substitute_actual_parameters_in_from_mutator(
    node: *mut Node,
    context: *mut substitute_actual_parameters_in_from_context,
) -> *mut Node {
    pg_func!(substitute_actual_parameters_in_from_mutator);
    let result: *mut Node;

    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Query) {
        (*context).sublevels_up += 1;
        result = query_tree_mutator(
            node as *mut Query,
            substitute_actual_parameters_in_from_mutator,
            context,
            0,
        ) as *mut Node;
        (*context).sublevels_up -= 1;
        return result;
    }
    if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        if (*param).paramkind == PARAM_EXTERN {
            if (*param).paramid <= 0 || (*param).paramid > (*context).nargs {
                elog!(ERROR, "invalid paramid: %d", (*param).paramid);
            }

            /*
             * Since the parameter is being inserted into a subquery, we must
             * adjust levels.
             */
            result = copyObject(list_nth((*context).args, (*param).paramid - 1) as *mut Node);
            IncrementVarSublevelsUp(result, (*context).sublevels_up, 0);
            return result;
        }
    }
    expression_tree_mutator(node, substitute_actual_parameters_in_from_mutator, context)
}

/*
 * pull_paramids
 *		Returns a Bitmapset containing the paramids of all PARAM_EXEC Params
 *		in 'expr'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pull_paramids(expr: *mut Expr) -> *mut Bitmapset {
    let mut result: *mut Bitmapset = null_mut();

    let _ = pull_paramids_walker(expr as *mut Node, &raw mut result);

    result
}

unsafe extern "C" fn pull_paramids_walker(node: *mut Node, context: *mut *mut Bitmapset) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        if (*param).paramkind == PARAM_EXEC {
            *context = bms_add_member(*context, (*param).paramid);
        }
        return false;
    }
    expression_tree_walker(node, pull_paramids_walker, context)
}

/*
 * expression_has_grouping_conflict
 *	  Detect whether 'expr' would distinguish rows that a grouping mechanism
 *	  (GROUP BY, DISTINCT, DISTINCT ON, window PARTITION BY, or set operation)
 *	  considers equal.
 *
 * The caller supplies a get_eqop callback (see clauses.h) so the same walker
 * serves every grouping context.  The callback identifies a grouping column by
 * returning a valid eqop for its Var.  A grouping column is safe to reference
 * only if the reference yields the same result for every value the grouping
 * treats as equal.  Otherwise, pushing the clause past the grouping could
 * discard rows that the grouping would have combined into a single group.
 *
 * The reference is provably safe only when the grouping column is a direct
 * operand of a comparison that tests the grouping's own equality.  Such an
 * operand is rejected when the comparison's operator does not have equality
 * semantics compatible with the grouping eqop, or, for a nondeterministic
 * collation, when the comparison applies a collation other than the column's.
 *
 * For a nondeterministic collation, every other reference is rejected: a
 * comparison under a different collation, and any function or operator over
 * the column, because we cannot tell whether the function yields the same
 * result for values the grouping treats as equal, and many do not.  A column
 * with a deterministic collation is not restricted this way.
 *
 * This leaves one case uncaught: with a deterministic collation, a function
 * over the column can still feed a finer comparison than the direct-operand
 * check sees, for example record_image_ops over a rebuilt record, or scale()
 * over numeric where two equal values differ in scale.  Catching it would
 * require knowing that a type's equality is bitwise, which we do not test
 * here.
 *
 * Returns true if any such conflict exists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expression_has_grouping_conflict(
    expr: *mut Node,
    get_eqop: grouping_eqop_callback,
    context: *mut c_void,
) -> bool {
    /* uninitialized in the C */
    let mut ctx: grouping_walker_ctx = core::mem::zeroed();

    if expr.is_null() {
        return false;
    }

    ctx.get_eqop = get_eqop;
    ctx.cb_context = context;
    ctx.case_var = null_mut();

    grouping_conflict_walker(expr, &raw mut ctx)
}

/*
 * Walker function for expression_has_grouping_conflict.
 *
 * A comparison node checks its direct operands with grouping_check_operand,
 * which does not recurse into a grouping-column operand.  A grouping column
 * therefore reaches the Var branch only when it is referenced in some other
 * way: wrapped in a function or other expression, used as the whole qual (a
 * bare boolean column), or used as an operand of an operator that is not a
 * btree/hash member and so is not treated as a comparison here.
 *
 * Comparison nodes are OpExpr/ScalarArrayOpExpr whose operator is a btree/hash
 * member, and RowCompareExpr (one operator and collation per column).  A
 * simple CASE (CaseExpr with a non-NULL arg) is a comparison in disguise:
 * parse analysis builds each WHEN as "OpExpr(CaseTestExpr op val)", with the
 * CaseTestExpr standing in for the arg.  If the arg is a Var (after looking
 * through RelabelType), it is bound in ctx->case_var while the WHEN
 * conditions are walked and each CaseTestExpr is resolved to it, so the Var
 * is checked exactly as each WHEN uses it.  Any other arg is walked once as
 * a non-operand and its CaseTestExprs are ignored, as are those in an
 * ArrayCoerceExpr's elemexpr and a JsonConstructorExpr's coercion, which
 * stand for something else.
 */
unsafe extern "C" fn grouping_conflict_walker(
    node: *mut Node,
    ctx: *mut grouping_walker_ctx,
) -> bool {
    if node.is_null() {
        return false;
    }

    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        /*
         * A grouping column reaches here when it was not handled as a direct
         * operand by a comparison node above (see the function header).  That
         * is safe for a deterministic collation, but not for a
         * nondeterministic one, where the reference may distinguish values
         * the grouping considers equal.  A bare boolean qual is safe too:
         * boolean is not collatable, so it takes the deterministic path here.
         */
        if OidIsValid((*ctx).get_eqop.unwrap_unchecked()(var, (*ctx).cb_context))
            && OidIsValid((*var).varcollid)
            && !get_collation_isdeterministic((*var).varcollid)
        {
            return true;
        }
        return false;
    } else if IsA(node, T_OpExpr) {
        let opexpr: *mut OpExpr = node as *mut OpExpr;

        if op_is_safe_index_member((*opexpr).opno) {
            return grouping_check_operands(
                (*opexpr).opno,
                (*opexpr).inputcollid,
                (*opexpr).args,
                ctx,
            );
        }
        /* fall through */
    } else if IsA(node, T_ScalarArrayOpExpr) {
        let saop: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;

        if op_is_safe_index_member((*saop).opno) {
            return grouping_check_operands((*saop).opno, (*saop).inputcollid, (*saop).args, ctx);
        }
        /* fall through */
    } else if IsA(node, T_RowCompareExpr) {
        let rcexpr: *mut RowCompareExpr = node as *mut RowCompareExpr;
        let mut lc_l: *mut ListCell;
        let mut lc_r: *mut ListCell;
        let mut lc_o: *mut ListCell;
        let mut lc_c: *mut ListCell;

        /* Each column is compared under its own operator and inputcollid. */
        forfour!(
            lc_l,
            (*rcexpr).largs,
            lc_r,
            (*rcexpr).rargs,
            lc_o,
            (*rcexpr).opnos,
            lc_c,
            (*rcexpr).inputcollids,
            {
                let opno: Oid = lfirst_oid(lc_o);
                let collid: Oid = lfirst_oid(lc_c);

                if grouping_check_operand(*lfirst(lc_l) as *mut Node, opno, collid, ctx)
                    || grouping_check_operand(*lfirst(lc_r) as *mut Node, opno, collid, ctx)
                {
                    return true;
                }
            }
        );
        return false;
    } else if IsA(node, T_CaseTestExpr) {
        /*
         * A direct operand of a comparison is handled by
         * grouping_check_operand; any other use is a non-operand reference to
         * the Var it stands for, if any.
         */
        return grouping_conflict_walker((*ctx).case_var as *mut Node, ctx);
    } else if IsA(node, T_ArrayCoerceExpr) {
        let acexpr: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;
        let save_case_var: *mut Var = (*ctx).case_var;
        let result: bool;

        if grouping_conflict_walker((*acexpr).arg as *mut Node, ctx) {
            return true;
        }

        /* The CaseTestExpr in elemexpr is an array element, not case_var. */
        (*ctx).case_var = null_mut();
        result = grouping_conflict_walker((*acexpr).elemexpr as *mut Node, ctx);
        (*ctx).case_var = save_case_var;
        return result;
    } else if IsA(node, T_JsonConstructorExpr) {
        let ctor: *mut JsonConstructorExpr = node as *mut JsonConstructorExpr;
        let save_case_var: *mut Var = (*ctx).case_var;
        let result: bool;

        if grouping_conflict_walker((*ctor).args as *mut Node, ctx) {
            return true;
        }
        if grouping_conflict_walker((*ctor).func as *mut Node, ctx) {
            return true;
        }

        /* The CaseTestExpr in coercion is the JSON result, not case_var. */
        (*ctx).case_var = null_mut();
        result = grouping_conflict_walker((*ctor).coercion as *mut Node, ctx);
        (*ctx).case_var = save_case_var;
        return result;
    } else if IsA(node, T_CaseExpr) && !(*(node as *mut CaseExpr)).arg.is_null() {
        let cexpr: *mut CaseExpr = node as *mut CaseExpr;
        let mut arg: *mut Node = (*cexpr).arg as *mut Node;
        let save_case_var: *mut Var = (*ctx).case_var;
        let mut result: bool = false;

        /* Look through RelabelType to find a direct Var arg. */
        while !arg.is_null() && IsA(arg, T_RelabelType) {
            arg = (*(arg as *mut RelabelType)).arg as *mut Node;
        }

        /*
         * A Var arg needs no walk of its own: each WHEN condition refers to
         * it through a CaseTestExpr, which is resolved to the Var and checked
         * as the WHEN uses it.  Any other arg is a non-operand reference in
         * its own right: walk it once here and ignore its CaseTestExprs.
         */
        if !arg.is_null() && IsA(arg, T_Var) {
            (*ctx).case_var = arg as *mut Var;
        } else {
            if grouping_conflict_walker(arg, ctx) {
                return true;
            }
            (*ctx).case_var = null_mut();
        }
        foreach_node!(CaseWhen, T_CaseWhen, cw, cw__state, (*cexpr).args, {
            if grouping_conflict_walker((*cw).expr as *mut Node, ctx) {
                result = true;
                break;
            }
        });
        (*ctx).case_var = save_case_var;
        if result {
            return true;
        }

        /* The results and the default result contain no CaseTestExpr. */
        foreach_node!(CaseWhen, T_CaseWhen, cw, cw__state, (*cexpr).args, {
            if grouping_conflict_walker((*cw).result as *mut Node, ctx) {
                return true;
            }
        });
        return grouping_conflict_walker((*cexpr).defresult as *mut Node, ctx);
    }

    expression_tree_walker(node, grouping_conflict_walker, ctx)
}

/*
 * grouping_check_operands
 *		Check every argument of a comparison node as a direct operand of the
 *		comparison's operator 'opno' and collation 'inputcollid'.
 */
unsafe fn grouping_check_operands(
    opno: Oid,
    inputcollid: Oid,
    args: *mut List,
    ctx: *mut grouping_walker_ctx,
) -> bool {
    let mut lc: *mut ListCell;

    foreach!(lc, args, {
        if grouping_check_operand(*lfirst(lc) as *mut Node, opno, inputcollid, ctx) {
            return true;
        }
    });
    false
}

/*
 * grouping_check_operand
 *		Handle one operand 'arg' of a comparison with operator 'opno' and
 *		collation 'inputcollid'.
 *
 * If 'arg' is a grouping column (after looking through RelabelType, or through
 * a CaseTestExpr to the Var it stands for), verify that comparison's operator
 * has equality semantics compatible with the grouping eqop and, for a
 * nondeterministic collation, that it uses the same collation; such a direct
 * operand is then fully handled and is not recursed into.  Any other operand
 * is walked normally, so a grouping column buried inside it is seen as a
 * non-operand reference.
 */
unsafe fn grouping_check_operand(
    arg: *mut Node,
    opno: Oid,
    inputcollid: Oid,
    ctx: *mut grouping_walker_ctx,
) -> bool {
    let mut node: *mut Node = arg;

    while !node.is_null() && IsA(node, T_RelabelType) {
        node = (*(node as *mut RelabelType)).arg as *mut Node;
    }

    if !node.is_null() && IsA(node, T_CaseTestExpr) {
        node = (*ctx).case_var as *mut Node;
    }

    if !node.is_null() && IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;
        let grouping_eqop: Oid = (*ctx).get_eqop.unwrap_unchecked()(var, (*ctx).cb_context);

        if OidIsValid(grouping_eqop) {
            /* incompatible equality semantics */
            if !equality_ops_are_compatible(opno, grouping_eqop) {
                return true;
            }
            /* nondeterministic collation compared under a different collation */
            if OidIsValid((*var).varcollid)
                && !get_collation_isdeterministic((*var).varcollid)
                && inputcollid != (*var).varcollid
            {
                return true;
            }
        }
        return false; /* direct operand handled; do not recurse */
    }

    grouping_conflict_walker(arg, ctx)
}

/*
 * Build ScalarArrayOpExpr on top of 'exprs.' 'haveNonConst' indicates
 * whether at least one of the expressions is not Const.  When it's false,
 * the array constant is built directly; otherwise, we have to build a child
 * ArrayExpr. The 'exprs' list gets freed if not directly used in the output
 * expression tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_SAOP_expr(
    oper: Oid,
    leftexpr: *mut Node,
    coltype: Oid,
    arraycollid: Oid,
    inputcollid: Oid,
    exprs: *mut List,
    haveNonConst: bool,
) -> *mut ScalarArrayOpExpr {
    #[allow(unused_assignments)] /* the C's initializer is never read */
    let mut arrayNode: *mut Node = null_mut();
    #[allow(unused_assignments)] /* the C's initializer is never read */
    let mut saopexpr: *mut ScalarArrayOpExpr = null_mut();
    let arraytype: Oid = get_array_type(coltype);

    if !OidIsValid(arraytype) {
        return null_mut();
    }

    /*
     * Assemble an array from the list of constants.  It seems more profitable
     * to build a const array.  But in the presence of other nodes, we don't
     * have a specific value here and must employ an ArrayExpr instead.
     */
    if haveNonConst {
        let arrayExpr: *mut ArrayExpr = makeNode::<ArrayExpr>(T_ArrayExpr);

        /* array_collid will be set by parse_collate.c */
        (*arrayExpr).element_typeid = coltype;
        (*arrayExpr).array_typeid = arraytype;
        (*arrayExpr).multidims = false;
        (*arrayExpr).elements = exprs;
        (*arrayExpr).location = -1;

        arrayNode = arrayExpr as *mut Node;
    } else {
        let mut typlen: int16 = 0;
        let mut typbyval: bool = false;
        let mut typalign: c_char = 0;
        let elems: *mut Datum;
        let nulls: *mut bool;
        let mut i: c_int = 0;
        let arrayConst: *mut ArrayType;
        let mut dims: [c_int; 1] = [list_length(exprs)];
        let mut lbs: [c_int; 1] = [1];

        get_typlenbyvalalign(
            coltype,
            &raw mut typlen,
            &raw mut typbyval,
            &raw mut typalign,
        );

        elems = palloc_array::<Datum>(list_length(exprs) as Size);
        nulls = palloc_array::<bool>(list_length(exprs) as Size);
        foreach_node!(Const, T_Const, value, value__state, exprs, {
            /* elems[i] = ...; nulls[i++] = ...; i is below the list's length */
            *elems.offset(i as isize) = (*value).constvalue;
            *nulls.offset(i as isize) = (*value).constisnull;
            i += 1;
        });

        arrayConst = construct_md_array(
            elems,
            nulls,
            1,
            dims.as_mut_ptr(),
            lbs.as_mut_ptr(),
            coltype,
            typlen as c_int,
            typbyval,
            typalign,
        );
        arrayNode = makeConst(
            arraytype,
            -1,
            arraycollid,
            -1,
            PointerGetDatum(arrayConst),
            false,
            false,
        ) as *mut Node;

        pfree(elems as *mut c_void);
        pfree(nulls as *mut c_void);
        list_free(exprs);
    }

    /* Build the SAOP expression node */
    saopexpr = makeNode::<ScalarArrayOpExpr>(T_ScalarArrayOpExpr);
    (*saopexpr).opno = oper;
    (*saopexpr).opfuncid = get_opcode(oper);
    (*saopexpr).hashfuncid = InvalidOid;
    (*saopexpr).negfuncid = InvalidOid;
    (*saopexpr).useOr = true;
    (*saopexpr).inputcollid = inputcollid;
    (*saopexpr).args = list_make2(leftexpr, arrayNode);
    (*saopexpr).location = -1;

    saopexpr
}
