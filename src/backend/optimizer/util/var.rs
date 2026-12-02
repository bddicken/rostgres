/*-------------------------------------------------------------------------
 *
 * var.rs
 *	  Var node manipulation routines
 *
 * Note: for most purposes, PlaceHolderVar is considered a Var too,
 * even if its contained expression is variable-free.  Also, CurrentOfExpr
 * is treated as a Var for purposes of determining whether an expression
 * contains variables.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/var.rs
 *
 * Ported from var.c.
 *
 * Port notes.
 *
 * The walkers and mutators are passed to the node-walking functions
 * through C function pointers, so they have the C ABI; their context
 * parameter keeps the type the C declares for it, which the twins of the
 * walker macros accept as their generic parameter.
 *
 * varlevelsup, phlevelsup, agglevelsup and phid are Index (unsigned int)
 * while the context's counters are int: the C compares those in unsigned
 * int (the usual arithmetic conversions), and the port writes the
 * conversion of the int operand out.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(pull_varnos(_, _));
pg_check_decl!(pull_varnos_of_level(_, _, _));
pg_check_decl!(pull_varattnos(_, _, _));
pg_check_decl!(pull_vars_of_level(_, _));
pg_check_decl!(contain_var_clause(_));
pg_check_decl!(contain_vars_of_level(_, _));
pg_check_decl!(contain_vars_returning_old_or_new(_));
pg_check_decl!(contain_var_or_representative(_));
pg_check_decl!(locate_var_of_level(_, _));
pg_check_decl!(pull_var_clause(_, _));
pg_check_decl!(flatten_join_alias_vars(_, _, _));
pg_check_decl!(flatten_join_alias_for_parser(_, _, _));
pg_check_decl!(flatten_group_exprs(_, _, _));

#[repr(C)]
struct pull_varnos_context {
    varnos: Relids,
    root: *mut PlannerInfo,
    sublevels_up: c_int,
}

#[repr(C)]
struct pull_varattnos_context {
    varattnos: *mut Bitmapset,
    varno: Index,
}

#[repr(C)]
struct pull_vars_context {
    vars: *mut List,
    sublevels_up: c_int,
}

#[repr(C)]
struct locate_var_of_level_context {
    var_location: c_int,
    sublevels_up: c_int,
}

#[repr(C)]
struct pull_var_clause_context {
    varlist: *mut List,
    flags: c_int,
}

#[repr(C)]
struct flatten_join_alias_vars_context {
    root: *mut PlannerInfo, /* could be NULL! */
    query: *mut Query,      /* outer Query */
    sublevels_up: c_int,
    possible_sublink: bool, /* could aliases include a SubLink? */
    inserted_sublink: bool, /* have we inserted a SubLink? */
}

/* sizes and offsets of the context structs, as the C compiler lays them out */
const _: () = {
    assert!(size_of::<pull_varnos_context>() == 24);
    assert!(offset_of!(pull_varnos_context, varnos) == 0);
    assert!(offset_of!(pull_varnos_context, root) == 8);
    assert!(offset_of!(pull_varnos_context, sublevels_up) == 16);
    assert!(size_of::<pull_varattnos_context>() == 16);
    assert!(offset_of!(pull_varattnos_context, varattnos) == 0);
    assert!(offset_of!(pull_varattnos_context, varno) == 8);
    assert!(size_of::<pull_vars_context>() == 16);
    assert!(offset_of!(pull_vars_context, vars) == 0);
    assert!(offset_of!(pull_vars_context, sublevels_up) == 8);
    assert!(size_of::<locate_var_of_level_context>() == 8);
    assert!(offset_of!(locate_var_of_level_context, var_location) == 0);
    assert!(offset_of!(locate_var_of_level_context, sublevels_up) == 4);
    assert!(size_of::<pull_var_clause_context>() == 16);
    assert!(offset_of!(pull_var_clause_context, varlist) == 0);
    assert!(offset_of!(pull_var_clause_context, flags) == 8);
    assert!(size_of::<flatten_join_alias_vars_context>() == 24);
    assert!(offset_of!(flatten_join_alias_vars_context, root) == 0);
    assert!(offset_of!(flatten_join_alias_vars_context, query) == 8);
    assert!(offset_of!(flatten_join_alias_vars_context, sublevels_up) == 16);
    assert!(offset_of!(flatten_join_alias_vars_context, possible_sublink) == 20);
    assert!(offset_of!(flatten_join_alias_vars_context, inserted_sublink) == 21);
};

/*
 * pull_varnos
 *		Create a set of all the distinct varnos present in a parsetree.
 *		Only varnos that reference level-zero rtable entries are considered.
 *
 * The result includes outer-join relids mentioned in Var.varnullingrels and
 * PlaceHolderVar.phnullingrels fields in the parsetree.
 *
 * "root" can be passed as NULL if it is not necessary to process
 * PlaceHolderVars.
 *
 * NOTE: this is used on not-yet-planned expressions.  It may therefore find
 * bare SubLinks, and if so it needs to recurse into them to look for uplevel
 * references to the desired rtable level!	But when we find a completed
 * SubPlan, we only need to look at the parameters passed to the subplan.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pull_varnos(root: *mut PlannerInfo, node: *mut Node) -> Relids {
    /* uninitialized in the C */
    let mut context: pull_varnos_context = core::mem::zeroed();

    context.varnos = null_mut();
    context.root = root;
    context.sublevels_up = 0;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    query_or_expression_tree_walker(node, pull_varnos_walker, &raw mut context, 0);

    context.varnos
}

/*
 * pull_varnos_of_level
 *		Create a set of all the distinct varnos present in a parsetree.
 *		Only Vars of the specified level are considered.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pull_varnos_of_level(
    root: *mut PlannerInfo,
    node: *mut Node,
    levelsup: c_int,
) -> Relids {
    /* uninitialized in the C */
    let mut context: pull_varnos_context = core::mem::zeroed();

    context.varnos = null_mut();
    context.root = root;
    context.sublevels_up = levelsup;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    query_or_expression_tree_walker(node, pull_varnos_walker, &raw mut context, 0);

    context.varnos
}

unsafe extern "C" fn pull_varnos_walker(
    node: *mut Node,
    context: *mut pull_varnos_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == (*context).sublevels_up as Index {
            (*context).varnos = bms_add_member((*context).varnos, (*var).varno);
            (*context).varnos = bms_add_members((*context).varnos, (*var).varnullingrels);
        }
        return false;
    }
    if IsA(node, T_CurrentOfExpr) {
        let cexpr: *mut CurrentOfExpr = node as *mut CurrentOfExpr;

        if (*context).sublevels_up == 0 {
            (*context).varnos = bms_add_member((*context).varnos, (*cexpr).cvarno as c_int);
        }
        return false;
    }
    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        /*
         * If a PlaceHolderVar is not of the target query level, ignore it,
         * instead recursing into its expression to see if it contains any
         * vars that are of the target level.  We'll also do that when the
         * caller doesn't pass a "root" pointer.  (We probably shouldn't see
         * PlaceHolderVars at all in such cases, but if we do, this is a
         * reasonable behavior.)
         */
        if (*phv).phlevelsup == (*context).sublevels_up as Index && !(*context).root.is_null() {
            /*
             * Ideally, the PHV's contribution to context->varnos is its
             * ph_eval_at set.  However, this code can be invoked before
             * that's been computed.  If we cannot find a PlaceHolderInfo,
             * fall back to the conservative assumption that the PHV will be
             * evaluated at its syntactic level (phv->phrels).
             *
             * Another problem is that a PlaceHolderVar can appear in quals or
             * tlists that have been translated for use in a child appendrel.
             * Typically such a PHV is a parameter expression sourced by some
             * other relation, so that the translation from parent appendrel
             * to child doesn't change its phrels, and we should still take
             * ph_eval_at at face value.  But in corner cases, the PHV's
             * original phrels can include the parent appendrel itself, in
             * which case the translated PHV will have the child appendrel in
             * phrels, and we must translate ph_eval_at to match.
             */
            let mut phinfo: *mut PlaceHolderInfo = null_mut();

            if (*phv).phlevelsup == 0 {
                if (*phv).phid < (*(*context).root).placeholder_array_size as Index {
                    phinfo = *(*(*context).root)
                        .placeholder_array
                        .offset((*phv).phid as isize);
                }
            }
            if phinfo.is_null() {
                /* No PlaceHolderInfo yet, use phrels */
                (*context).varnos = bms_add_members((*context).varnos, (*phv).phrels);
            } else if bms_equal((*phv).phrels, (*(*phinfo).ph_var).phrels) {
                /* Normal case: use ph_eval_at */
                (*context).varnos = bms_add_members((*context).varnos, (*phinfo).ph_eval_at);
            } else {
                /* Translated PlaceHolderVar: translate ph_eval_at to match */
                let mut newevalat: Relids;
                let mut delta: Relids;

                /* remove what was removed from phv->phrels ... */
                delta = bms_difference((*(*phinfo).ph_var).phrels, (*phv).phrels);
                newevalat = bms_difference((*phinfo).ph_eval_at, delta);
                /* ... then if that was in fact part of ph_eval_at ... */
                if !bms_equal(newevalat, (*phinfo).ph_eval_at) {
                    /* ... add what was added */
                    delta = bms_difference((*phv).phrels, (*(*phinfo).ph_var).phrels);
                    newevalat = bms_join(newevalat, delta);
                }
                (*context).varnos = bms_join((*context).varnos, newevalat);
            }

            /*
             * In all three cases, include phnullingrels in the result.  We
             * don't worry about possibly needing to translate it, because
             * appendrels only translate varnos of baserels, not outer joins.
             */
            (*context).varnos = bms_add_members((*context).varnos, (*phv).phnullingrels);
            return false; /* don't recurse into expression */
        }
    } else if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, pull_varnos_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, pull_varnos_walker, context)
}

/*
 * pull_varattnos
 *		Find all the distinct attribute numbers present in an expression tree,
 *		and add them to the initial contents of *varattnos.
 *		Only Vars of the given varno and rtable level zero are considered.
 *
 * Attribute numbers are offset by FirstLowInvalidHeapAttributeNumber so that
 * we can include system attributes (e.g., OID) in the bitmap representation.
 *
 * Currently, this does not support unplanned subqueries; that is not needed
 * for current uses.  It will handle already-planned SubPlan nodes, though,
 * looking into only the "testexpr" and the "args" list.  (The subplan cannot
 * contain any other references to Vars of the current level.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pull_varattnos(
    node: *mut Node,
    varno: Index,
    varattnos: *mut *mut Bitmapset,
) {
    /* uninitialized in the C */
    let mut context: pull_varattnos_context = core::mem::zeroed();

    context.varattnos = *varattnos;
    context.varno = varno;

    let _ = pull_varattnos_walker(node, &raw mut context);

    *varattnos = context.varattnos;
}

unsafe extern "C" fn pull_varattnos_walker(
    node: *mut Node,
    context: *mut pull_varattnos_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varno as Index == (*context).varno && (*var).varlevelsup == 0 {
            (*context).varattnos = bms_add_member(
                (*context).varattnos,
                (*var).varattno as c_int - FirstLowInvalidHeapAttributeNumber,
            );
        }
        return false;
    }

    /* Should not find an unplanned subquery */
    Assert!(!IsA(node, T_Query));

    expression_tree_walker(node, pull_varattnos_walker, context)
}

/*
 * pull_vars_of_level
 *		Create a list of all Vars (and PlaceHolderVars) referencing the
 *		specified query level in the given parsetree.
 *
 * Caution: the Vars are not copied, only linked into the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pull_vars_of_level(node: *mut Node, levelsup: c_int) -> *mut List {
    /* uninitialized in the C */
    let mut context: pull_vars_context = core::mem::zeroed();

    context.vars = NIL;
    context.sublevels_up = levelsup;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    query_or_expression_tree_walker(node, pull_vars_walker, &raw mut context, 0);

    context.vars
}

unsafe extern "C" fn pull_vars_walker(node: *mut Node, context: *mut pull_vars_context) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == (*context).sublevels_up as Index {
            (*context).vars = lappend((*context).vars, var as *mut c_void);
        }
        return false;
    }
    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        if (*phv).phlevelsup == (*context).sublevels_up as Index {
            (*context).vars = lappend((*context).vars, phv as *mut c_void);
        }
        /* we don't want to look into the contained expression */
        return false;
    }
    if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, pull_vars_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, pull_vars_walker, context)
}

/*
 * contain_var_clause
 *	  Recursively scan a clause to discover whether it contains any Var nodes
 *	  (of the current query level).
 *
 *	  Returns true if any varnode found.
 *
 * Does not examine subqueries, therefore must only be used after reduction
 * of sublinks to subplans!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_var_clause(node: *mut Node) -> bool {
    contain_var_clause_walker(node, null_mut())
}

unsafe extern "C" fn contain_var_clause_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        if (*(node as *mut Var)).varlevelsup == 0 {
            return true; /* abort the tree traversal and return true */
        }
        return false;
    }
    if IsA(node, T_CurrentOfExpr) {
        return true;
    }
    if IsA(node, T_PlaceHolderVar) {
        if (*(node as *mut PlaceHolderVar)).phlevelsup == 0 {
            return true; /* abort the tree traversal and return true */
        }
        /* else fall through to check the contained expr */
    }
    expression_tree_walker(node, contain_var_clause_walker, context)
}

/*
 * contain_vars_of_level
 *	  Recursively scan a clause to discover whether it contains any Var nodes
 *	  of the specified query level.
 *
 *	  Returns true if any such Var found.
 *
 * Will recurse into sublinks.  Also, may be invoked directly on a Query.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_vars_of_level(node: *mut Node, levelsup: c_int) -> bool {
    let mut sublevels_up: c_int = levelsup;

    query_or_expression_tree_walker(node, contain_vars_of_level_walker, &raw mut sublevels_up, 0)
}

unsafe extern "C" fn contain_vars_of_level_walker(
    node: *mut Node,
    sublevels_up: *mut c_int,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        if (*(node as *mut Var)).varlevelsup == *sublevels_up as Index {
            return true; /* abort tree traversal and return true */
        }
        return false;
    }
    if IsA(node, T_CurrentOfExpr) {
        if *sublevels_up == 0 {
            return true;
        }
        return false;
    }
    if IsA(node, T_PlaceHolderVar) {
        if (*(node as *mut PlaceHolderVar)).phlevelsup == *sublevels_up as Index {
            return true; /* abort the tree traversal and return true */
        }
        /* else fall through to check the contained expr */
    }
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        *sublevels_up += 1;
        result = query_tree_walker(
            node as *mut Query,
            contain_vars_of_level_walker,
            sublevels_up,
            0,
        );
        *sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, contain_vars_of_level_walker, sublevels_up)
}

/*
 * contain_vars_returning_old_or_new
 *	  Recursively scan a clause to discover whether it contains any Var nodes
 *	  (of the current query level) whose varreturningtype is VAR_RETURNING_OLD
 *	  or VAR_RETURNING_NEW.
 *
 *	  Returns true if any found.
 *
 * Any ReturningExprs are also detected --- if an OLD/NEW Var was rewritten,
 * we still regard this as a clause that returns OLD/NEW values.
 *
 * Does not examine subqueries, therefore must only be used after reduction
 * of sublinks to subplans!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_vars_returning_old_or_new(node: *mut Node) -> bool {
    contain_vars_returning_old_or_new_walker(node, null_mut())
}

unsafe extern "C" fn contain_vars_returning_old_or_new_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        if (*(node as *mut Var)).varlevelsup == 0
            && (*(node as *mut Var)).varreturningtype != VAR_RETURNING_DEFAULT
        {
            return true; /* abort the tree traversal and return true */
        }
        return false;
    }
    if IsA(node, T_ReturningExpr) {
        if (*(node as *mut ReturningExpr)).retlevelsup == 0 {
            return true; /* abort the tree traversal and return true */
        }
        return false;
    }
    expression_tree_walker(node, contain_vars_returning_old_or_new_walker, context)
}

/*
 * contain_var_or_representative
 *	  Recursively scan a clause to discover whether it contains any Var nodes
 *	  (of the current query level), or CaseTestExpr or Param nodes.
 *
 *	  Returns true if any such node found.
 *
 * This is like contain_var_clause, but additionally returns true if we find
 * a node that might represent the value of a Var from elsewhere in the query.
 * We don't inquire into whether it actually does represent one; this is used
 * for leakproofness checks in which it's better to report false positives
 * than false negatives.
 *
 * You might think this needs to return true for upper-level Vars too,
 * but at least in current usage it's better to match contain_var_clause.
 * The caller is considering whether to push the clause below an RLS qual, so
 * we need only restrict access to Vars of the relation with the RLS policy.
 *
 * Does not examine subqueries, therefore must only be used after reduction
 * of sublinks to subplans!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_var_or_representative(node: *mut Node) -> bool {
    contain_var_or_representative_walker(node, null_mut())
}

#[allow(clippy::needless_bool)] /* as the C has it */
unsafe extern "C" fn contain_var_or_representative_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    /* This part must match contain_var_clause ... */
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        if (*(node as *mut Var)).varlevelsup == 0 {
            return true; /* abort the tree traversal and return true */
        }
        return false;
    }
    if IsA(node, T_CurrentOfExpr) {
        return true;
    }
    if IsA(node, T_PlaceHolderVar) {
        if (*(node as *mut PlaceHolderVar)).phlevelsup == 0 {
            return true; /* abort the tree traversal and return true */
        }
        /* else fall through to check the contained expr */
    }
    /* ... and here's the additional part */
    if IsA(node, T_CaseTestExpr) {
        return true;
    }
    if IsA(node, T_Param) {
        /* We don't consider PARAM_EXTERN Params dangerous for this purpose */
        if (*(node as *mut Param)).paramkind == PARAM_EXTERN {
            return false;
        } else {
            return true;
        }
    }
    expression_tree_walker(node, contain_var_or_representative_walker, context)
}

/*
 * locate_var_of_level
 *	  Find the parse location of any Var of the specified query level.
 *
 * Returns -1 if no such Var is in the querytree, or if they all have
 * unknown parse location.  (The former case is probably caller error,
 * but we don't bother to distinguish it from the latter case.)
 *
 * Will recurse into sublinks.  Also, may be invoked directly on a Query.
 *
 * Note: it might seem appropriate to merge this functionality into
 * contain_vars_of_level, but that would complicate that function's API.
 * Currently, the only uses of this function are for error reporting,
 * and so shaving cycles probably isn't very important.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn locate_var_of_level(node: *mut Node, levelsup: c_int) -> c_int {
    /* uninitialized in the C */
    let mut context: locate_var_of_level_context = core::mem::zeroed();

    context.var_location = -1; /* in case we find nothing */
    context.sublevels_up = levelsup;

    let _ = query_or_expression_tree_walker(node, locate_var_of_level_walker, &raw mut context, 0);

    context.var_location
}

unsafe extern "C" fn locate_var_of_level_walker(
    node: *mut Node,
    context: *mut locate_var_of_level_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == (*context).sublevels_up as Index && (*var).location >= 0 {
            (*context).var_location = (*var).location;
            return true; /* abort tree traversal and return true */
        }
        return false;
    }
    if IsA(node, T_CurrentOfExpr) {
        /* since CurrentOfExpr doesn't carry location, nothing we can do */
        return false;
    }
    /* No extra code needed for PlaceHolderVar; just look in contained expr */
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, locate_var_of_level_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, locate_var_of_level_walker, context)
}

/*
 * pull_var_clause
 *	  Recursively pulls all Var nodes from an expression clause.
 *
 *	  Aggrefs are handled according to these bits in 'flags':
 *		PVC_INCLUDE_AGGREGATES		include Aggrefs in output list
 *		PVC_RECURSE_AGGREGATES		recurse into Aggref arguments
 *		neither flag				throw error if Aggref found
 *	  Vars within an Aggref's expression are included in the result only
 *	  when PVC_RECURSE_AGGREGATES is specified.
 *
 *	  WindowFuncs are handled according to these bits in 'flags':
 *		PVC_INCLUDE_WINDOWFUNCS		include WindowFuncs in output list
 *		PVC_RECURSE_WINDOWFUNCS		recurse into WindowFunc arguments
 *		neither flag				throw error if WindowFunc found
 *	  Vars within a WindowFunc's expression are included in the result only
 *	  when PVC_RECURSE_WINDOWFUNCS is specified.
 *
 *	  PlaceHolderVars are handled according to these bits in 'flags':
 *		PVC_INCLUDE_PLACEHOLDERS	include PlaceHolderVars in output list
 *		PVC_RECURSE_PLACEHOLDERS	recurse into PlaceHolderVar arguments
 *		neither flag				throw error if PlaceHolderVar found
 *	  Vars within a PHV's expression are included in the result only
 *	  when PVC_RECURSE_PLACEHOLDERS is specified.
 *
 *	  GroupingFuncs are treated exactly like Aggrefs, and so do not need
 *	  their own flag bits.
 *
 *	  CurrentOfExpr nodes are ignored in all cases.
 *
 *	  Upper-level vars (with varlevelsup > 0) should not be seen here,
 *	  likewise for upper-level Aggrefs and PlaceHolderVars.
 *
 *	  Returns list of nodes found.  Note the nodes themselves are not
 *	  copied, only referenced.
 *
 * Does not examine subqueries, therefore must only be used after reduction
 * of sublinks to subplans!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pull_var_clause(node: *mut Node, flags: c_int) -> *mut List {
    /* uninitialized in the C */
    let mut context: pull_var_clause_context = core::mem::zeroed();

    /* Assert that caller has not specified inconsistent flags */
    Assert!(
        (flags & (PVC_INCLUDE_AGGREGATES | PVC_RECURSE_AGGREGATES))
            != (PVC_INCLUDE_AGGREGATES | PVC_RECURSE_AGGREGATES)
    );
    Assert!(
        (flags & (PVC_INCLUDE_WINDOWFUNCS | PVC_RECURSE_WINDOWFUNCS))
            != (PVC_INCLUDE_WINDOWFUNCS | PVC_RECURSE_WINDOWFUNCS)
    );
    Assert!(
        (flags & (PVC_INCLUDE_PLACEHOLDERS | PVC_RECURSE_PLACEHOLDERS))
            != (PVC_INCLUDE_PLACEHOLDERS | PVC_RECURSE_PLACEHOLDERS)
    );

    context.varlist = NIL;
    context.flags = flags;

    pull_var_clause_walker(node, &raw mut context);
    context.varlist
}

unsafe extern "C" fn pull_var_clause_walker(
    node: *mut Node,
    context: *mut pull_var_clause_context,
) -> bool {
    pg_func!(pull_var_clause_walker);

    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        if (*(node as *mut Var)).varlevelsup != 0 {
            elog!(ERROR, "Upper-level Var found where not expected");
        }
        (*context).varlist = lappend((*context).varlist, node as *mut c_void);
        return false;
    } else if IsA(node, T_Aggref) {
        if (*(node as *mut Aggref)).agglevelsup != 0 {
            elog!(ERROR, "Upper-level Aggref found where not expected");
        }
        if ((*context).flags & PVC_INCLUDE_AGGREGATES) != 0 {
            (*context).varlist = lappend((*context).varlist, node as *mut c_void);
            /* we do NOT descend into the contained expression */
            return false;
        } else if ((*context).flags & PVC_RECURSE_AGGREGATES) != 0 {
            /* fall through to recurse into the aggregate's arguments */
        } else {
            elog!(ERROR, "Aggref found where not expected");
        }
    } else if IsA(node, T_GroupingFunc) {
        if (*(node as *mut GroupingFunc)).agglevelsup != 0 {
            elog!(ERROR, "Upper-level GROUPING found where not expected");
        }
        if ((*context).flags & PVC_INCLUDE_AGGREGATES) != 0 {
            (*context).varlist = lappend((*context).varlist, node as *mut c_void);
            /* we do NOT descend into the contained expression */
            return false;
        } else if ((*context).flags & PVC_RECURSE_AGGREGATES) != 0 {
            /* fall through to recurse into the GroupingFunc's arguments */
        } else {
            elog!(ERROR, "GROUPING found where not expected");
        }
    } else if IsA(node, T_WindowFunc) {
        /* WindowFuncs have no levelsup field to check ... */
        if ((*context).flags & PVC_INCLUDE_WINDOWFUNCS) != 0 {
            (*context).varlist = lappend((*context).varlist, node as *mut c_void);
            /* we do NOT descend into the contained expressions */
            return false;
        } else if ((*context).flags & PVC_RECURSE_WINDOWFUNCS) != 0 {
            /* fall through to recurse into the windowfunc's arguments */
        } else {
            elog!(ERROR, "WindowFunc found where not expected");
        }
    } else if IsA(node, T_PlaceHolderVar) {
        if (*(node as *mut PlaceHolderVar)).phlevelsup != 0 {
            elog!(ERROR, "Upper-level PlaceHolderVar found where not expected");
        }
        if ((*context).flags & PVC_INCLUDE_PLACEHOLDERS) != 0 {
            (*context).varlist = lappend((*context).varlist, node as *mut c_void);
            /* we do NOT descend into the contained expression */
            return false;
        } else if ((*context).flags & PVC_RECURSE_PLACEHOLDERS) != 0 {
            /* fall through to recurse into the placeholder's expression */
        } else {
            elog!(ERROR, "PlaceHolderVar found where not expected");
        }
    }
    expression_tree_walker(node, pull_var_clause_walker, context)
}

/*
 * flatten_join_alias_vars
 *	  Replace Vars that reference JOIN outputs with references to the original
 *	  relation variables instead.  This allows quals involving such vars to be
 *	  pushed down.  Whole-row Vars that reference JOIN relations are expanded
 *	  into RowExpr constructs that name the individual output Vars.  This
 *	  is necessary since we will not scan the JOIN as a base relation, which
 *	  is the only way that the executor can directly handle whole-row Vars.
 *
 * This also adjusts relid sets found in some expression node types to
 * substitute the contained base+OJ rels for any join relid.
 *
 * If a JOIN contains sub-selects that have been flattened, its join alias
 * entries might now be arbitrary expressions, not just Vars.  This affects
 * this function in two important ways.  First, we might find ourselves
 * inserting SubLink expressions into subqueries, and we must make sure that
 * their Query.hasSubLinks fields get set to true if so.  If there are any
 * SubLinks in the join alias lists, the outer Query should already have
 * hasSubLinks = true, so this is only relevant to un-flattened subqueries.
 * Second, we have to preserve any varnullingrels info attached to the
 * alias Vars we're replacing.  If the replacement expression is a Var or
 * PlaceHolderVar or constructed from those, we can just add the
 * varnullingrels bits to the existing nullingrels field(s); otherwise
 * we have to add a PlaceHolderVar wrapper.
 *
 * If root is NULL, nulled whole-row JOIN Vars are left unexpanded, so the
 * result must be flattened again with a root before it can be executed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flatten_join_alias_vars(
    root: *mut PlannerInfo,
    query: *mut Query,
    node: *mut Node,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: flatten_join_alias_vars_context = core::mem::zeroed();

    /*
     * We do not expect this to be applied to the whole Query, only to
     * expressions or LATERAL subqueries.  Hence, if the top node is a Query,
     * it's okay to immediately increment sublevels_up.
     */
    Assert!(node != query as *mut Node);
    /* add_nullingrels_if_needed relies on this */
    Assert!(root.is_null() || query == (*root).parse);

    context.root = root;
    context.query = query;
    context.sublevels_up = 0;
    /* flag whether join aliases could possibly contain SubLinks */
    context.possible_sublink = (*query).hasSubLinks;
    /* if hasSubLinks is already true, no need to work hard */
    context.inserted_sublink = (*query).hasSubLinks;

    flatten_join_alias_vars_mutator(node, &raw mut context)
}

/*
 * flatten_join_alias_for_parser
 *
 * This variant of flatten_join_alias_vars is used by the parser, to expand
 * join alias Vars before checking GROUP BY validity.  In that case we lack
 * a root structure.  Fortunately, we'd only need the root for making
 * PlaceHolderVars.  We can avoid making PlaceHolderVars in the parser's
 * usage because it won't be dealing with arbitrary expressions: so long as
 * adjust_standard_join_alias_expression can handle everything the parser
 * would make as a join alias expression, we're OK.  (Nulled whole-row join
 * Vars are the exception; those are left unexpanded.)
 *
 * The "node" might be part of a sub-query of the Query whose join alias
 * Vars are to be expanded.  "sublevels_up" indicates how far below the
 * given query we are starting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flatten_join_alias_for_parser(
    query: *mut Query,
    node: *mut Node,
    sublevels_up: c_int,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: flatten_join_alias_vars_context = core::mem::zeroed();

    /*
     * We do not expect this to be applied to the whole Query, only to
     * expressions or LATERAL subqueries.  Hence, if the top node is a Query,
     * it's okay to immediately increment sublevels_up.
     */
    Assert!(node != query as *mut Node);

    context.root = null_mut();
    context.query = query;
    context.sublevels_up = sublevels_up;
    /* flag whether join aliases could possibly contain SubLinks */
    context.possible_sublink = (*query).hasSubLinks;
    /* if hasSubLinks is already true, no need to work hard */
    context.inserted_sublink = (*query).hasSubLinks;

    flatten_join_alias_vars_mutator(node, &raw mut context)
}

unsafe extern "C" fn flatten_join_alias_vars_mutator(
    node: *mut Node,
    context: *mut flatten_join_alias_vars_context,
) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;
        let rte: *mut RangeTblEntry;
        let mut newvar: *mut Node;

        /* No change unless Var belongs to a JOIN of the target level */
        if (*var).varlevelsup != (*context).sublevels_up as Index {
            return node; /* no need to copy, really */
        }
        rte = rt_fetch((*var).varno, (*(*context).query).rtable);
        if (*rte).rtekind != RTE_JOIN {
            return node;
        }
        if (*var).varattno as c_int == InvalidAttrNumber {
            /* Must expand whole-row reference */
            let rowexpr: *mut RowExpr;
            let mut fields: *mut List = NIL;
            let mut colnames: *mut List = NIL;
            let mut lv: *mut ListCell;
            let mut ln: *mut ListCell;

            /*
             * A nulled whole-row expansion needs a PlaceHolderVar, which we
             * can't make without a root; leave the Var unexpanded.
             */
            if (*context).root.is_null() && !(*var).varnullingrels.is_null() {
                return node;
            }

            Assert!(list_length((*rte).joinaliasvars) == list_length((*(*rte).eref).colnames));
            forboth!(lv, (*rte).joinaliasvars, ln, (*(*rte).eref).colnames, {
                newvar = *lfirst(lv) as *mut Node;
                /* Ignore dropped columns */
                if newvar.is_null() {
                    continue;
                }
                newvar = copyObject(newvar);

                /*
                 * If we are expanding an alias carried down from an upper
                 * query, must adjust its varlevelsup fields.
                 */
                if (*context).sublevels_up != 0 {
                    IncrementVarSublevelsUp(newvar, (*context).sublevels_up, 0);
                }
                /* Preserve original Var's location, if possible */
                if IsA(newvar, T_Var) {
                    (*(newvar as *mut Var)).location = (*var).location;
                }
                /* Recurse in case join input is itself a join */
                newvar = flatten_join_alias_vars_mutator(newvar, context);

                /* Detect if we are adding a sublink to query */
                if (*context).possible_sublink && !(*context).inserted_sublink {
                    (*context).inserted_sublink = checkExprHasSubLink(newvar);
                }

                fields = lappend(fields, newvar as *mut c_void);
                /* We need the names of non-dropped columns, too */
                colnames = lappend(
                    colnames,
                    copyObject(*lfirst(ln) as *mut Node) as *mut c_void,
                );
            });
            rowexpr = makeNode::<RowExpr>(T_RowExpr);
            (*rowexpr).args = fields;
            (*rowexpr).row_typeid = (*var).vartype;
            (*rowexpr).row_format = COERCE_IMPLICIT_CAST;
            /* vartype will always be RECORDOID, so we always need colnames */
            (*rowexpr).colnames = colnames;
            (*rowexpr).location = (*var).location;

            /* Lastly, add any varnullingrels to the replacement expression */
            return add_nullingrels_if_needed((*context).root, rowexpr as *mut Node, var);
        }

        /* Expand join alias reference */
        Assert!((*var).varattno > 0);
        newvar = list_nth((*rte).joinaliasvars, (*var).varattno as c_int - 1) as *mut Node;
        Assert!(!newvar.is_null());
        newvar = copyObject(newvar);

        /*
         * If we are expanding an alias carried down from an upper query, must
         * adjust its varlevelsup fields.
         */
        if (*context).sublevels_up != 0 {
            IncrementVarSublevelsUp(newvar, (*context).sublevels_up, 0);
        }

        /* Preserve original Var's location, if possible */
        if IsA(newvar, T_Var) {
            (*(newvar as *mut Var)).location = (*var).location;
        }

        /* Recurse in case join input is itself a join */
        newvar = flatten_join_alias_vars_mutator(newvar, context);

        /* Detect if we are adding a sublink to query */
        if (*context).possible_sublink && !(*context).inserted_sublink {
            (*context).inserted_sublink = checkExprHasSubLink(newvar);
        }

        /* Lastly, add any varnullingrels to the replacement expression */
        return add_nullingrels_if_needed((*context).root, newvar, var);
    }
    if IsA(node, T_PlaceHolderVar) {
        let mut phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        /*
         * A PHV above the target level can't contain join aliases of the
         * target level and has no relid sets of ours to fix, so return it
         * unchanged.
         */
        if (*phv).phlevelsup > (*context).sublevels_up as Index {
            return node; /* no need to copy, really */
        }

        /*
         * A pushed-down copy of a target-level PHV is preprocessed by
         * preprocess_subquery_phvs, which handles its target-level aliases
         * and may leave SubPlans in it; so don't recurse into it.  Any other
         * PHV may still hold target-level aliases, so recurse.
         */
        if (*phv).phlevelsup == (*context).sublevels_up as Index && (*context).sublevels_up > 0 {
            let newphv: *mut PlaceHolderVar = makeNode::<PlaceHolderVar>(T_PlaceHolderVar);

            memcpy(
                newphv as *mut c_void,
                phv as *const c_void,
                size_of::<PlaceHolderVar>() as _,
            );
            phv = newphv;
        } else {
            phv = expression_tree_mutator(node, flatten_join_alias_vars_mutator, context)
                as *mut PlaceHolderVar;
        }
        /* now fix PlaceHolderVar's relid sets */
        if (*phv).phlevelsup == (*context).sublevels_up as Index {
            (*phv).phrels = alias_relid_set((*context).query, (*phv).phrels);
            /* we *don't* change phnullingrels */
        }
        return phv as *mut Node;
    }

    if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        let newnode: *mut Query;
        let save_inserted_sublink: bool;

        (*context).sublevels_up += 1;
        save_inserted_sublink = (*context).inserted_sublink;
        (*context).inserted_sublink = (*(node as *mut Query)).hasSubLinks;
        newnode = query_tree_mutator(
            node as *mut Query,
            flatten_join_alias_vars_mutator,
            context,
            QTW_IGNORE_JOINALIASES,
        );
        (*newnode).hasSubLinks |= (*context).inserted_sublink;
        (*context).inserted_sublink = save_inserted_sublink;
        (*context).sublevels_up -= 1;
        return newnode as *mut Node;
    }
    /* Already-planned tree not supported */
    Assert!(!IsA(node, T_SubPlan));
    Assert!(!IsA(node, T_AlternativeSubPlan));
    /* Shouldn't need to handle these planner auxiliary nodes here */
    Assert!(!IsA(node, T_SpecialJoinInfo));
    Assert!(!IsA(node, T_PlaceHolderInfo));
    Assert!(!IsA(node, T_MinMaxAggInfo));

    expression_tree_mutator(node, flatten_join_alias_vars_mutator, context)
}

/*
 * flatten_group_exprs
 *	  Replace Vars that reference GROUP outputs with the underlying grouping
 *	  expressions.
 *
 * We have to preserve any varnullingrels info attached to the group Vars we're
 * replacing.  If the replacement expression is a Var or PlaceHolderVar or
 * constructed from those, we can just add the varnullingrels bits to the
 * existing nullingrels field(s); otherwise we have to add a PlaceHolderVar
 * wrapper.
 *
 * NOTE: root may be passed as NULL, which is why we have to pass the Query
 * separately.  We need the root itself only for preserving varnullingrels.
 * Callers can safely pass NULL if preserving varnullingrels is unnecessary for
 * their specific use case (e.g., deparsing source text, or scanning for
 * volatile functions), or if it is already guaranteed that the query cannot
 * contain grouping sets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flatten_group_exprs(
    root: *mut PlannerInfo,
    query: *mut Query,
    node: *mut Node,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: flatten_join_alias_vars_context = core::mem::zeroed();

    /*
     * We do not expect this to be applied to the whole Query, only to
     * expressions or LATERAL subqueries.  Hence, if the top node is a Query,
     * it's okay to immediately increment sublevels_up.
     */
    Assert!(node != query as *mut Node);

    context.root = root;
    context.query = query;
    context.sublevels_up = 0;
    /* flag whether grouping expressions could possibly contain SubLinks */
    context.possible_sublink = (*query).hasSubLinks;
    /* if hasSubLinks is already true, no need to work hard */
    context.inserted_sublink = (*query).hasSubLinks;

    flatten_group_exprs_mutator(node, &raw mut context)
}

unsafe extern "C" fn flatten_group_exprs_mutator(
    node: *mut Node,
    context: *mut flatten_join_alias_vars_context,
) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;
        let rte: *mut RangeTblEntry;
        let mut newvar: *mut Node;

        /* No change unless Var belongs to the GROUP of the target level */
        if (*var).varlevelsup != (*context).sublevels_up as Index {
            return node; /* no need to copy, really */
        }
        rte = rt_fetch((*var).varno, (*(*context).query).rtable);
        if (*rte).rtekind != RTE_GROUP {
            return node;
        }

        /* Expand group exprs reference */
        Assert!((*var).varattno > 0);
        newvar = list_nth((*rte).groupexprs, (*var).varattno as c_int - 1) as *mut Node;
        Assert!(!newvar.is_null());
        newvar = copyObject(newvar);

        /*
         * If we are expanding an expr carried down from an upper query, must
         * adjust its varlevelsup fields.
         */
        if (*context).sublevels_up != 0 {
            IncrementVarSublevelsUp(newvar, (*context).sublevels_up, 0);
        }

        /* Preserve original Var's location, if possible */
        if IsA(newvar, T_Var) {
            (*(newvar as *mut Var)).location = (*var).location;
        }

        /* Detect if we are adding a sublink to query */
        if (*context).possible_sublink && !(*context).inserted_sublink {
            (*context).inserted_sublink = checkExprHasSubLink(newvar);
        }

        /* Lastly, add any varnullingrels to the replacement expression */
        return mark_nullable_by_grouping((*context).root, newvar, var);
    }

    if IsA(node, T_Aggref) {
        let mut agg: *mut Aggref = node as *mut Aggref;

        if (*agg).agglevelsup as c_int == (*context).sublevels_up {
            /*
             * If we find an aggregate call of the original level, do not
             * recurse into its normal arguments, ORDER BY arguments, or
             * filter; there are no grouped vars there.  But we should check
             * direct arguments as though they weren't in an aggregate.
             */
            agg = copyObject(agg);
            (*agg).aggdirectargs =
                flatten_group_exprs_mutator((*agg).aggdirectargs as *mut Node, context)
                    as *mut List;

            return agg as *mut Node;
        }

        /*
         * We can skip recursing into aggregates of higher levels altogether,
         * since they could not possibly contain Vars of concern to us (see
         * transformAggregateCall).  We do need to look at aggregates of lower
         * levels, however.
         */
        if (*agg).agglevelsup as c_int > (*context).sublevels_up {
            return node;
        }
    }

    if IsA(node, T_GroupingFunc) {
        let grp: *mut GroupingFunc = node as *mut GroupingFunc;

        /*
         * If we find a GroupingFunc node of the original or higher level, do
         * not recurse into its arguments; there are no grouped vars there.
         */
        if (*grp).agglevelsup as c_int >= (*context).sublevels_up {
            return node;
        }
    }

    if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        let newnode: *mut Query;
        let save_inserted_sublink: bool;

        (*context).sublevels_up += 1;
        save_inserted_sublink = (*context).inserted_sublink;
        (*context).inserted_sublink = (*(node as *mut Query)).hasSubLinks;
        newnode = query_tree_mutator(
            node as *mut Query,
            flatten_group_exprs_mutator,
            context,
            QTW_IGNORE_GROUPEXPRS,
        );
        (*newnode).hasSubLinks |= (*context).inserted_sublink;
        (*context).inserted_sublink = save_inserted_sublink;
        (*context).sublevels_up -= 1;
        return newnode as *mut Node;
    }

    expression_tree_mutator(node, flatten_group_exprs_mutator, context)
}

/*
 * Add oldvar's varnullingrels, if any, to a flattened grouping expression.
 * The newnode has been copied, so we can modify it freely.
 */
unsafe fn mark_nullable_by_grouping(
    root: *mut PlannerInfo,
    mut newnode: *mut Node,
    oldvar: *mut Var,
) -> *mut Node {
    let relids: Relids;

    if root.is_null() {
        return newnode;
    }
    if (*oldvar).varnullingrels.is_null() {
        return newnode; /* nothing to do */
    }

    Assert!(bms_equal(
        (*oldvar).varnullingrels,
        bms_make_singleton((*root).group_rtindex)
    ));

    relids = pull_varnos_of_level(root, newnode, (*oldvar).varlevelsup as c_int);

    if !bms_is_empty(relids) {
        /*
         * If the newnode is not variable-free, we set the nullingrels of Vars
         * or PHVs that are contained in the expression.  This is not really
         * 'correct' in theory, because it is the whole expression that can be
         * nullable by grouping sets, not its individual vars.  But it works
         * in practice, because what we need is that the expression can be
         * somehow distinguished from the same expression in ECs, and marking
         * its vars is sufficient for this purpose.
         */
        newnode = add_nulling_relids(newnode, relids, (*oldvar).varnullingrels);
    } else {
        /* variable-free? */
        /*
         * If the newnode is variable-free and does not contain volatile
         * functions or set-returning functions, it can be treated as a member
         * of EC that is redundant.  So wrap it in a new PlaceHolderVar to
         * carry the nullingrels.  Otherwise we do not bother to make any
         * changes.
         *
         * Aggregate functions and window functions are not allowed in
         * grouping expressions.
         */
        Assert!(!contain_agg_clause(newnode));
        Assert!(!contain_window_function(newnode));

        if !contain_volatile_functions(newnode) && !expression_returns_set(newnode) {
            let newphv: *mut PlaceHolderVar;
            let phrels: Relids;

            phrels = get_relids_in_jointree((*(*root).parse).jointree as *mut Node, true, false);
            Assert!(!bms_is_empty(phrels));

            newphv = make_placeholder_expr(root, newnode as *mut Expr, phrels);
            /* newphv has zero phlevelsup and NULL phnullingrels; fix it */
            (*newphv).phlevelsup = (*oldvar).varlevelsup;
            (*newphv).phnullingrels = bms_copy((*oldvar).varnullingrels);
            newnode = newphv as *mut Node;
        }
    }

    newnode
}

/*
 * Add oldvar's varnullingrels, if any, to a flattened join alias expression.
 * The newnode has been copied, so we can modify it freely.
 *
 * If we need a PlaceHolderVar, we reuse any PHV already made for the same
 * expression with this root, so that all expansions of the same alias get
 * the same phid, much as pullup_replace_vars_callback does with its rv_cache.
 */
unsafe fn add_nullingrels_if_needed(
    root: *mut PlannerInfo,
    mut newnode: *mut Node,
    oldvar: *mut Var,
) -> *mut Node {
    pg_func!(add_nullingrels_if_needed);

    if (*oldvar).varnullingrels.is_null() {
        return newnode; /* nothing to do */
    }
    /* If possible, do it by adding to existing nullingrel fields */
    if is_standard_join_alias_expression(newnode, oldvar) {
        adjust_standard_join_alias_expression(newnode, oldvar);
    } else if !root.is_null() {
        /*
         * We can insert a PlaceHolderVar to carry the nullingrels.  However,
         * deciding where to evaluate the PHV is slightly tricky.  We first
         * try to evaluate it at the natural semantic level of the new
         * expression, ignoring any lateral references to rels outside the
         * join; but if that leaves nothing, fall back to evaluating it at the
         * join that the oldvar is an alias Var for.
         */
        let mut newphv: *mut PlaceHolderVar = null_mut();
        let levelsup: Index = (*oldvar).varlevelsup;
        let joinrelids: Relids;
        let mut phrels: Relids;

        /* oldvar belongs to root->parse even when levelsup > 0 */
        joinrelids = get_relids_for_join((*root).parse, (*oldvar).varno);
        phrels = pull_varnos_of_level(root, newnode, levelsup as c_int);
        phrels = bms_int_members(phrels, joinrelids);
        if bms_is_empty(phrels) {
            /* Keep the join's own OJ relid: this set spans both its sides */
            phrels = joinrelids;
        }

        /* Look for an existing PHV, comparing at level zero */
        if levelsup != 0 {
            IncrementVarSublevelsUp(newnode, (levelsup as c_int).wrapping_neg(), 0);
        }
        foreach_node!(
            PlaceHolderVar,
            T_PlaceHolderVar,
            phv,
            phv__state,
            (*root).join_alias_phvs,
            {
                if bms_equal((*phv).phrels, phrels)
                    && equal((*phv).phexpr as *const c_void, newnode as *const c_void)
                {
                    newphv = copyObject(phv);
                    break;
                }
            }
        );
        if newphv.is_null() {
            newphv = make_placeholder_expr(root, newnode as *mut Expr, phrels);
            (*root).join_alias_phvs =
                lappend((*root).join_alias_phvs, copyObject(newphv) as *mut c_void);
        }

        /* newphv has zero phlevelsup and NULL phnullingrels; fix it */
        if levelsup != 0 {
            IncrementVarSublevelsUp(newphv as *mut Node, levelsup as c_int, 0);
        }
        (*newphv).phnullingrels = bms_copy((*oldvar).varnullingrels);
        newnode = newphv as *mut Node;
    } else {
        /* ooops, we're missing support for something the parser can make */
        elog!(ERROR, "unsupported join alias expression");
    }
    newnode
}

/*
 * Check to see if we can insert nullingrels into this join alias expression
 * without use of a separate PlaceHolderVar.
 *
 * This will handle Vars, PlaceHolderVars, and implicit-coercion and COALESCE
 * expressions built from those.  This coverage needs to handle anything
 * that the parser would put into joinaliasvars.
 */
#[allow(clippy::if_same_then_else)] /* as the C has it */
unsafe fn is_standard_join_alias_expression(newnode: *mut Node, oldvar: *mut Var) -> bool {
    if newnode.is_null() {
        return false;
    }
    if IsA(newnode, T_Var) && (*(newnode as *mut Var)).varlevelsup == (*oldvar).varlevelsup {
        return true;
    } else if IsA(newnode, T_PlaceHolderVar)
        && (*(newnode as *mut PlaceHolderVar)).phlevelsup == (*oldvar).varlevelsup
    {
        return true;
    } else if IsA(newnode, T_FuncExpr) {
        let fexpr: *mut FuncExpr = newnode as *mut FuncExpr;

        /*
         * We need to assume that the function wouldn't produce non-NULL from
         * NULL, which is reasonable for implicit coercions but otherwise not
         * so much.  (Looking at its strictness is likely overkill, and anyway
         * it would cause us to fail if someone forgot to mark an implicit
         * coercion as strict.)
         */
        if (*fexpr).funcformat != COERCE_IMPLICIT_CAST || (*fexpr).args == NIL {
            return false;
        }

        /*
         * Examine only the first argument --- coercions might have additional
         * arguments that are constants.
         */
        return is_standard_join_alias_expression(*linitial((*fexpr).args) as *mut Node, oldvar);
    } else if IsA(newnode, T_RelabelType) {
        let relabel: *mut RelabelType = newnode as *mut RelabelType;

        /* This definitely won't produce non-NULL from NULL */
        return is_standard_join_alias_expression((*relabel).arg as *mut Node, oldvar);
    } else if IsA(newnode, T_CoerceViaIO) {
        let iocoerce: *mut CoerceViaIO = newnode as *mut CoerceViaIO;

        /* This definitely won't produce non-NULL from NULL */
        return is_standard_join_alias_expression((*iocoerce).arg as *mut Node, oldvar);
    } else if IsA(newnode, T_ArrayCoerceExpr) {
        let acoerce: *mut ArrayCoerceExpr = newnode as *mut ArrayCoerceExpr;

        /* This definitely won't produce non-NULL from NULL (at array level) */
        return is_standard_join_alias_expression((*acoerce).arg as *mut Node, oldvar);
    } else if IsA(newnode, T_CoalesceExpr) {
        let cexpr: *mut CoalesceExpr = newnode as *mut CoalesceExpr;
        let mut lc: *mut ListCell;

        Assert!((*cexpr).args != NIL);
        foreach!(lc, (*cexpr).args, {
            if !is_standard_join_alias_expression(*lfirst(lc) as *mut Node, oldvar) {
                return false;
            }
        });
        return true;
    } else {
        return false;
    }
}

/*
 * Insert nullingrels into an expression accepted by
 * is_standard_join_alias_expression.
 */
unsafe fn adjust_standard_join_alias_expression(newnode: *mut Node, oldvar: *mut Var) {
    if IsA(newnode, T_Var) && (*(newnode as *mut Var)).varlevelsup == (*oldvar).varlevelsup {
        let newvar: *mut Var = newnode as *mut Var;

        (*newvar).varnullingrels =
            bms_add_members((*newvar).varnullingrels, (*oldvar).varnullingrels);
    } else if IsA(newnode, T_PlaceHolderVar)
        && (*(newnode as *mut PlaceHolderVar)).phlevelsup == (*oldvar).varlevelsup
    {
        let newphv: *mut PlaceHolderVar = newnode as *mut PlaceHolderVar;

        (*newphv).phnullingrels =
            bms_add_members((*newphv).phnullingrels, (*oldvar).varnullingrels);
    } else if IsA(newnode, T_FuncExpr) {
        let fexpr: *mut FuncExpr = newnode as *mut FuncExpr;

        adjust_standard_join_alias_expression(*linitial((*fexpr).args) as *mut Node, oldvar);
    } else if IsA(newnode, T_RelabelType) {
        let relabel: *mut RelabelType = newnode as *mut RelabelType;

        adjust_standard_join_alias_expression((*relabel).arg as *mut Node, oldvar);
    } else if IsA(newnode, T_CoerceViaIO) {
        let iocoerce: *mut CoerceViaIO = newnode as *mut CoerceViaIO;

        adjust_standard_join_alias_expression((*iocoerce).arg as *mut Node, oldvar);
    } else if IsA(newnode, T_ArrayCoerceExpr) {
        let acoerce: *mut ArrayCoerceExpr = newnode as *mut ArrayCoerceExpr;

        adjust_standard_join_alias_expression((*acoerce).arg as *mut Node, oldvar);
    } else if IsA(newnode, T_CoalesceExpr) {
        let cexpr: *mut CoalesceExpr = newnode as *mut CoalesceExpr;
        let mut lc: *mut ListCell;

        Assert!((*cexpr).args != NIL);
        foreach!(lc, (*cexpr).args, {
            adjust_standard_join_alias_expression(*lfirst(lc) as *mut Node, oldvar);
        });
    } else {
        Assert!(false);
    }
}

/*
 * alias_relid_set: in a set of RT indexes, replace joins by their
 * underlying base+OJ relids
 */
unsafe fn alias_relid_set(query: *mut Query, relids: Relids) -> Relids {
    let mut result: Relids = null_mut();
    let mut rtindex: c_int;

    rtindex = -1;
    loop {
        rtindex = bms_next_member(relids, rtindex);
        if !(rtindex >= 0) {
            break;
        }
        let rte: *mut RangeTblEntry = rt_fetch(rtindex, (*query).rtable);

        if (*rte).rtekind == RTE_JOIN {
            result = bms_join(result, get_relids_for_join(query, rtindex));
        } else {
            result = bms_add_member(result, rtindex);
        }
    }
    result
}
