/*-------------------------------------------------------------------------
 *
 * rewriteManip.rs
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/rewrite/rewriteManip.rs
 *
 * Ported from rewriteManip.c.
 *
 * Port notes.
 *
 * The walkers and mutators are passed to the node-walking functions
 * through C function pointers, so they have the C ABI; their context
 * parameter keeps the type the C declares for it, which the twins of
 * the walker macros accept as their generic parameter.
 *
 * Several fields compared or adjusted here are Index (unsigned int) while
 * the context's counters are int.  The C compares and adds in unsigned
 * int there (the usual arithmetic conversions); the port writes the
 * conversion of the int operand out and adds with wrapping_add, which is
 * what an unsigned addition of a negative delta (IncrementVarSublevelsUp
 * is called with -1) does in C.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(contain_aggs_of_level(_, _));
pg_check_decl!(locate_agg_of_level(_, _));
pg_check_decl!(contain_windowfuncs(_));
pg_check_decl!(locate_windowfunc(_));
pg_check_decl!(checkExprHasSubLink(_));
pg_check_decl!(CombineRangeTables(_, _, _, _));
pg_check_decl!(OffsetVarNodes(_, _, _));
pg_check_decl!(ChangeVarNodes(_, _, _, _));
pg_check_decl!(IncrementVarSublevelsUp(_, _, _));
pg_check_decl!(IncrementVarSublevelsUp_rtable(_, _, _));
pg_check_decl!(rangeTableEntry_used(_, _, _));
pg_check_decl!(getInsertSelectQuery(_, _));
pg_check_decl!(AddQual(_, _));
pg_check_decl!(AddInvertedQual(_, _));
pg_check_decl!(add_nulling_relids(_, _, _));
pg_check_decl!(remove_nulling_relids(_, _, _));
pg_check_decl!(replace_rte_variables(_, _, _, _, _, _));
pg_check_decl!(replace_rte_variables_mutator(_, _));
pg_check_decl!(map_variable_attnos(_, _, _, _, _, _));
pg_check_decl!(ReplaceVarFromTargetList(_, _, _, _, _, _));
pg_check_decl!(ReplaceVarsFromTargetList(_, _, _, _, _, _, _, _, _));

#[repr(C)]
struct contain_aggs_of_level_context {
    sublevels_up: c_int,
}

#[repr(C)]
struct locate_agg_of_level_context {
    agg_location: c_int,
    sublevels_up: c_int,
}

#[repr(C)]
struct locate_windowfunc_context {
    win_location: c_int,
}

#[repr(C)]
struct add_nulling_relids_context {
    target_relids: *const Bitmapset,
    added_relids: *const Bitmapset,
    sublevels_up: c_int,
}

#[repr(C)]
struct remove_nulling_relids_context {
    removable_relids: *const Bitmapset,
    except_relids: *const Bitmapset,
    sublevels_up: c_int,
}

/* sizes and offsets of the context structs, as the C compiler lays them out */
const _: () = {
    assert!(size_of::<contain_aggs_of_level_context>() == 4);
    assert!(offset_of!(contain_aggs_of_level_context, sublevels_up) == 0);
    assert!(size_of::<locate_agg_of_level_context>() == 8);
    assert!(offset_of!(locate_agg_of_level_context, agg_location) == 0);
    assert!(offset_of!(locate_agg_of_level_context, sublevels_up) == 4);
    assert!(size_of::<locate_windowfunc_context>() == 4);
    assert!(offset_of!(locate_windowfunc_context, win_location) == 0);
    assert!(size_of::<add_nulling_relids_context>() == 24);
    assert!(offset_of!(add_nulling_relids_context, target_relids) == 0);
    assert!(offset_of!(add_nulling_relids_context, added_relids) == 8);
    assert!(offset_of!(add_nulling_relids_context, sublevels_up) == 16);
    assert!(size_of::<remove_nulling_relids_context>() == 24);
    assert!(offset_of!(remove_nulling_relids_context, removable_relids) == 0);
    assert!(offset_of!(remove_nulling_relids_context, except_relids) == 8);
    assert!(offset_of!(remove_nulling_relids_context, sublevels_up) == 16);
    assert!(size_of::<OffsetVarNodes_context>() == 8);
    assert!(offset_of!(OffsetVarNodes_context, offset) == 0);
    assert!(offset_of!(OffsetVarNodes_context, sublevels_up) == 4);
    assert!(size_of::<ChangeVarNodes_context>() == 12);
    assert!(offset_of!(ChangeVarNodes_context, rt_index) == 0);
    assert!(offset_of!(ChangeVarNodes_context, new_index) == 4);
    assert!(offset_of!(ChangeVarNodes_context, sublevels_up) == 8);
    assert!(size_of::<IncrementVarSublevelsUp_context>() == 8);
    assert!(offset_of!(IncrementVarSublevelsUp_context, delta_sublevels_up) == 0);
    assert!(offset_of!(IncrementVarSublevelsUp_context, min_sublevels_up) == 4);
    assert!(size_of::<SetVarReturningType_context>() == 12);
    assert!(offset_of!(SetVarReturningType_context, result_relation) == 0);
    assert!(offset_of!(SetVarReturningType_context, sublevels_up) == 4);
    assert!(offset_of!(SetVarReturningType_context, returning_type) == 8);
    assert!(size_of::<rangeTableEntry_used_context>() == 8);
    assert!(offset_of!(rangeTableEntry_used_context, rt_index) == 0);
    assert!(offset_of!(rangeTableEntry_used_context, sublevels_up) == 4);
    assert!(size_of::<map_variable_attnos_context>() == 32);
    assert!(offset_of!(map_variable_attnos_context, target_varno) == 0);
    assert!(offset_of!(map_variable_attnos_context, sublevels_up) == 4);
    assert!(offset_of!(map_variable_attnos_context, attno_map) == 8);
    assert!(offset_of!(map_variable_attnos_context, to_rowtype) == 16);
    assert!(offset_of!(map_variable_attnos_context, found_whole_row) == 24);
    assert!(size_of::<ReplaceVarsFromTargetList_context>() == 32);
    assert!(offset_of!(ReplaceVarsFromTargetList_context, target_rte) == 0);
    assert!(offset_of!(ReplaceVarsFromTargetList_context, targetlist) == 8);
    assert!(offset_of!(ReplaceVarsFromTargetList_context, result_relation) == 16);
    assert!(offset_of!(ReplaceVarsFromTargetList_context, nomatch_option) == 20);
    assert!(offset_of!(ReplaceVarsFromTargetList_context, nomatch_varno) == 24);
};

/*
 * contain_aggs_of_level -
 *	Check if an expression contains an aggregate function call of a
 *	specified query level.
 *
 * The objective of this routine is to detect whether there are aggregates
 * belonging to the given query level.  Aggregates belonging to subqueries
 * or outer queries do NOT cause a true result.  We must recurse into
 * subqueries to detect outer-reference aggregates that logically belong to
 * the specified query level.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_aggs_of_level(node: *mut Node, levelsup: c_int) -> bool {
    /* uninitialized in the C */
    let mut context: contain_aggs_of_level_context = core::mem::zeroed();

    context.sublevels_up = levelsup;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    query_or_expression_tree_walker(node, contain_aggs_of_level_walker, &raw mut context, 0)
}

unsafe extern "C" fn contain_aggs_of_level_walker(
    node: *mut Node,
    context: *mut contain_aggs_of_level_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Aggref) {
        if (*(node as *mut Aggref)).agglevelsup == (*context).sublevels_up as Index {
            return true; /* abort the tree traversal and return true */
        }
        /* else fall through to examine argument */
    }
    if IsA(node, T_GroupingFunc) {
        if (*(node as *mut GroupingFunc)).agglevelsup == (*context).sublevels_up as Index {
            return true;
        }
        /* else fall through to examine argument */
    }
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, contain_aggs_of_level_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, contain_aggs_of_level_walker, context)
}

/*
 * locate_agg_of_level -
 *	  Find the parse location of any aggregate of the specified query level.
 *
 * Returns -1 if no such agg is in the querytree, or if they all have
 * unknown parse location.  (The former case is probably caller error,
 * but we don't bother to distinguish it from the latter case.)
 *
 * Note: it might seem appropriate to merge this functionality into
 * contain_aggs_of_level, but that would complicate that function's API.
 * Currently, the only uses of this function are for error reporting,
 * and so shaving cycles probably isn't very important.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn locate_agg_of_level(node: *mut Node, levelsup: c_int) -> c_int {
    /* uninitialized in the C */
    let mut context: locate_agg_of_level_context = core::mem::zeroed();

    context.agg_location = -1; /* in case we find nothing */
    context.sublevels_up = levelsup;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    let _ = query_or_expression_tree_walker(node, locate_agg_of_level_walker, &raw mut context, 0);

    context.agg_location
}

unsafe extern "C" fn locate_agg_of_level_walker(
    node: *mut Node,
    context: *mut locate_agg_of_level_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Aggref) {
        if (*(node as *mut Aggref)).agglevelsup == (*context).sublevels_up as Index
            && (*(node as *mut Aggref)).location >= 0
        {
            (*context).agg_location = (*(node as *mut Aggref)).location;
            return true; /* abort the tree traversal and return true */
        }
        /* else fall through to examine argument */
    }
    if IsA(node, T_GroupingFunc) {
        if (*(node as *mut GroupingFunc)).agglevelsup == (*context).sublevels_up as Index
            && (*(node as *mut GroupingFunc)).location >= 0
        {
            (*context).agg_location = (*(node as *mut GroupingFunc)).location;
            return true; /* abort the tree traversal and return true */
        }
    }
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, locate_agg_of_level_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, locate_agg_of_level_walker, context)
}

/*
 * contain_windowfuncs -
 *	Check if an expression contains a window function call of the
 *	current query level.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_windowfuncs(node: *mut Node) -> bool {
    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    query_or_expression_tree_walker(node, contain_windowfuncs_walker, null_mut::<c_void>(), 0)
}

unsafe extern "C" fn contain_windowfuncs_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_WindowFunc) {
        return true; /* abort the tree traversal and return true */
    }
    /* Mustn't recurse into subselects */
    expression_tree_walker(node, contain_windowfuncs_walker, context)
}

/*
 * locate_windowfunc -
 *	  Find the parse location of any windowfunc of the current query level.
 *
 * Returns -1 if no such windowfunc is in the querytree, or if they all have
 * unknown parse location.  (The former case is probably caller error,
 * but we don't bother to distinguish it from the latter case.)
 *
 * Note: it might seem appropriate to merge this functionality into
 * contain_windowfuncs, but that would complicate that function's API.
 * Currently, the only uses of this function are for error reporting,
 * and so shaving cycles probably isn't very important.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn locate_windowfunc(node: *mut Node) -> c_int {
    /* uninitialized in the C */
    let mut context: locate_windowfunc_context = core::mem::zeroed();

    context.win_location = -1; /* in case we find nothing */

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    let _ = query_or_expression_tree_walker(node, locate_windowfunc_walker, &raw mut context, 0);

    context.win_location
}

unsafe extern "C" fn locate_windowfunc_walker(
    node: *mut Node,
    context: *mut locate_windowfunc_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_WindowFunc) {
        if (*(node as *mut WindowFunc)).location >= 0 {
            (*context).win_location = (*(node as *mut WindowFunc)).location;
            return true; /* abort the tree traversal and return true */
        }
        /* else fall through to examine argument */
    }
    /* Mustn't recurse into subselects */
    expression_tree_walker(node, locate_windowfunc_walker, context)
}

/*
 * checkExprHasSubLink -
 *	Check if an expression contains a SubLink.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn checkExprHasSubLink(node: *mut Node) -> bool {
    /*
     * If a Query is passed, examine it --- but we should not recurse into
     * sub-Queries that are in its rangetable or CTE list.
     */
    query_or_expression_tree_walker(
        node,
        checkExprHasSubLink_walker,
        null_mut::<c_void>(),
        QTW_IGNORE_RC_SUBQUERIES as c_int,
    )
}

unsafe extern "C" fn checkExprHasSubLink_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_SubLink) {
        return true; /* abort the tree traversal and return true */
    }
    expression_tree_walker(node, checkExprHasSubLink_walker, context)
}

/*
 * Check for MULTIEXPR Param within expression tree
 *
 * We intentionally don't descend into SubLinks: only Params at the current
 * query level are of interest.
 */
unsafe extern "C" fn contains_multiexpr_param(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Param) {
        if (*(node as *mut Param)).paramkind == PARAM_MULTIEXPR {
            return true; /* abort the tree traversal and return true */
        }
        return false;
    }
    expression_tree_walker(node, contains_multiexpr_param, context)
}

/*
 * CombineRangeTables
 * 		Adds the RTEs of 'src_rtable' into 'dst_rtable'
 *
 * This also adds the RTEPermissionInfos of 'src_perminfos' (belonging to the
 * RTEs in 'src_rtable') into *dst_perminfos and also updates perminfoindex of
 * the RTEs in 'src_rtable' to now point to the perminfos' indexes in
 * *dst_perminfos.
 *
 * Note that this changes both 'dst_rtable' and 'dst_perminfos' destructively,
 * so the caller should have better passed safe-to-modify copies.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CombineRangeTables(
    dst_rtable: *mut *mut List,
    dst_perminfos: *mut *mut List,
    src_rtable: *mut List,
    src_perminfos: *mut List,
) {
    let mut l: *mut ListCell;
    let offset: c_int = list_length(*dst_perminfos);

    if offset > 0 {
        foreach!(l, src_rtable, {
            let rte: *mut RangeTblEntry = lfirst_node::<RangeTblEntry>(T_RangeTblEntry, l);

            if (*rte).perminfoindex > 0 {
                /* Index += int is computed in unsigned int */
                (*rte).perminfoindex = (*rte).perminfoindex.wrapping_add(offset as Index);
            }
        });
    }

    *dst_perminfos = list_concat(*dst_perminfos, src_perminfos);
    *dst_rtable = list_concat(*dst_rtable, src_rtable);
}

/*
 * OffsetVarNodes - adjust Vars when appending one query's RT to another
 *
 * Find all Var nodes in the given tree with varlevelsup == sublevels_up,
 * and increment their varno fields (rangetable indexes) by 'offset'.
 * The varnosyn fields are adjusted similarly.  Also, adjust other nodes
 * that contain rangetable indexes, such as RangeTblRef and JoinExpr.
 *
 * NOTE: although this has the form of a walker, we cheat and modify the
 * nodes in-place.  The given expression tree should have been copied
 * earlier to ensure that no unwanted side-effects occur!
 */

#[repr(C)]
struct OffsetVarNodes_context {
    offset: c_int,
    sublevels_up: c_int,
}

unsafe extern "C" fn OffsetVarNodes_walker(
    node: *mut Node,
    context: *mut OffsetVarNodes_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == (*context).sublevels_up as Index {
            (*var).varno = (*var).varno.wrapping_add((*context).offset);
            (*var).varnullingrels = offset_relid_set((*var).varnullingrels, (*context).offset);
            if (*var).varnosyn > 0 {
                (*var).varnosyn = (*var).varnosyn.wrapping_add((*context).offset as Index);
            }
        }
        return false;
    }
    if IsA(node, T_CurrentOfExpr) {
        let cexpr: *mut CurrentOfExpr = node as *mut CurrentOfExpr;

        if (*context).sublevels_up == 0 {
            (*cexpr).cvarno = (*cexpr).cvarno.wrapping_add((*context).offset as Index);
        }
        return false;
    }
    if IsA(node, T_RangeTblRef) {
        let rtr: *mut RangeTblRef = node as *mut RangeTblRef;

        if (*context).sublevels_up == 0 {
            (*rtr).rtindex = (*rtr).rtindex.wrapping_add((*context).offset);
        }
        /* the subquery itself is visited separately */
        return false;
    }
    if IsA(node, T_JoinExpr) {
        let j: *mut JoinExpr = node as *mut JoinExpr;

        if (*j).rtindex != 0 && (*context).sublevels_up == 0 {
            (*j).rtindex = (*j).rtindex.wrapping_add((*context).offset);
        }
        /* fall through to examine children */
    }
    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        if (*phv).phlevelsup == (*context).sublevels_up as Index {
            (*phv).phrels = offset_relid_set((*phv).phrels, (*context).offset);
            (*phv).phnullingrels = offset_relid_set((*phv).phnullingrels, (*context).offset);
        }
        /* fall through to examine children */
    }
    if IsA(node, T_AppendRelInfo) {
        let appinfo: *mut AppendRelInfo = node as *mut AppendRelInfo;

        if (*context).sublevels_up == 0 {
            (*appinfo).parent_relid = (*appinfo)
                .parent_relid
                .wrapping_add((*context).offset as Index);
            (*appinfo).child_relid = (*appinfo)
                .child_relid
                .wrapping_add((*context).offset as Index);
        }
        /* fall through to examine children */
    }
    /* Shouldn't need to handle other planner auxiliary nodes here */
    Assert!(!IsA(node, T_PlanRowMark));
    Assert!(!IsA(node, T_SpecialJoinInfo));
    Assert!(!IsA(node, T_PlaceHolderInfo));
    Assert!(!IsA(node, T_MinMaxAggInfo));

    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, OffsetVarNodes_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, OffsetVarNodes_walker, context)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn OffsetVarNodes(node: *mut Node, offset: c_int, sublevels_up: c_int) {
    /* uninitialized in the C */
    let mut context: OffsetVarNodes_context = core::mem::zeroed();

    context.offset = offset;
    context.sublevels_up = sublevels_up;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, go straight to query_tree_walker to make sure that
     * sublevels_up doesn't get incremented prematurely.
     */
    if !node.is_null() && IsA(node, T_Query) {
        let qry: *mut Query = node as *mut Query;

        /*
         * If we are starting at a Query, and sublevels_up is zero, then we
         * must also fix rangetable indexes in the Query itself --- namely
         * resultRelation, mergeTargetRelation, exclRelIndex and rowMarks
         * entries.  sublevels_up cannot be zero when recursing into a
         * subquery, so there's no need to have the same logic inside
         * OffsetVarNodes_walker.
         */
        if sublevels_up == 0 {
            let mut l: *mut ListCell;

            if (*qry).resultRelation != 0 {
                (*qry).resultRelation = (*qry).resultRelation.wrapping_add(offset);
            }

            if (*qry).mergeTargetRelation != 0 {
                (*qry).mergeTargetRelation = (*qry).mergeTargetRelation.wrapping_add(offset);
            }

            if !(*qry).onConflict.is_null() && (*(*qry).onConflict).exclRelIndex != 0 {
                (*(*qry).onConflict).exclRelIndex =
                    (*(*qry).onConflict).exclRelIndex.wrapping_add(offset);
            }

            foreach!(l, (*qry).rowMarks, {
                let rc: *mut RowMarkClause = *lfirst(l) as *mut RowMarkClause;

                (*rc).rti = (*rc).rti.wrapping_add(offset as Index);
            });
        }
        query_tree_walker(qry, OffsetVarNodes_walker, &raw mut context, 0);
    } else {
        OffsetVarNodes_walker(node, &raw mut context);
    }
}

unsafe fn offset_relid_set(relids: Relids, offset: c_int) -> Relids {
    let mut result: Relids = null_mut();
    let mut rtindex: c_int;

    rtindex = -1;
    loop {
        rtindex = bms_next_member(relids, rtindex);
        if rtindex < 0 {
            break;
        }
        result = bms_add_member(result, rtindex.wrapping_add(offset));
    }
    result
}

/*
 * ChangeVarNodes - adjust Var nodes for a specific change of RT index
 *
 * Find all Var nodes in the given tree belonging to a specific relation
 * (identified by sublevels_up and rt_index), and change their varno fields
 * to 'new_index', and update varnosyn and varnullingrels fields similarly.
 * Also adjust other nodes that contain rangetable indexes, such as
 * RangeTblRef and JoinExpr.
 *
 * Also, new_index can be INVALID_VAR to indicate that we are deleting the
 * given relid from the tree.  In this case we expect to find rt_index only
 * in Relids fields (varnullingrels, phnullingrels, phrels), never in any
 * field that identifies a single relation.  The exception is varnosyn,
 * which may name an aliased join being removed; the join's RTE remains in
 * the rangetable, so we leave such syntactic references unchanged.
 *
 * NOTE: although this has the form of a walker, we cheat and modify the
 * nodes in-place.  The given expression tree should have been copied
 * earlier to ensure that no unwanted side-effects occur!
 */

#[repr(C)]
struct ChangeVarNodes_context {
    rt_index: c_int,
    new_index: c_int,
    sublevels_up: c_int,
}

unsafe extern "C" fn ChangeVarNodes_walker(
    node: *mut Node,
    context: *mut ChangeVarNodes_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == (*context).sublevels_up as Index {
            if (*var).varno == (*context).rt_index {
                Assert!((*context).new_index != INVALID_VAR);
                (*var).varno = (*context).new_index;
            }
            (*var).varnullingrels = adjust_relid_set(
                (*var).varnullingrels,
                (*context).rt_index,
                (*context).new_index,
            );
            /* when deleting, leave syntactic refs to a removed join alone */
            if (*var).varnosyn == (*context).rt_index as Index
                && (*context).new_index != INVALID_VAR
            {
                (*var).varnosyn = (*context).new_index as Index;
            }
        }
        return false;
    }
    if IsA(node, T_CurrentOfExpr) {
        let cexpr: *mut CurrentOfExpr = node as *mut CurrentOfExpr;

        if (*context).sublevels_up == 0 && (*cexpr).cvarno == (*context).rt_index as Index {
            Assert!((*context).new_index != INVALID_VAR);
            (*cexpr).cvarno = (*context).new_index as Index;
        }
        return false;
    }
    if IsA(node, T_RangeTblRef) {
        let rtr: *mut RangeTblRef = node as *mut RangeTblRef;

        if (*context).sublevels_up == 0 && (*rtr).rtindex == (*context).rt_index {
            Assert!((*context).new_index != INVALID_VAR);
            (*rtr).rtindex = (*context).new_index;
        }
        /* the subquery itself is visited separately */
        return false;
    }
    if IsA(node, T_JoinExpr) {
        let j: *mut JoinExpr = node as *mut JoinExpr;

        if (*context).sublevels_up == 0 && (*j).rtindex == (*context).rt_index {
            Assert!((*context).new_index != INVALID_VAR);
            (*j).rtindex = (*context).new_index;
        }
        /* fall through to examine children */
    }
    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        if (*phv).phlevelsup == (*context).sublevels_up as Index {
            (*phv).phrels =
                adjust_relid_set((*phv).phrels, (*context).rt_index, (*context).new_index);
            (*phv).phnullingrels = adjust_relid_set(
                (*phv).phnullingrels,
                (*context).rt_index,
                (*context).new_index,
            );
        }
        /* fall through to examine children */
    }
    if IsA(node, T_PlanRowMark) {
        let rowmark: *mut PlanRowMark = node as *mut PlanRowMark;

        if (*context).sublevels_up == 0 {
            if (*rowmark).rti == (*context).rt_index as Index {
                Assert!((*context).new_index != INVALID_VAR);
                (*rowmark).rti = (*context).new_index as Index;
            }
            if (*rowmark).prti == (*context).rt_index as Index {
                Assert!((*context).new_index != INVALID_VAR);
                (*rowmark).prti = (*context).new_index as Index;
            }
        }
        return false;
    }
    if IsA(node, T_AppendRelInfo) {
        let appinfo: *mut AppendRelInfo = node as *mut AppendRelInfo;

        if (*context).sublevels_up == 0 {
            if (*appinfo).parent_relid == (*context).rt_index as Index {
                Assert!((*context).new_index != INVALID_VAR);
                (*appinfo).parent_relid = (*context).new_index as Index;
            }
            if (*appinfo).child_relid == (*context).rt_index as Index {
                Assert!((*context).new_index != INVALID_VAR);
                (*appinfo).child_relid = (*context).new_index as Index;
            }
        }
        /* fall through to examine children */
    }
    /* Shouldn't need to handle other planner auxiliary nodes here */
    Assert!(!IsA(node, T_SpecialJoinInfo));
    Assert!(!IsA(node, T_PlaceHolderInfo));
    Assert!(!IsA(node, T_MinMaxAggInfo));

    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, ChangeVarNodes_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, ChangeVarNodes_walker, context)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ChangeVarNodes(
    node: *mut Node,
    rt_index: c_int,
    new_index: c_int,
    sublevels_up: c_int,
) {
    /* uninitialized in the C */
    let mut context: ChangeVarNodes_context = core::mem::zeroed();

    context.rt_index = rt_index;
    context.new_index = new_index;
    context.sublevels_up = sublevels_up;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, go straight to query_tree_walker to make sure that
     * sublevels_up doesn't get incremented prematurely.
     */
    if !node.is_null() && IsA(node, T_Query) {
        let qry: *mut Query = node as *mut Query;

        /*
         * If we are starting at a Query, and sublevels_up is zero, then we
         * must also fix rangetable indexes in the Query itself --- namely
         * resultRelation, mergeTargetRelation, exclRelIndex  and rowMarks
         * entries.  sublevels_up cannot be zero when recursing into a
         * subquery, so there's no need to have the same logic inside
         * ChangeVarNodes_walker.
         */
        if sublevels_up == 0 {
            let mut l: *mut ListCell;

            if (*qry).resultRelation == rt_index {
                Assert!(new_index != INVALID_VAR);
                (*qry).resultRelation = new_index;
            }

            if (*qry).mergeTargetRelation == rt_index {
                Assert!(new_index != INVALID_VAR);
                (*qry).mergeTargetRelation = new_index;
            }

            /* this is unlikely to ever be used, but ... */
            if !(*qry).onConflict.is_null() && (*(*qry).onConflict).exclRelIndex == rt_index {
                Assert!(new_index != INVALID_VAR);
                (*(*qry).onConflict).exclRelIndex = new_index;
            }

            foreach!(l, (*qry).rowMarks, {
                let rc: *mut RowMarkClause = *lfirst(l) as *mut RowMarkClause;

                if (*rc).rti == rt_index as Index {
                    Assert!(new_index != INVALID_VAR);
                    (*rc).rti = new_index as Index;
                }
            });
        }
        query_tree_walker(qry, ChangeVarNodes_walker, &raw mut context, 0);
    } else {
        ChangeVarNodes_walker(node, &raw mut context);
    }
}

/*
 * adjust_relid_set - substitute newrelid for oldrelid in a Relid set
 *
 * Attempt to remove oldrelid from a Relid set (as long as it's not a special
 * varno).  If oldrelid was found and removed, insert newrelid into a Relid
 * set (as long as it's not a special varno).  Therefore, when oldrelid is
 * a special varno, this function does nothing.  When newrelid is a special
 * varno, this function behaves as delete.
 */
unsafe fn adjust_relid_set(mut relids: Relids, oldrelid: c_int, newrelid: c_int) -> Relids {
    if !IS_SPECIAL_VARNO(oldrelid) && bms_is_member(oldrelid, relids) {
        /* Ensure we have a modifiable copy */
        relids = bms_copy(relids);
        /* Remove old, add new */
        relids = bms_del_member(relids, oldrelid);
        if !IS_SPECIAL_VARNO(newrelid) {
            relids = bms_add_member(relids, newrelid);
        }
    }
    relids
}

/*
 * IncrementVarSublevelsUp - adjust Var nodes when pushing them down in tree
 *
 * Find all Var nodes in the given tree having varlevelsup >= min_sublevels_up,
 * and add delta_sublevels_up to their varlevelsup value.  This is needed when
 * an expression that's correct for some nesting level is inserted into a
 * subquery.  Ordinarily the initial call has min_sublevels_up == 0 so that
 * all Vars are affected.  The point of min_sublevels_up is that we can
 * increment it when we recurse into a sublink, so that local variables in
 * that sublink are not affected, only outer references to vars that belong
 * to the expression's original query level or parents thereof.
 *
 * Likewise for other nodes containing levelsup fields, such as Aggref.
 *
 * NOTE: although this has the form of a walker, we cheat and modify the
 * Var nodes in-place.  The given expression tree should have been copied
 * earlier to ensure that no unwanted side-effects occur!
 */

#[repr(C)]
struct IncrementVarSublevelsUp_context {
    delta_sublevels_up: c_int,
    min_sublevels_up: c_int,
}

unsafe extern "C" fn IncrementVarSublevelsUp_walker(
    node: *mut Node,
    context: *mut IncrementVarSublevelsUp_context,
) -> bool {
    pg_func!(IncrementVarSublevelsUp_walker);
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup >= (*context).min_sublevels_up as Index {
            (*var).varlevelsup = (*var)
                .varlevelsup
                .wrapping_add((*context).delta_sublevels_up as Index);
        }
        return false; /* done here */
    }
    if IsA(node, T_CurrentOfExpr) {
        /* this should not happen */
        if (*context).min_sublevels_up == 0 {
            elog!(ERROR, "cannot push down CurrentOfExpr");
        }
        return false;
    }
    if IsA(node, T_Aggref) {
        let agg: *mut Aggref = node as *mut Aggref;

        if (*agg).agglevelsup >= (*context).min_sublevels_up as Index {
            (*agg).agglevelsup = (*agg)
                .agglevelsup
                .wrapping_add((*context).delta_sublevels_up as Index);
        }
        /* fall through to recurse into argument */
    }
    if IsA(node, T_GroupingFunc) {
        let grp: *mut GroupingFunc = node as *mut GroupingFunc;

        if (*grp).agglevelsup >= (*context).min_sublevels_up as Index {
            (*grp).agglevelsup = (*grp)
                .agglevelsup
                .wrapping_add((*context).delta_sublevels_up as Index);
        }
        /* fall through to recurse into argument */
    }
    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        if (*phv).phlevelsup >= (*context).min_sublevels_up as Index {
            (*phv).phlevelsup = (*phv)
                .phlevelsup
                .wrapping_add((*context).delta_sublevels_up as Index);
        }
        /* fall through to recurse into argument */
    }
    if IsA(node, T_ReturningExpr) {
        let rexpr: *mut ReturningExpr = node as *mut ReturningExpr;

        if (*rexpr).retlevelsup >= (*context).min_sublevels_up {
            (*rexpr).retlevelsup = (*rexpr)
                .retlevelsup
                .wrapping_add((*context).delta_sublevels_up);
        }
        /* fall through to recurse into argument */
    }
    if IsA(node, T_RangeTblEntry) {
        let rte: *mut RangeTblEntry = node as *mut RangeTblEntry;

        if (*rte).rtekind == RTE_CTE {
            if (*rte).ctelevelsup >= (*context).min_sublevels_up as Index {
                (*rte).ctelevelsup = (*rte)
                    .ctelevelsup
                    .wrapping_add((*context).delta_sublevels_up as Index);
            }
        }
        return false; /* allow range_table_walker to continue */
    }
    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).min_sublevels_up += 1;
        result = query_tree_walker(
            node as *mut Query,
            IncrementVarSublevelsUp_walker,
            context,
            QTW_EXAMINE_RTES_BEFORE as c_int,
        );
        (*context).min_sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, IncrementVarSublevelsUp_walker, context)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn IncrementVarSublevelsUp(
    node: *mut Node,
    delta_sublevels_up: c_int,
    min_sublevels_up: c_int,
) {
    /* uninitialized in the C */
    let mut context: IncrementVarSublevelsUp_context = core::mem::zeroed();

    context.delta_sublevels_up = delta_sublevels_up;
    context.min_sublevels_up = min_sublevels_up;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    query_or_expression_tree_walker(
        node,
        IncrementVarSublevelsUp_walker,
        &raw mut context,
        QTW_EXAMINE_RTES_BEFORE as c_int,
    );
}

/*
 * IncrementVarSublevelsUp_rtable -
 *	Same as IncrementVarSublevelsUp, but to be invoked on a range table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IncrementVarSublevelsUp_rtable(
    rtable: *mut List,
    delta_sublevels_up: c_int,
    min_sublevels_up: c_int,
) {
    /* uninitialized in the C */
    let mut context: IncrementVarSublevelsUp_context = core::mem::zeroed();

    context.delta_sublevels_up = delta_sublevels_up;
    context.min_sublevels_up = min_sublevels_up;

    range_table_walker(
        rtable,
        IncrementVarSublevelsUp_walker,
        &raw mut context,
        QTW_EXAMINE_RTES_BEFORE as c_int,
    );
}

/*
 * SetVarReturningType - adjust Var nodes for a specified varreturningtype.
 *
 * Find all Var nodes referring to the specified result relation in the given
 * expression and set their varreturningtype to the specified value.
 *
 * NOTE: although this has the form of a walker, we cheat and modify the
 * Var nodes in-place.  The given expression tree should have been copied
 * earlier to ensure that no unwanted side-effects occur!
 */

#[repr(C)]
struct SetVarReturningType_context {
    result_relation: c_int,
    sublevels_up: c_int,
    returning_type: VarReturningType,
}

unsafe extern "C" fn SetVarReturningType_walker(
    node: *mut Node,
    context: *mut SetVarReturningType_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varno == (*context).result_relation
            && (*var).varlevelsup == (*context).sublevels_up as Index
        {
            (*var).varreturningtype = (*context).returning_type;
        }

        return false;
    }

    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, SetVarReturningType_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, SetVarReturningType_walker, context)
}

unsafe fn SetVarReturningType(
    node: *mut Node,
    result_relation: c_int,
    sublevels_up: c_int,
    returning_type: VarReturningType,
) {
    /* uninitialized in the C */
    let mut context: SetVarReturningType_context = core::mem::zeroed();

    context.result_relation = result_relation;
    context.sublevels_up = sublevels_up;
    context.returning_type = returning_type;

    /* Expect to start with an expression */
    SetVarReturningType_walker(node, &raw mut context);
}

/*
 * rangeTableEntry_used - detect whether an RTE is referenced somewhere
 *	in var nodes or join or setOp trees of a query or expression.
 */

#[repr(C)]
struct rangeTableEntry_used_context {
    rt_index: c_int,
    sublevels_up: c_int,
}

unsafe extern "C" fn rangeTableEntry_used_walker(
    node: *mut Node,
    context: *mut rangeTableEntry_used_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == (*context).sublevels_up as Index
            && ((*var).varno == (*context).rt_index
                || bms_is_member((*context).rt_index, (*var).varnullingrels))
        {
            return true;
        }
        return false;
    }
    if IsA(node, T_CurrentOfExpr) {
        let cexpr: *mut CurrentOfExpr = node as *mut CurrentOfExpr;

        if (*context).sublevels_up == 0 && (*cexpr).cvarno == (*context).rt_index as Index {
            return true;
        }
        return false;
    }
    if IsA(node, T_RangeTblRef) {
        let rtr: *mut RangeTblRef = node as *mut RangeTblRef;

        if (*rtr).rtindex == (*context).rt_index && (*context).sublevels_up == 0 {
            return true;
        }
        /* the subquery itself is visited separately */
        return false;
    }
    if IsA(node, T_JoinExpr) {
        let j: *mut JoinExpr = node as *mut JoinExpr;

        if (*j).rtindex == (*context).rt_index && (*context).sublevels_up == 0 {
            return true;
        }
        /* fall through to examine children */
    }
    /* Shouldn't need to handle planner auxiliary nodes here */
    Assert!(!IsA(node, T_PlaceHolderVar));
    Assert!(!IsA(node, T_PlanRowMark));
    Assert!(!IsA(node, T_SpecialJoinInfo));
    Assert!(!IsA(node, T_AppendRelInfo));
    Assert!(!IsA(node, T_PlaceHolderInfo));
    Assert!(!IsA(node, T_MinMaxAggInfo));

    if IsA(node, T_Query) {
        /* Recurse into subselects */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(node as *mut Query, rangeTableEntry_used_walker, context, 0);
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, rangeTableEntry_used_walker, context)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rangeTableEntry_used(
    node: *mut Node,
    rt_index: c_int,
    sublevels_up: c_int,
) -> bool {
    /* uninitialized in the C */
    let mut context: rangeTableEntry_used_context = core::mem::zeroed();

    context.rt_index = rt_index;
    context.sublevels_up = sublevels_up;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    query_or_expression_tree_walker(node, rangeTableEntry_used_walker, &raw mut context, 0)
}

/*
 * If the given Query is an INSERT ... SELECT construct, extract and
 * return the sub-Query node that represents the SELECT part.  Otherwise
 * return the given Query.
 *
 * If subquery_ptr is not NULL, then *subquery_ptr is set to the location
 * of the link to the SELECT subquery inside parsetree, or NULL if not an
 * INSERT ... SELECT.
 *
 * This is a hack needed because transformations on INSERT ... SELECTs that
 * appear in rule actions should be applied to the source SELECT, not to the
 * INSERT part.  Perhaps this can be cleaned up with redesigned querytrees.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getInsertSelectQuery(
    parsetree: *mut Query,
    subquery_ptr: *mut *mut *mut Query,
) -> *mut Query {
    pg_func!(getInsertSelectQuery);
    let selectquery: *mut Query;
    let selectrte: *mut RangeTblEntry;
    let rtr: *mut RangeTblRef;

    if !subquery_ptr.is_null() {
        *subquery_ptr = null_mut();
    }

    if parsetree.is_null() {
        return parsetree;
    }
    if (*parsetree).commandType != CMD_INSERT {
        return parsetree;
    }

    /*
     * Currently, this is ONLY applied to rule-action queries, and so we
     * expect to find the OLD and NEW placeholder entries in the given query.
     * If they're not there, it must be an INSERT/SELECT in which they've been
     * pushed down to the SELECT.
     */
    if list_length((*parsetree).rtable) >= 2
        && strcmp(
            (*(*rt_fetch(PRS2_OLD_VARNO, (*parsetree).rtable)).eref).aliasname,
            c"old".as_ptr(),
        ) == 0
        && strcmp(
            (*(*rt_fetch(PRS2_NEW_VARNO, (*parsetree).rtable)).eref).aliasname,
            c"new".as_ptr(),
        ) == 0
    {
        return parsetree;
    }
    Assert!(!(*parsetree).jointree.is_null() && IsA((*parsetree).jointree, T_FromExpr));
    if list_length((*(*parsetree).jointree).fromlist) != 1 {
        elog!(ERROR, "expected to find SELECT subquery");
    }
    rtr = *linitial((*(*parsetree).jointree).fromlist) as *mut RangeTblRef;
    if !IsA(rtr, T_RangeTblRef) {
        elog!(ERROR, "expected to find SELECT subquery");
    }
    selectrte = rt_fetch((*rtr).rtindex, (*parsetree).rtable);
    if !((*selectrte).rtekind == RTE_SUBQUERY
        && !(*selectrte).subquery.is_null()
        && IsA((*selectrte).subquery, T_Query)
        && (*(*selectrte).subquery).commandType == CMD_SELECT)
    {
        elog!(ERROR, "expected to find SELECT subquery");
    }
    selectquery = (*selectrte).subquery;
    if list_length((*selectquery).rtable) >= 2
        && strcmp(
            (*(*rt_fetch(PRS2_OLD_VARNO, (*selectquery).rtable)).eref).aliasname,
            c"old".as_ptr(),
        ) == 0
        && strcmp(
            (*(*rt_fetch(PRS2_NEW_VARNO, (*selectquery).rtable)).eref).aliasname,
            c"new".as_ptr(),
        ) == 0
    {
        if !subquery_ptr.is_null() {
            *subquery_ptr = &raw mut (*selectrte).subquery;
        }
        return selectquery;
    }
    elog!(ERROR, "could not find rule placeholders");
    /* return NULL;  not reached */
}

/*
 * Add the given qualifier condition to the query's WHERE clause
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddQual(parsetree: *mut Query, qual: *mut Node) {
    pg_func!(AddQual);
    let copy: *mut Node;

    if qual.is_null() {
        return;
    }

    if (*parsetree).commandType == CMD_UTILITY {
        /*
         * There's noplace to put the qual on a utility statement.
         *
         * If it's a NOTIFY, silently ignore the qual; this means that the
         * NOTIFY will execute, whether or not there are any qualifying rows.
         * While clearly wrong, this is much more useful than refusing to
         * execute the rule at all, and extra NOTIFY events are harmless for
         * typical uses of NOTIFY.
         *
         * If it isn't a NOTIFY, error out, since unconditional execution of
         * other utility stmts is unlikely to be wanted.  (This case is not
         * currently allowed anyway, but keep the test for safety.)
         */
        if !(*parsetree).utilityStmt.is_null() && IsA((*parsetree).utilityStmt, T_NotifyStmt) {
            return;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("conditional utility statements are not implemented")
            );
        }
    }

    if !(*parsetree).setOperations.is_null() {
        /*
         * There's noplace to put the qual on a setop statement, either. (This
         * could be fixed, but right now the planner simply ignores any qual
         * condition on a setop query.)
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("conditional UNION/INTERSECT/EXCEPT statements are not implemented")
        );
    }

    /* INTERSECT wants the original, but we need to copy - Jan */
    copy = copyObject(qual);

    (*(*parsetree).jointree).quals = make_and_qual((*(*parsetree).jointree).quals, copy);

    /*
     * We had better not have stuck an aggregate into the WHERE clause.
     */
    Assert!(!contain_aggs_of_level(copy, 0));

    /*
     * Make sure query is marked correctly if added qual has sublinks. Need
     * not search qual when query is already marked.
     */
    if !(*parsetree).hasSubLinks {
        (*parsetree).hasSubLinks = checkExprHasSubLink(copy);
    }
}

/*
 * Invert the given clause and add it to the WHERE qualifications of the
 * given querytree.  Inversion means "x IS NOT TRUE", not just "NOT x",
 * else we will do the wrong thing when x evaluates to NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddInvertedQual(parsetree: *mut Query, qual: *mut Node) {
    let invqual: *mut BooleanTest;

    if qual.is_null() {
        return;
    }

    /* Need not copy input qual, because AddQual will... */
    invqual = makeNode::<BooleanTest>(T_BooleanTest);
    (*invqual).arg = qual as *mut Expr;
    (*invqual).booltesttype = IS_NOT_TRUE;
    (*invqual).location = -1;

    AddQual(parsetree, invqual as *mut Node);
}

/*
 * add_nulling_relids() finds Vars and PlaceHolderVars that belong to any
 * of the target_relids, and adds added_relids to their varnullingrels
 * and phnullingrels fields.  If target_relids is NULL, all level-zero
 * Vars and PHVs are modified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_nulling_relids(
    node: *mut Node,
    target_relids: *const Bitmapset,
    added_relids: *const Bitmapset,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: add_nulling_relids_context = core::mem::zeroed();

    context.target_relids = target_relids;
    context.added_relids = added_relids;
    context.sublevels_up = 0;
    query_or_expression_tree_mutator(node, add_nulling_relids_mutator, &raw mut context, 0)
}

unsafe extern "C" fn add_nulling_relids_mutator(
    node: *mut Node,
    context: *mut add_nulling_relids_context,
) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let mut var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == (*context).sublevels_up as Index
            && ((*context).target_relids.is_null()
                || bms_is_member((*var).varno, (*context).target_relids))
        {
            let newnullingrels: Relids = bms_union((*var).varnullingrels, (*context).added_relids);

            /* Copy the Var ... */
            var = copyObject(var);
            /* ... and replace the copy's varnullingrels field */
            (*var).varnullingrels = newnullingrels;
            return var as *mut Node;
        }
        /* Otherwise fall through to copy the Var normally */
    } else if IsA(node, T_PlaceHolderVar) {
        let mut phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        if (*phv).phlevelsup == (*context).sublevels_up as Index
            && ((*context).target_relids.is_null()
                || bms_overlap((*phv).phrels, (*context).target_relids))
        {
            let newnullingrels: Relids = bms_union((*phv).phnullingrels, (*context).added_relids);

            /*
             * We don't modify the contents of the PHV's expression, only add
             * to phnullingrels.  This corresponds to assuming that the PHV
             * will be evaluated at the same level as before, then perhaps be
             * nulled as it bubbles up.  Hence, just flat-copy the node ...
             */
            phv = makeNode::<PlaceHolderVar>(T_PlaceHolderVar);
            memcpy(
                phv as *mut c_void,
                node as *const c_void,
                size_of::<PlaceHolderVar>() as _,
            );
            /* ... and replace the copy's phnullingrels field */
            (*phv).phnullingrels = newnullingrels;
            return phv as *mut Node;
        }
        /* Otherwise fall through to copy the PlaceHolderVar normally */
    } else if IsA(node, T_Query) {
        /* Recurse into RTE or sublink subquery */
        let newnode: *mut Query;

        (*context).sublevels_up += 1;
        newnode = query_tree_mutator(node as *mut Query, add_nulling_relids_mutator, context, 0);
        (*context).sublevels_up -= 1;
        return newnode as *mut Node;
    }
    expression_tree_mutator(node, add_nulling_relids_mutator, context)
}

/*
 * remove_nulling_relids() removes mentions of the specified RT index(es)
 * in Var.varnullingrels and PlaceHolderVar.phnullingrels fields within
 * the given expression, except in nodes belonging to rels listed in
 * except_relids.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn remove_nulling_relids(
    node: *mut Node,
    removable_relids: *const Bitmapset,
    except_relids: *const Bitmapset,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: remove_nulling_relids_context = core::mem::zeroed();

    context.removable_relids = removable_relids;
    context.except_relids = except_relids;
    context.sublevels_up = 0;
    query_or_expression_tree_mutator(node, remove_nulling_relids_mutator, &raw mut context, 0)
}

unsafe extern "C" fn remove_nulling_relids_mutator(
    node: *mut Node,
    context: *mut remove_nulling_relids_context,
) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let mut var: *mut Var = node as *mut Var;

        if (*var).varlevelsup == (*context).sublevels_up as Index
            && !bms_is_member((*var).varno, (*context).except_relids)
            && bms_overlap((*var).varnullingrels, (*context).removable_relids)
        {
            /* Copy the Var ... */
            var = copyObject(var);
            /* ... and replace the copy's varnullingrels field */
            (*var).varnullingrels =
                bms_difference((*var).varnullingrels, (*context).removable_relids);
            return var as *mut Node;
        }
        /* Otherwise fall through to copy the Var normally */
    } else if IsA(node, T_PlaceHolderVar) {
        let mut phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        if (*phv).phlevelsup == (*context).sublevels_up as Index
            && !bms_overlap((*phv).phrels, (*context).except_relids)
        {
            /*
             * Note: it might seem desirable to remove the PHV altogether if
             * phnullingrels goes to empty.  Currently we dare not do that
             * because we use PHVs in some cases to enforce separate identity
             * of subexpressions; see wrap_option usages in prepjointree.c.
             */
            /* Copy the PlaceHolderVar and mutate what's below ... */
            phv = expression_tree_mutator(node, remove_nulling_relids_mutator, context)
                as *mut PlaceHolderVar;
            /* ... and replace the copy's phnullingrels field */
            (*phv).phnullingrels =
                bms_difference((*phv).phnullingrels, (*context).removable_relids);
            /* We must also update phrels, if it contains a removable RTI */
            (*phv).phrels = bms_difference((*phv).phrels, (*context).removable_relids);
            Assert!(!bms_is_empty((*phv).phrels));
            return phv as *mut Node;
        }
        /* Otherwise fall through to copy the PlaceHolderVar normally */
    } else if IsA(node, T_Query) {
        /* Recurse into RTE or sublink subquery */
        let newnode: *mut Query;

        (*context).sublevels_up += 1;
        newnode = query_tree_mutator(
            node as *mut Query,
            remove_nulling_relids_mutator,
            context,
            0,
        );
        (*context).sublevels_up -= 1;
        return newnode as *mut Node;
    }
    expression_tree_mutator(node, remove_nulling_relids_mutator, context)
}

/*
 * replace_rte_variables() finds all Vars in an expression tree
 * that reference a particular RTE, and replaces them with substitute
 * expressions obtained from a caller-supplied callback function.
 *
 * When invoking replace_rte_variables on a portion of a Query, pass the
 * address of the containing Query's hasSubLinks field as outer_hasSubLinks.
 * Otherwise, pass NULL, but inserting a SubLink into a non-Query expression
 * will then cause an error.
 *
 * Note: the business with inserted_sublink is needed to update hasSubLinks
 * in subqueries when the replacement adds a subquery inside a subquery.
 * Messy, isn't it?  We do not need to do similar pushups for hasAggs,
 * because it isn't possible for this transformation to insert a level-zero
 * aggregate reference into a subquery --- it could only insert outer aggs.
 * Likewise for hasWindowFuncs.
 *
 * Note: usually, we'd not expose the mutator function or context struct
 * for a function like this.  We do so because callbacks often find it
 * convenient to recurse directly to the mutator on sub-expressions of
 * what they will return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_rte_variables(
    node: *mut Node,
    target_varno: c_int,
    sublevels_up: c_int,
    callback: replace_rte_variables_callback,
    callback_arg: *mut c_void,
    outer_hasSubLinks: *mut bool,
) -> *mut Node {
    pg_func!(replace_rte_variables);
    let result: *mut Node;
    /* uninitialized in the C */
    let mut context: replace_rte_variables_context = core::mem::zeroed();

    context.callback = callback;
    context.callback_arg = callback_arg;
    context.target_varno = target_varno;
    context.sublevels_up = sublevels_up;

    /*
     * We try to initialize inserted_sublink to true if there is no need to
     * detect new sublinks because the query already has some.
     */
    if !node.is_null() && IsA(node, T_Query) {
        context.inserted_sublink = (*(node as *mut Query)).hasSubLinks;
    } else if !outer_hasSubLinks.is_null() {
        context.inserted_sublink = *outer_hasSubLinks;
    } else {
        context.inserted_sublink = false;
    }

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    result =
        query_or_expression_tree_mutator(node, replace_rte_variables_mutator, &raw mut context, 0);

    if context.inserted_sublink {
        if !result.is_null() && IsA(result, T_Query) {
            (*(result as *mut Query)).hasSubLinks = true;
        } else if !outer_hasSubLinks.is_null() {
            *outer_hasSubLinks = true;
        } else {
            elog!(
                ERROR,
                "replace_rte_variables inserted a SubLink, but has noplace to record it"
            );
        }
    }

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_rte_variables_mutator(
    node: *mut Node,
    context: *mut replace_rte_variables_context,
) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varno == (*context).target_varno
            && (*var).varlevelsup == (*context).sublevels_up as Index
        {
            /* Found a matching variable, make the substitution */
            let newnode: *mut Node;

            newnode = (*context).callback.unwrap_unchecked()(var, context);
            /* Detect if we are adding a sublink to query */
            if !(*context).inserted_sublink {
                (*context).inserted_sublink = checkExprHasSubLink(newnode);
            }
            return newnode;
        }
        /* otherwise fall through to copy the var normally */
    } else if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        let newnode: *mut Query;
        let save_inserted_sublink: bool;

        (*context).sublevels_up += 1;
        save_inserted_sublink = (*context).inserted_sublink;
        (*context).inserted_sublink = (*(node as *mut Query)).hasSubLinks;
        newnode = query_tree_mutator(
            node as *mut Query,
            replace_rte_variables_mutator,
            context,
            0,
        );
        (*newnode).hasSubLinks |= (*context).inserted_sublink;
        (*context).inserted_sublink = save_inserted_sublink;
        (*context).sublevels_up -= 1;
        return newnode as *mut Node;
    }
    expression_tree_mutator(node, replace_rte_variables_mutator, context)
}

/*
 * map_variable_attnos() finds all user-column Vars in an expression tree
 * that reference a particular RTE, and adjusts their varattnos according
 * to the given mapping array (varattno n is replaced by attno_map[n-1]).
 * Vars for system columns are not modified.
 *
 * A zero in the mapping array represents a dropped column, which should not
 * appear in the expression.
 *
 * If the expression tree contains a whole-row Var for the target RTE,
 * *found_whole_row is set to true.  In addition, if to_rowtype is
 * not InvalidOid, we replace the Var with a Var of that vartype, inserting
 * a ConvertRowtypeExpr to map back to the rowtype expected by the expression.
 * (Therefore, to_rowtype had better be a child rowtype of the rowtype of the
 * RTE we're changing references to.)  Callers that don't provide to_rowtype
 * should report an error if *found_whole_row is true; we don't do that here
 * because we don't know exactly what wording for the error message would
 * be most appropriate.  The caller will be aware of the context.
 *
 * This could be built using replace_rte_variables and a callback function,
 * but since we don't ever need to insert sublinks, replace_rte_variables is
 * overly complicated.
 */

#[repr(C)]
struct map_variable_attnos_context {
    target_varno: c_int,        /* RTE index to search for */
    sublevels_up: c_int,        /* (current) nesting depth */
    attno_map: *const AttrMap,  /* map array for user attnos */
    to_rowtype: Oid,            /* change whole-row Vars to this type */
    found_whole_row: *mut bool, /* output flag */
}

unsafe extern "C" fn map_variable_attnos_mutator(
    node: *mut Node,
    context: *mut map_variable_attnos_context,
) -> *mut Node {
    pg_func!(map_variable_attnos_mutator);
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        if (*var).varno == (*context).target_varno
            && (*var).varlevelsup == (*context).sublevels_up as Index
        {
            /* Found a matching variable, make the substitution */
            let newvar: *mut Var = palloc_object::<Var>();
            let attno: c_int = (*var).varattno as c_int;

            *newvar = *var; /* initially copy all fields of the Var */

            if attno > 0 {
                /* user-defined column, replace attno */
                if attno > (*(*context).attno_map).maplen
                    || *(*(*context).attno_map).attnums.offset((attno - 1) as isize) as c_int == 0
                {
                    elog!(
                        ERROR,
                        "unexpected varattno %d in expression to be mapped",
                        attno
                    );
                }
                (*newvar).varattno = *(*(*context).attno_map).attnums.offset((attno - 1) as isize);
                /* If the syntactic referent is same RTE, fix it too */
                if (*newvar).varnosyn == (*context).target_varno as Index {
                    (*newvar).varattnosyn = (*newvar).varattno;
                }
            } else if attno == 0 {
                /* whole-row variable, warn caller */
                *(*context).found_whole_row = true;

                /* If the caller expects us to convert the Var, do so. */
                if OidIsValid((*context).to_rowtype) && (*context).to_rowtype != (*var).vartype {
                    let r: *mut ConvertRowtypeExpr;

                    /* This certainly won't work for a RECORD variable. */
                    Assert!((*var).vartype != RECORDOID as Oid);

                    /* Var itself is changed to the requested type. */
                    (*newvar).vartype = (*context).to_rowtype;

                    /*
                     * Add a conversion node on top to convert back to the
                     * original type expected by the expression.
                     */
                    r = makeNode::<ConvertRowtypeExpr>(T_ConvertRowtypeExpr);
                    (*r).arg = newvar as *mut Expr;
                    (*r).resulttype = (*var).vartype;
                    (*r).convertformat = COERCE_IMPLICIT_CAST;
                    (*r).location = -1;

                    return r as *mut Node;
                }
            }
            return newvar as *mut Node;
        }
        /* otherwise fall through to copy the var normally */
    } else if IsA(node, T_ConvertRowtypeExpr) {
        let r: *mut ConvertRowtypeExpr = node as *mut ConvertRowtypeExpr;
        let var: *mut Var = (*r).arg as *mut Var;

        /*
         * If this is coercing a whole-row Var that we need to convert, then
         * just convert the Var without adding an extra ConvertRowtypeExpr.
         * Effectively we're simplifying var::parenttype::grandparenttype into
         * just var::grandparenttype.  This avoids building stacks of CREs if
         * this function is applied repeatedly.
         */
        if IsA(var, T_Var)
            && (*var).varno == (*context).target_varno
            && (*var).varlevelsup == (*context).sublevels_up as Index
            && (*var).varattno == 0
            && OidIsValid((*context).to_rowtype)
            && (*context).to_rowtype != (*var).vartype
        {
            let newnode: *mut ConvertRowtypeExpr;
            let newvar: *mut Var = palloc_object::<Var>();

            /* whole-row variable, warn caller */
            *(*context).found_whole_row = true;

            *newvar = *var; /* initially copy all fields of the Var */

            /* This certainly won't work for a RECORD variable. */
            Assert!((*var).vartype != RECORDOID as Oid);

            /* Var itself is changed to the requested type. */
            (*newvar).vartype = (*context).to_rowtype;

            newnode = palloc_object::<ConvertRowtypeExpr>();
            *newnode = *r; /* initially copy all fields of the CRE */
            (*newnode).arg = newvar as *mut Expr;

            return newnode as *mut Node;
        }
        /* otherwise fall through to process the expression normally */
    } else if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        let newnode: *mut Query;

        (*context).sublevels_up += 1;
        newnode = query_tree_mutator(node as *mut Query, map_variable_attnos_mutator, context, 0);
        (*context).sublevels_up -= 1;
        return newnode as *mut Node;
    }
    expression_tree_mutator(node, map_variable_attnos_mutator, context)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn map_variable_attnos(
    node: *mut Node,
    target_varno: c_int,
    sublevels_up: c_int,
    attno_map: *const AttrMap,
    to_rowtype: Oid,
    found_whole_row: *mut bool,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: map_variable_attnos_context = core::mem::zeroed();

    context.target_varno = target_varno;
    context.sublevels_up = sublevels_up;
    context.attno_map = attno_map;
    context.to_rowtype = to_rowtype;
    context.found_whole_row = found_whole_row;

    *found_whole_row = false;

    /*
     * Must be prepared to start with a Query or a bare expression tree; if
     * it's a Query, we don't want to increment sublevels_up.
     */
    query_or_expression_tree_mutator(node, map_variable_attnos_mutator, &raw mut context, 0)
}

/*
 * ReplaceVarsFromTargetList - replace Vars with items from a targetlist
 *
 * Vars matching target_varno and sublevels_up are replaced by the
 * entry with matching resno from targetlist, if there is one.
 *
 * If there is no matching resno for such a Var, the action depends on the
 * nomatch_option:
 *	REPLACEVARS_REPORT_ERROR: throw an error
 *	REPLACEVARS_CHANGE_VARNO: change Var's varno to nomatch_varno
 *	REPLACEVARS_SUBSTITUTE_NULL: replace Var with a NULL Const of same type
 *
 * The caller must also provide target_rte, the RTE describing the target
 * relation.  This is needed to handle whole-row Vars referencing the target.
 * We expand such Vars into RowExpr constructs.
 *
 * In addition, for INSERT/UPDATE/DELETE/MERGE queries, the caller must
 * provide result_relation, the index of the result relation in the rewritten
 * query.  This is needed to handle OLD/NEW RETURNING list Vars referencing
 * target_varno.  When such Vars are expanded, their varreturningtype is
 * copied onto any replacement Vars referencing result_relation.  In addition,
 * if the replacement expression from the targetlist is not simply a Var
 * referencing result_relation, it is wrapped in a ReturningExpr node (causing
 * the executor to return NULL if the OLD/NEW row doesn't exist).
 *
 * Note that ReplaceVarFromTargetList always generates the replacement
 * expression with varlevelsup = 0.  The caller is responsible for adjusting
 * the varlevelsup if needed.  This simplifies the caller's life if it wants to
 * cache the replacement expressions.
 *
 * outer_hasSubLinks works the same as for replace_rte_variables().
 */

#[repr(C)]
struct ReplaceVarsFromTargetList_context {
    target_rte: *mut RangeTblEntry,
    targetlist: *mut List,
    result_relation: c_int,
    nomatch_option: ReplaceVarsNoMatchOption,
    nomatch_varno: c_int,
}

unsafe extern "C" fn ReplaceVarsFromTargetList_callback(
    var: *const Var,
    context: *mut replace_rte_variables_context,
) -> *mut Node {
    let rcon: *mut ReplaceVarsFromTargetList_context =
        (*context).callback_arg as *mut ReplaceVarsFromTargetList_context;
    let newnode: *mut Node;

    newnode = ReplaceVarFromTargetList(
        var,
        (*rcon).target_rte,
        (*rcon).targetlist,
        (*rcon).result_relation,
        (*rcon).nomatch_option,
        (*rcon).nomatch_varno,
    );

    /* Must adjust varlevelsup if replaced Var is within a subquery */
    if (*var).varlevelsup > 0 {
        IncrementVarSublevelsUp(newnode, (*var).varlevelsup as c_int, 0);
    }

    newnode
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplaceVarFromTargetList(
    var: *const Var,
    target_rte: *mut RangeTblEntry,
    targetlist: *mut List,
    result_relation: c_int,
    nomatch_option: ReplaceVarsNoMatchOption,
    nomatch_varno: c_int,
) -> *mut Node {
    pg_func!(ReplaceVarFromTargetList);
    let tle: *mut TargetEntry;

    if (*var).varattno as c_int == InvalidAttrNumber {
        /* Must expand whole-tuple reference into RowExpr */
        let rowexpr: *mut RowExpr;
        let mut colnames: *mut List = null_mut();
        let mut fields: *mut List = null_mut();
        let mut lc: *mut ListCell;

        /*
         * If generating an expansion for a var of a named rowtype (ie, this
         * is a plain relation RTE), then we must include dummy items for
         * dropped columns.  If the var is RECORD (ie, this is a JOIN), then
         * omit dropped columns.  In the latter case, attach column names to
         * the RowExpr for use of the executor and ruleutils.c.
         *
         * In order to be able to cache the results, we always generate the
         * expansion with varlevelsup = 0.  The caller is responsible for
         * adjusting it if needed.
         *
         * The varreturningtype is copied onto each individual field Var, so
         * that it is handled correctly when we recurse.
         */
        expandRTE(
            target_rte,
            (*var).varno,
            0, /* not varlevelsup */
            (*var).varreturningtype,
            (*var).location,
            (*var).vartype != RECORDOID as Oid,
            &raw mut colnames,
            &raw mut fields,
        );
        rowexpr = makeNode::<RowExpr>(T_RowExpr);
        /* the fields will be set below */
        (*rowexpr).args = NIL;
        (*rowexpr).row_typeid = (*var).vartype;
        (*rowexpr).row_format = COERCE_IMPLICIT_CAST;
        (*rowexpr).colnames = if (*var).vartype == RECORDOID as Oid {
            colnames
        } else {
            NIL
        };
        (*rowexpr).location = (*var).location;
        /* Adjust the generated per-field Vars... */
        foreach!(lc, fields, {
            let mut field: *mut Node = *lfirst(lc) as *mut Node;

            if !field.is_null() && IsA(field, T_Var) {
                field = ReplaceVarFromTargetList(
                    field as *mut Var,
                    target_rte,
                    targetlist,
                    result_relation,
                    nomatch_option,
                    nomatch_varno,
                );
            }
            (*rowexpr).args = lappend((*rowexpr).args, field as *mut c_void);
        });

        /* Wrap it in a ReturningExpr, if needed, per comments above */
        if (*var).varreturningtype != VAR_RETURNING_DEFAULT {
            let rexpr: *mut ReturningExpr = makeNode::<ReturningExpr>(T_ReturningExpr);

            (*rexpr).retlevelsup = 0;
            (*rexpr).retold = (*var).varreturningtype == VAR_RETURNING_OLD;
            (*rexpr).retexpr = rowexpr as *mut Expr;

            return rexpr as *mut Node;
        }

        return rowexpr as *mut Node;
    }

    /* Normal case referencing one targetlist element */
    tle = get_tle_by_resno(targetlist, (*var).varattno);

    if tle.is_null() || (*tle).resjunk {
        /* Failed to find column in targetlist */
        match nomatch_option {
            REPLACEVARS_REPORT_ERROR => { /* fall through, throw error below */ }

            REPLACEVARS_CHANGE_VARNO => {
                let newvar: *mut Var = copyObject(var);

                (*newvar).varno = nomatch_varno;
                (*newvar).varlevelsup = 0;
                /* we leave the syntactic referent alone */
                return newvar as *mut Node;
            }

            REPLACEVARS_SUBSTITUTE_NULL => {
                /*
                 * If Var is of domain type, we must add a CoerceToDomain
                 * node, in case there is a NOT NULL domain constraint.
                 */
                let mut vartyplen: int16 = 0;
                let mut vartypbyval: bool = false;

                get_typlenbyval((*var).vartype, &raw mut vartyplen, &raw mut vartypbyval);
                return coerce_null_to_domain(
                    (*var).vartype,
                    (*var).vartypmod,
                    (*var).varcollid,
                    vartyplen as c_int,
                    vartypbyval,
                );
            }
            _ => {}
        }
        elog!(
            ERROR,
            "could not find replacement targetlist entry for attno %d",
            (*var).varattno as c_int
        );
        /* return NULL;  keep compiler quiet */
    } else {
        /* Make a copy of the tlist item to return */
        let mut newnode: *mut Expr = copyObject((*tle).expr);

        /*
         * Check to see if the tlist item contains a PARAM_MULTIEXPR Param,
         * and throw error if so.  This case could only happen when expanding
         * an ON UPDATE rule's NEW variable and the referenced tlist item in
         * the original UPDATE command is part of a multiple assignment. There
         * seems no practical way to handle such cases without multiple
         * evaluation of the multiple assignment's sub-select, which would
         * create semantic oddities that users of rules would probably prefer
         * not to cope with.  So treat it as an unimplemented feature.
         */
        if contains_multiexpr_param(newnode as *mut Node, null_mut()) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "NEW variables in ON UPDATE rules cannot reference columns that are part of a multiple assignment in the subject UPDATE command"
                )
            );
        }

        /* Handle any OLD/NEW RETURNING list Vars */
        if (*var).varreturningtype != VAR_RETURNING_DEFAULT {
            /*
             * Copy varreturningtype onto any Vars in the tlist item that
             * refer to result_relation (which had better be non-zero).
             */
            if result_relation == 0 {
                elog!(
                    ERROR,
                    "variable returning old/new found outside RETURNING list"
                );
            }

            SetVarReturningType(
                newnode as *mut Node,
                result_relation,
                0,
                (*var).varreturningtype,
            );

            /* Wrap it in a ReturningExpr, if needed, per comments above */
            if !IsA(newnode, T_Var)
                || (*(newnode as *mut Var)).varno != result_relation
                || (*(newnode as *mut Var)).varlevelsup != 0
            {
                let rexpr: *mut ReturningExpr = makeNode::<ReturningExpr>(T_ReturningExpr);

                (*rexpr).retlevelsup = 0;
                (*rexpr).retold = (*var).varreturningtype == VAR_RETURNING_OLD;
                (*rexpr).retexpr = newnode;

                newnode = rexpr as *mut Expr;
            }
        }

        newnode as *mut Node
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplaceVarsFromTargetList(
    node: *mut Node,
    target_varno: c_int,
    sublevels_up: c_int,
    target_rte: *mut RangeTblEntry,
    targetlist: *mut List,
    result_relation: c_int,
    nomatch_option: ReplaceVarsNoMatchOption,
    nomatch_varno: c_int,
    outer_hasSubLinks: *mut bool,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: ReplaceVarsFromTargetList_context = core::mem::zeroed();

    context.target_rte = target_rte;
    context.targetlist = targetlist;
    context.result_relation = result_relation;
    context.nomatch_option = nomatch_option;
    context.nomatch_varno = nomatch_varno;

    replace_rte_variables(
        node,
        target_varno,
        sublevels_up,
        Some(ReplaceVarsFromTargetList_callback),
        &raw mut context as *mut c_void,
        outer_hasSubLinks,
    )
}
