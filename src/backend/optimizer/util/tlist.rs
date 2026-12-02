/*-------------------------------------------------------------------------
 *
 * tlist.rs
 *	  Target list manipulation routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/tlist.rs
 *
 * Ported from tlist.c.
 *
 * Port notes.
 *
 * split_pathtarget_walker is passed to expression_tree_walker through a C
 * function pointer, so it has the C ABI.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(tlist_member(_, _));
pg_check_decl!(add_to_flat_tlist(_, _));
pg_check_decl!(get_tlist_exprs(_, _));
pg_check_decl!(count_nonjunk_tlist_entries(_));
pg_check_decl!(tlist_same_exprs(_, _));
pg_check_decl!(tlist_same_datatypes(_, _, _));
pg_check_decl!(tlist_same_collations(_, _, _));
pg_check_decl!(apply_tlist_labeling(_, _));
pg_check_decl!(get_sortgroupref_tle(_, _));
pg_check_decl!(get_sortgroupclause_tle(_, _));
pg_check_decl!(get_sortgroupclause_expr(_, _));
pg_check_decl!(get_sortgrouplist_exprs(_, _));
pg_check_decl!(get_sortgroupref_clause(_, _));
pg_check_decl!(get_sortgroupref_clause_noerr(_, _));
pg_check_decl!(extract_grouping_ops(_));
pg_check_decl!(extract_grouping_collations(_, _));
pg_check_decl!(extract_grouping_cols(_, _));
pg_check_decl!(grouping_is_sortable(_));
pg_check_decl!(grouping_is_hashable(_));
pg_check_decl!(make_pathtarget_from_tlist(_));
pg_check_decl!(make_tlist_from_pathtarget(_));
pg_check_decl!(copy_pathtarget(_));
pg_check_decl!(create_empty_pathtarget());
pg_check_decl!(add_column_to_pathtarget(_, _, _));
pg_check_decl!(add_new_column_to_pathtarget(_, _));
pg_check_decl!(add_new_columns_to_pathtarget(_, _));
pg_check_decl!(apply_pathtarget_labeling_to_tlist(_, _));
pg_check_decl!(split_pathtarget_at_srfs(_, _, _, _, _));
pg_check_decl!(split_pathtarget_at_srfs_grouping(_, _, _, _, _));

/*
 * Test if an expression node represents a SRF call.  Beware multiple eval!
 *
 * Please note that this is only meant for use in split_pathtarget_at_srfs();
 * if you use it anywhere else, your code is almost certainly wrong for SRFs
 * nested within expressions.  Use expression_returns_set() instead.
 */
unsafe fn IS_SRF_CALL(node: *mut Node) -> bool {
    (IsA(node, T_FuncExpr) && (*(node as *mut FuncExpr)).funcretset)
        || (IsA(node, T_OpExpr) && (*(node as *mut OpExpr)).opretset)
}

/*
 * Data structures for split_pathtarget_at_srfs().  To preserve the identity
 * of sortgroupref items even if they are textually equal(), what we track is
 * not just bare expressions but expressions plus their sortgroupref indexes.
 */
#[repr(C)]
struct split_pathtarget_item {
    expr: *mut Node,     /* some subexpression of a PathTarget */
    sortgroupref: Index, /* its sortgroupref, or 0 if none */
}

#[repr(C)]
struct split_pathtarget_context {
    root: *mut PlannerInfo,
    is_grouping_target: bool, /* true if processing grouping target */
    /* This is a List of bare expressions: */
    input_target_exprs: *mut List, /* exprs available from input */
    /* These are Lists of Lists of split_pathtarget_items: */
    level_srfs: *mut List,       /* SRF exprs to evaluate at each level */
    level_input_vars: *mut List, /* input vars needed at each level */
    level_input_srfs: *mut List, /* input SRFs needed at each level */
    /* These are Lists of split_pathtarget_items: */
    current_input_vars: *mut List, /* vars needed in current subexpr */
    current_input_srfs: *mut List, /* SRFs needed in current subexpr */
    /* Auxiliary data for current split_pathtarget_walker traversal: */
    current_depth: c_int, /* max SRF depth in current subexpr */
    current_sgref: Index, /* current subexpr's sortgroupref, or 0 */
}

/* sizes and offsets of the private structs, as the C compiler lays them out */
const _: () = {
    assert!(size_of::<split_pathtarget_item>() == 16);
    assert!(offset_of!(split_pathtarget_item, expr) == 0);
    assert!(offset_of!(split_pathtarget_item, sortgroupref) == 8);
    assert!(size_of::<split_pathtarget_context>() == 72);
    assert!(offset_of!(split_pathtarget_context, root) == 0);
    assert!(offset_of!(split_pathtarget_context, is_grouping_target) == 8);
    assert!(offset_of!(split_pathtarget_context, input_target_exprs) == 16);
    assert!(offset_of!(split_pathtarget_context, level_srfs) == 24);
    assert!(offset_of!(split_pathtarget_context, level_input_vars) == 32);
    assert!(offset_of!(split_pathtarget_context, level_input_srfs) == 40);
    assert!(offset_of!(split_pathtarget_context, current_input_vars) == 48);
    assert!(offset_of!(split_pathtarget_context, current_input_srfs) == 56);
    assert!(offset_of!(split_pathtarget_context, current_depth) == 64);
    assert!(offset_of!(split_pathtarget_context, current_sgref) == 68);
};

/*****************************************************************************
 *		Target list creation and searching utilities
 *****************************************************************************/

/*
 * tlist_member
 *	  Finds the (first) member of the given tlist whose expression is
 *	  equal() to the given expression.  Result is NULL if no such member.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tlist_member(node: *mut Expr, targetlist: *mut List) -> *mut TargetEntry {
    let mut temp: *mut ListCell;

    foreach!(temp, targetlist, {
        let tlentry: *mut TargetEntry = *lfirst(temp) as *mut TargetEntry;

        if equal(node as *const c_void, (*tlentry).expr as *const c_void) {
            return tlentry;
        }
    });
    null_mut()
}

/*
 * tlist_member_match_var
 *	  Same as above, except that we match the provided Var on the basis
 *	  of varno/varattno/varlevelsup/vartype only, rather than full equal().
 *
 * This is needed in some cases where we can't be sure of an exact typmod
 * match.  For safety, though, we insist on vartype match.
 */
unsafe fn tlist_member_match_var(var: *mut Var, targetlist: *mut List) -> *mut TargetEntry {
    let mut temp: *mut ListCell;

    foreach!(temp, targetlist, {
        let tlentry: *mut TargetEntry = *lfirst(temp) as *mut TargetEntry;
        let tlvar: *mut Var = (*tlentry).expr as *mut Var;

        if tlvar.is_null() || !IsA(tlvar, T_Var) {
            continue;
        }
        if (*var).varno == (*tlvar).varno
            && (*var).varattno == (*tlvar).varattno
            && (*var).varlevelsup == (*tlvar).varlevelsup
            && (*var).vartype == (*tlvar).vartype
        {
            return tlentry;
        }
    });
    null_mut()
}

/*
 * add_to_flat_tlist
 *		Add more items to a flattened tlist (if they're not already in it)
 *
 * 'tlist' is the flattened tlist
 * 'exprs' is a list of expressions (usually, but not necessarily, Vars)
 *
 * Returns the extended tlist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_to_flat_tlist(mut tlist: *mut List, exprs: *mut List) -> *mut List {
    let mut next_resno: c_int = list_length(tlist) + 1;
    let mut lc: *mut ListCell;

    foreach!(lc, exprs, {
        let expr: *mut Expr = *lfirst(lc) as *mut Expr;

        if tlist_member(expr, tlist).is_null() {
            let tle: *mut TargetEntry;

            /* next_resno++: the old value is passed, the increment is not seen */
            tle = makeTargetEntry(
                copyObject(expr), /* copy needed?? */
                next_resno as AttrNumber,
                null_mut(),
                false,
            );
            next_resno += 1;
            tlist = lappend(tlist, tle as *mut c_void);
        }
    });
    tlist
}

/*
 * get_tlist_exprs
 *		Get just the expression subtrees of a tlist
 *
 * Resjunk columns are ignored unless includeJunk is true
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tlist_exprs(tlist: *mut List, includeJunk: bool) -> *mut List {
    let mut result: *mut List = NIL;
    let mut l: *mut ListCell;

    foreach!(l, tlist, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if (*tle).resjunk && !includeJunk {
            continue;
        }

        result = lappend(result, (*tle).expr as *mut c_void);
    });
    result
}

/*
 * count_nonjunk_tlist_entries
 *		What it says ...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn count_nonjunk_tlist_entries(tlist: *mut List) -> c_int {
    let mut len: c_int = 0;
    let mut l: *mut ListCell;

    foreach!(l, tlist, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if !(*tle).resjunk {
            len += 1;
        }
    });
    len
}

/*
 * tlist_same_exprs
 *		Check whether two target lists contain the same expressions
 *
 * Note: this function is used to decide whether it's safe to jam a new tlist
 * into a non-projection-capable plan node.  Obviously we can't do that unless
 * the node's tlist shows it already returns the column values we want.
 * However, we can ignore the TargetEntry attributes resname, ressortgroupref,
 * resorigtbl, resorigcol, and resjunk, because those are only labelings that
 * don't affect the row values computed by the node.  (Moreover, if we didn't
 * ignore them, we'd frequently fail to make the desired optimization, since
 * the planner tends to not bother to make resname etc. valid in intermediate
 * plan nodes.)  Note that on success, the caller must still jam the desired
 * tlist into the plan node, else it won't have the desired labeling fields.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tlist_same_exprs(tlist1: *mut List, tlist2: *mut List) -> bool {
    let mut lc1: *mut ListCell;
    let mut lc2: *mut ListCell;

    if list_length(tlist1) != list_length(tlist2) {
        return false; /* not same length, so can't match */
    }

    forboth!(lc1, tlist1, lc2, tlist2, {
        let tle1: *mut TargetEntry = *lfirst(lc1) as *mut TargetEntry;
        let tle2: *mut TargetEntry = *lfirst(lc2) as *mut TargetEntry;

        if !equal((*tle1).expr as *const c_void, (*tle2).expr as *const c_void) {
            return false;
        }
    });

    true
}

/*
 * Does tlist have same output datatypes as listed in colTypes?
 *
 * Resjunk columns are ignored if junkOK is true; otherwise presence of
 * a resjunk column will always cause a 'false' result.
 *
 * Note: currently no callers care about comparing typmods.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tlist_same_datatypes(
    tlist: *mut List,
    colTypes: *mut List,
    junkOK: bool,
) -> bool {
    let mut l: *mut ListCell;
    let mut curColType: *mut ListCell = list_head(colTypes);

    foreach!(l, tlist, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if (*tle).resjunk {
            if !junkOK {
                return false;
            }
        } else {
            if curColType.is_null() {
                return false; /* tlist longer than colTypes */
            }
            if exprType((*tle).expr as *mut Node) != lfirst_oid(curColType) {
                return false;
            }
            curColType = lnext(colTypes, curColType);
        }
    });
    if !curColType.is_null() {
        return false; /* tlist shorter than colTypes */
    }
    true
}

/*
 * Does tlist have same exposed collations as listed in colCollations?
 *
 * Identical logic to the above, but for collations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tlist_same_collations(
    tlist: *mut List,
    colCollations: *mut List,
    junkOK: bool,
) -> bool {
    let mut l: *mut ListCell;
    let mut curColColl: *mut ListCell = list_head(colCollations);

    foreach!(l, tlist, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if (*tle).resjunk {
            if !junkOK {
                return false;
            }
        } else {
            if curColColl.is_null() {
                return false; /* tlist longer than colCollations */
            }
            if exprCollation((*tle).expr as *mut Node) != lfirst_oid(curColColl) {
                return false;
            }
            curColColl = lnext(colCollations, curColColl);
        }
    });
    if !curColColl.is_null() {
        return false; /* tlist shorter than colCollations */
    }
    true
}

/*
 * apply_tlist_labeling
 *		Apply the TargetEntry labeling attributes of src_tlist to dest_tlist
 *
 * This is useful for reattaching column names etc to a plan's final output
 * targetlist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn apply_tlist_labeling(dest_tlist: *mut List, src_tlist: *mut List) {
    let mut ld: *mut ListCell;
    let mut ls: *mut ListCell;

    Assert!(list_length(dest_tlist) == list_length(src_tlist));
    forboth!(ld, dest_tlist, ls, src_tlist, {
        let dest_tle: *mut TargetEntry = *lfirst(ld) as *mut TargetEntry;
        let src_tle: *mut TargetEntry = *lfirst(ls) as *mut TargetEntry;

        Assert!((*dest_tle).resno == (*src_tle).resno);
        (*dest_tle).resname = (*src_tle).resname;
        (*dest_tle).ressortgroupref = (*src_tle).ressortgroupref;
        (*dest_tle).resorigtbl = (*src_tle).resorigtbl;
        (*dest_tle).resorigcol = (*src_tle).resorigcol;
        (*dest_tle).resjunk = (*src_tle).resjunk;
    });
}

/*
 * get_sortgroupref_tle
 *		Find the targetlist entry matching the given SortGroupRef index,
 *		and return it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_sortgroupref_tle(
    sortref: Index,
    targetList: *mut List,
) -> *mut TargetEntry {
    pg_func!(get_sortgroupref_tle);
    let mut l: *mut ListCell;

    foreach!(l, targetList, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if (*tle).ressortgroupref == sortref {
            return tle;
        }
    });

    elog!(ERROR, "ORDER/GROUP BY expression not found in targetlist");
    #[allow(unreachable_code)]
    null_mut() /* keep compiler quiet */
}

/*
 * get_sortgroupclause_tle
 *		Find the targetlist entry matching the given SortGroupClause
 *		by ressortgroupref, and return it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_sortgroupclause_tle(
    sgClause: *mut SortGroupClause,
    targetList: *mut List,
) -> *mut TargetEntry {
    get_sortgroupref_tle((*sgClause).tleSortGroupRef, targetList)
}

/*
 * get_sortgroupclause_expr
 *		Find the targetlist entry matching the given SortGroupClause
 *		by ressortgroupref, and return its expression.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_sortgroupclause_expr(
    sgClause: *mut SortGroupClause,
    targetList: *mut List,
) -> *mut Node {
    let tle: *mut TargetEntry = get_sortgroupclause_tle(sgClause, targetList);

    (*tle).expr as *mut Node
}

/*
 * get_sortgrouplist_exprs
 *		Given a list of SortGroupClauses, build a list
 *		of the referenced targetlist expressions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_sortgrouplist_exprs(
    sgClauses: *mut List,
    targetList: *mut List,
) -> *mut List {
    let mut result: *mut List = NIL;
    let mut l: *mut ListCell;

    foreach!(l, sgClauses, {
        let sortcl: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;
        let sortexpr: *mut Node;

        sortexpr = get_sortgroupclause_expr(sortcl, targetList);
        result = lappend(result, sortexpr as *mut c_void);
    });
    result
}

/*****************************************************************************
 *		Functions to extract data from a list of SortGroupClauses
 *
 * These don't really belong in tlist.c, but they are sort of related to the
 * functions just above, and they don't seem to deserve their own file.
 *****************************************************************************/

/*
 * get_sortgroupref_clause
 *		Find the SortGroupClause matching the given SortGroupRef index,
 *		and return it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_sortgroupref_clause(
    sortref: Index,
    clauses: *mut List,
) -> *mut SortGroupClause {
    pg_func!(get_sortgroupref_clause);
    let mut l: *mut ListCell;

    foreach!(l, clauses, {
        let cl: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;

        if (*cl).tleSortGroupRef == sortref {
            return cl;
        }
    });

    elog!(ERROR, "ORDER/GROUP BY expression not found in list");
    #[allow(unreachable_code)]
    null_mut() /* keep compiler quiet */
}

/*
 * get_sortgroupref_clause_noerr
 *		As above, but return NULL rather than throwing an error if not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_sortgroupref_clause_noerr(
    sortref: Index,
    clauses: *mut List,
) -> *mut SortGroupClause {
    let mut l: *mut ListCell;

    foreach!(l, clauses, {
        let cl: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;

        if (*cl).tleSortGroupRef == sortref {
            return cl;
        }
    });

    null_mut()
}

/*
 * extract_grouping_ops - make an array of the equality operator OIDs
 *		for a SortGroupClause list
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_grouping_ops(groupClause: *mut List) -> *mut Oid {
    let numCols: c_int = list_length(groupClause);
    let mut colno: c_int = 0;
    let groupOperators: *mut Oid;
    let mut glitem: *mut ListCell;

    groupOperators = palloc_array::<Oid>(numCols as Size);

    foreach!(glitem, groupClause, {
        let groupcl: *mut SortGroupClause = *lfirst(glitem) as *mut SortGroupClause;

        *groupOperators.offset(colno as isize) = (*groupcl).eqop;
        Assert!(OidIsValid(*groupOperators.offset(colno as isize)));
        colno += 1;
    });

    groupOperators
}

/*
 * extract_grouping_collations - make an array of the grouping column collations
 *		for a SortGroupClause list
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_grouping_collations(
    groupClause: *mut List,
    tlist: *mut List,
) -> *mut Oid {
    let numCols: c_int = list_length(groupClause);
    let mut colno: c_int = 0;
    let grpCollations: *mut Oid;
    let mut glitem: *mut ListCell;

    grpCollations = palloc_array::<Oid>(numCols as Size);

    foreach!(glitem, groupClause, {
        let groupcl: *mut SortGroupClause = *lfirst(glitem) as *mut SortGroupClause;
        let tle: *mut TargetEntry = get_sortgroupclause_tle(groupcl, tlist);

        *grpCollations.offset(colno as isize) = exprCollation((*tle).expr as *mut Node);
        colno += 1;
    });

    grpCollations
}

/*
 * extract_grouping_cols - make an array of the grouping column resnos
 *		for a SortGroupClause list
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_grouping_cols(
    groupClause: *mut List,
    tlist: *mut List,
) -> *mut AttrNumber {
    let grpColIdx: *mut AttrNumber;
    let numCols: c_int = list_length(groupClause);
    let mut colno: c_int = 0;
    let mut glitem: *mut ListCell;

    grpColIdx = palloc_array::<AttrNumber>(numCols as Size);

    foreach!(glitem, groupClause, {
        let groupcl: *mut SortGroupClause = *lfirst(glitem) as *mut SortGroupClause;
        let tle: *mut TargetEntry = get_sortgroupclause_tle(groupcl, tlist);

        *grpColIdx.offset(colno as isize) = (*tle).resno;
        colno += 1;
    });

    grpColIdx
}

/*
 * grouping_is_sortable - is it possible to implement grouping list by sorting?
 *
 * This is easy since the parser will have included a sortop if one exists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn grouping_is_sortable(groupClause: *mut List) -> bool {
    let mut glitem: *mut ListCell;

    foreach!(glitem, groupClause, {
        let groupcl: *mut SortGroupClause = *lfirst(glitem) as *mut SortGroupClause;

        if !OidIsValid((*groupcl).sortop) {
            return false;
        }
    });
    true
}

/*
 * grouping_is_hashable - is it possible to implement grouping list by hashing?
 *
 * We rely on the parser to have set the hashable flag correctly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn grouping_is_hashable(groupClause: *mut List) -> bool {
    let mut glitem: *mut ListCell;

    foreach!(glitem, groupClause, {
        let groupcl: *mut SortGroupClause = *lfirst(glitem) as *mut SortGroupClause;

        if !(*groupcl).hashable {
            return false;
        }
    });
    true
}

/*****************************************************************************
 *		PathTarget manipulation functions
 *
 * PathTarget is a somewhat stripped-down version of a full targetlist; it
 * omits all the TargetEntry decoration except (optionally) sortgroupref data,
 * and it adds evaluation cost and output data width info.
 *****************************************************************************/

/*
 * make_pathtarget_from_tlist
 *	  Construct a PathTarget equivalent to the given targetlist.
 *
 * This leaves the cost and width fields as zeroes.  Most callers will want
 * to use create_pathtarget(), so as to get those set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_pathtarget_from_tlist(tlist: *mut List) -> *mut PathTarget {
    let target: *mut PathTarget = makeNode::<PathTarget>(T_PathTarget);
    let mut i: c_int;
    let mut lc: *mut ListCell;

    (*target).sortgrouprefs =
        palloc((list_length(tlist) as Size).wrapping_mul(size_of::<Index>())) as *mut Index;

    i = 0;
    foreach!(lc, tlist, {
        let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

        (*target).exprs = lappend((*target).exprs, (*tle).expr as *mut c_void);
        *(*target).sortgrouprefs.offset(i as isize) = (*tle).ressortgroupref;
        i += 1;
    });

    /*
     * Mark volatility as unknown.  The contain_volatile_functions function
     * will determine if there are any volatile functions when called for the
     * first time with this PathTarget.
     */
    (*target).has_volatile_expr = VOLATILITY_UNKNOWN;

    target
}

/*
 * make_tlist_from_pathtarget
 *	  Construct a targetlist from a PathTarget.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_tlist_from_pathtarget(target: *mut PathTarget) -> *mut List {
    let mut tlist: *mut List = NIL;
    let mut i: c_int;
    let mut lc: *mut ListCell;

    i = 0;
    foreach!(lc, (*target).exprs, {
        let expr: *mut Expr = *lfirst(lc) as *mut Expr;
        let tle: *mut TargetEntry;

        tle = makeTargetEntry(expr, (i + 1) as AttrNumber, null_mut(), false);
        if !(*target).sortgrouprefs.is_null() {
            (*tle).ressortgroupref = *(*target).sortgrouprefs.offset(i as isize);
        }
        tlist = lappend(tlist, tle as *mut c_void);
        i += 1;
    });

    tlist
}

/*
 * copy_pathtarget
 *	  Copy a PathTarget.
 *
 * The new PathTarget has its own exprs List, but shares the underlying
 * target expression trees with the old one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn copy_pathtarget(src: *mut PathTarget) -> *mut PathTarget {
    let dst: *mut PathTarget = makeNode::<PathTarget>(T_PathTarget);

    /* Copy scalar fields */
    memcpy(
        dst as *mut c_void,
        src as *const c_void,
        size_of::<PathTarget>(),
    );
    /* Shallow-copy the expression list */
    (*dst).exprs = list_copy((*src).exprs);
    /* Duplicate sortgrouprefs if any (if not, the memcpy handled this) */
    if !(*src).sortgrouprefs.is_null() {
        let nbytes: Size = (list_length((*src).exprs) as Size).wrapping_mul(size_of::<Index>());

        (*dst).sortgrouprefs = palloc(nbytes) as *mut Index;
        memcpy(
            (*dst).sortgrouprefs as *mut c_void,
            (*src).sortgrouprefs as *const c_void,
            nbytes,
        );
    }
    dst
}

/*
 * create_empty_pathtarget
 *	  Create an empty (zero columns, zero cost) PathTarget.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn create_empty_pathtarget() -> *mut PathTarget {
    /* This is easy, but we don't want callers to hard-wire this ... */
    makeNode::<PathTarget>(T_PathTarget)
}

/*
 * add_column_to_pathtarget
 *		Append a target column to the PathTarget.
 *
 * As with make_pathtarget_from_tlist, we leave it to the caller to update
 * the cost and width fields.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_column_to_pathtarget(
    target: *mut PathTarget,
    expr: *mut Expr,
    sortgroupref: Index,
) {
    /* Updating the exprs list is easy ... */
    (*target).exprs = lappend((*target).exprs, expr as *mut c_void);
    /* ... the sortgroupref data, a bit less so */
    if !(*target).sortgrouprefs.is_null() {
        let nexprs: c_int = list_length((*target).exprs);

        /* This might look inefficient, but actually it's usually cheap */
        (*target).sortgrouprefs = repalloc(
            (*target).sortgrouprefs as *mut c_void,
            (nexprs as Size).wrapping_mul(size_of::<Index>()),
        ) as *mut Index;
        *(*target).sortgrouprefs.offset((nexprs - 1) as isize) = sortgroupref;
    } else if sortgroupref != 0 {
        /* Adding sortgroupref labeling to a previously unlabeled target */
        let nexprs: c_int = list_length((*target).exprs);

        (*target).sortgrouprefs =
            palloc0((nexprs as Size).wrapping_mul(size_of::<Index>())) as *mut Index;
        *(*target).sortgrouprefs.offset((nexprs - 1) as isize) = sortgroupref;
    }

    /*
     * Reset has_volatile_expr to UNKNOWN.  We just leave it up to
     * contain_volatile_functions to set this properly again.  Technically we
     * could save some effort here and just check the new Expr, but it seems
     * better to keep the logic for setting this flag in one location rather
     * than duplicating the logic here.
     */
    if (*target).has_volatile_expr == VOLATILITY_NOVOLATILE {
        (*target).has_volatile_expr = VOLATILITY_UNKNOWN;
    }
}

/*
 * add_new_column_to_pathtarget
 *		Append a target column to the PathTarget, but only if it's not
 *		equal() to any pre-existing target expression.
 *
 * The caller cannot specify a sortgroupref, since it would be unclear how
 * to merge that with a pre-existing column.
 *
 * As with make_pathtarget_from_tlist, we leave it to the caller to update
 * the cost and width fields.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_new_column_to_pathtarget(target: *mut PathTarget, expr: *mut Expr) {
    if !list_member((*target).exprs, expr as *const c_void) {
        add_column_to_pathtarget(target, expr, 0);
    }
}

/*
 * add_new_columns_to_pathtarget
 *		Apply add_new_column_to_pathtarget() for each element of the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_new_columns_to_pathtarget(target: *mut PathTarget, exprs: *mut List) {
    let mut lc: *mut ListCell;

    foreach!(lc, exprs, {
        let expr: *mut Expr = *lfirst(lc) as *mut Expr;

        add_new_column_to_pathtarget(target, expr);
    });
}

/*
 * apply_pathtarget_labeling_to_tlist
 *		Apply any sortgrouprefs in the PathTarget to matching tlist entries
 *
 * Here, we do not assume that the tlist entries are one-for-one with the
 * PathTarget.  The intended use of this function is to deal with cases
 * where createplan.c has decided to use some other tlist and we have
 * to identify what matches exist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn apply_pathtarget_labeling_to_tlist(
    tlist: *mut List,
    target: *mut PathTarget,
) {
    pg_func!(apply_pathtarget_labeling_to_tlist);
    let mut i: c_int;
    let mut lc: *mut ListCell;

    /* Nothing to do if PathTarget has no sortgrouprefs data */
    if (*target).sortgrouprefs.is_null() {
        return;
    }

    i = 0;
    foreach!(lc, (*target).exprs, {
        let expr: *mut Expr = *lfirst(lc) as *mut Expr;
        let tle: *mut TargetEntry;

        if *(*target).sortgrouprefs.offset(i as isize) != 0 {
            /*
             * For Vars, use tlist_member_match_var's weakened matching rule;
             * this allows us to deal with some cases where a set-returning
             * function has been inlined, so that we now have more knowledge
             * about what it returns than we did when the original Var was
             * created.  Otherwise, use regular equal() to find the matching
             * TLE.  (In current usage, only the Var case is actually needed;
             * but it seems best to have sane behavior here for non-Vars too.)
             */
            if !expr.is_null() && IsA(expr, T_Var) {
                tle = tlist_member_match_var(expr as *mut Var, tlist);
            } else {
                tle = tlist_member(expr, tlist);
            }

            /*
             * Complain if noplace for the sortgrouprefs label, or if we'd
             * have to label a column twice.  (The case where it already has
             * the desired label probably can't happen, but we may as well
             * allow for it.)
             */
            if tle.is_null() {
                elog!(ERROR, "ORDER/GROUP BY expression not found in targetlist");
            }
            if (*tle).ressortgroupref != 0
                && (*tle).ressortgroupref != *(*target).sortgrouprefs.offset(i as isize)
            {
                elog!(ERROR, "targetlist item has multiple sortgroupref labels");
            }

            (*tle).ressortgroupref = *(*target).sortgrouprefs.offset(i as isize);
        }
        i += 1;
    });
}

/*
 * split_pathtarget_at_srfs
 *		Split given PathTarget into multiple levels to position SRFs safely,
 *		performing exact matching against input_target.
 *
 * This is a wrapper for split_pathtarget_at_srfs_extended() that is used when
 * both targets are on the same side of the grouping boundary (i.e., both are
 * pre-grouping or both are post-grouping).  In this case, no special handling
 * for the grouping nulling bit is required.
 *
 * See split_pathtarget_at_srfs_extended() for more details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn split_pathtarget_at_srfs(
    root: *mut PlannerInfo,
    target: *mut PathTarget,
    input_target: *mut PathTarget,
    targets: *mut *mut List,
    targets_contain_srfs: *mut *mut List,
) {
    split_pathtarget_at_srfs_extended(
        root,
        target,
        input_target,
        targets,
        targets_contain_srfs,
        false,
    );
}

/*
 * split_pathtarget_at_srfs_grouping
 *		Split given PathTarget into multiple levels to position SRFs safely,
 *		ignoring the grouping nulling bit when matching against input_target.
 *
 * This variant is used when the targets cross the grouping boundary (i.e.,
 * target is post-grouping while input_target is pre-grouping).  In this case,
 * we need to ignore the grouping nulling bit when checking for expression
 * availability to avoid incorrectly re-evaluating SRFs that have already been
 * computed in input_target.
 *
 * See split_pathtarget_at_srfs_extended() for more details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn split_pathtarget_at_srfs_grouping(
    root: *mut PlannerInfo,
    target: *mut PathTarget,
    input_target: *mut PathTarget,
    targets: *mut *mut List,
    targets_contain_srfs: *mut *mut List,
) {
    split_pathtarget_at_srfs_extended(
        root,
        target,
        input_target,
        targets,
        targets_contain_srfs,
        true,
    );
}

/*
 * split_pathtarget_at_srfs_extended
 *		Split given PathTarget into multiple levels to position SRFs safely
 *
 * The executor can only handle set-returning functions that appear at the
 * top level of the targetlist of a ProjectSet plan node.  If we have any SRFs
 * that are not at top level, we need to split up the evaluation into multiple
 * plan levels in which each level satisfies this constraint.  This function
 * creates appropriate PathTarget(s) for each level.
 *
 * As an example, consider the tlist expression
 *		x + srf1(srf2(y + z))
 * This expression should appear as-is in the top PathTarget, but below that
 * we must have a PathTarget containing
 *		x, srf1(srf2(y + z))
 * and below that, another PathTarget containing
 *		x, srf2(y + z)
 * and below that, another PathTarget containing
 *		x, y, z
 * When these tlists are processed by setrefs.c, subexpressions that match
 * output expressions of the next lower tlist will be replaced by Vars,
 * so that what the executor gets are tlists looking like
 *		Var1 + Var2
 *		Var1, srf1(Var2)
 *		Var1, srf2(Var2 + Var3)
 *		x, y, z
 * which satisfy the desired property.
 *
 * Another example is
 *		srf1(x), srf2(srf3(y))
 * That must appear as-is in the top PathTarget, but below that we need
 *		srf1(x), srf3(y)
 * That is, each SRF must be computed at a level corresponding to the nesting
 * depth of SRFs within its arguments.
 *
 * In some cases, a SRF has already been evaluated in some previous plan level
 * and we shouldn't expand it again (that is, what we see in the target is
 * already meant as a reference to a lower subexpression).  So, don't expand
 * any tlist expressions that appear in input_target, if that's not NULL.
 *
 * This check requires extra care when processing the grouping target
 * (indicated by the is_grouping_target flag).  In this case input_target is
 * pre-grouping while target is post-grouping, so the latter may carry
 * nullingrels bits from the grouping step that are absent in the former.  We
 * must ignore those bits to correctly recognize that the tlist expressions are
 * available in input_target.
 *
 * It's also important that we preserve any sortgroupref annotation appearing
 * in the given target, especially on expressions matching input_target items.
 *
 * The outputs of this function are two parallel lists, one a list of
 * PathTargets and the other an integer list of bool flags indicating
 * whether the corresponding PathTarget contains any evaluable SRFs.
 * The lists are given in the order they'd need to be evaluated in, with
 * the "lowest" PathTarget first.  So the last list entry is always the
 * originally given PathTarget, and any entries before it indicate evaluation
 * levels that must be inserted below it.  The first list entry must not
 * contain any SRFs (other than ones duplicating input_target entries), since
 * it will typically be attached to a plan node that cannot evaluate SRFs.
 *
 * Note: using a list for the flags may seem like overkill, since there
 * are only a few possible patterns for which levels contain SRFs.
 * But this representation decouples callers from that knowledge.
 */
unsafe fn split_pathtarget_at_srfs_extended(
    root: *mut PlannerInfo,
    target: *mut PathTarget,
    input_target: *mut PathTarget,
    targets: *mut *mut List,
    targets_contain_srfs: *mut *mut List,
    is_grouping_target: bool,
) {
    /* uninitialized in the C */
    let mut context: split_pathtarget_context = zeroed();
    let mut max_depth: c_int;
    let mut need_extra_projection: bool;
    let mut prev_level_tlist: *mut List;
    let mut lci: c_int;
    let mut lc: *mut ListCell;
    let mut lc1: *mut ListCell;
    let mut lc2: *mut ListCell;
    let mut lc3: *mut ListCell;

    /*
     * It's not unusual for planner.c to pass us two physically identical
     * targets, in which case we can conclude without further ado that all
     * expressions are available from the input.  (The logic below would
     * arrive at the same conclusion, but much more tediously.)
     */
    if target == input_target {
        *targets = list_make1(target);
        *targets_contain_srfs = list_make1_int(false as c_int);
        return;
    }

    /*
     * Pass 'root', the is_grouping_target flag, and any input_target exprs
     * down to split_pathtarget_walker().
     */
    context.root = root;
    context.is_grouping_target = is_grouping_target;
    context.input_target_exprs = if !input_target.is_null() {
        (*input_target).exprs
    } else {
        NIL
    };

    /*
     * Initialize with empty level-zero lists, and no levels after that.
     * (Note: we could dispense with representing level zero explicitly, since
     * it will never receive any SRFs, but then we'd have to special-case that
     * level when we get to building result PathTargets.  Level zero describes
     * the SRF-free PathTarget that will be given to the input plan node.)
     */
    context.level_srfs = list_make1(NIL);
    context.level_input_vars = list_make1(NIL);
    context.level_input_srfs = list_make1(NIL);

    /* Initialize data we'll accumulate across all the target expressions */
    context.current_input_vars = NIL;
    context.current_input_srfs = NIL;
    max_depth = 0;
    need_extra_projection = false;

    /* Scan each expression in the PathTarget looking for SRFs */
    lci = 0;
    foreach!(lc, (*target).exprs, {
        let node: *mut Node = *lfirst(lc) as *mut Node;

        /* Tell split_pathtarget_walker about this expr's sortgroupref */
        context.current_sgref = get_pathtarget_sortgroupref(target, lci);
        lci += 1;

        /*
         * Find all SRFs and Vars (and Var-like nodes) in this expression, and
         * enter them into appropriate lists within the context struct.
         */
        context.current_depth = 0;
        split_pathtarget_walker(node, &raw mut context);

        /* An expression containing no SRFs is of no further interest */
        if context.current_depth == 0 {
            continue;
        }

        /*
         * Track max SRF nesting depth over the whole PathTarget.  Also, if
         * this expression establishes a new max depth, we no longer care
         * whether previous expressions contained nested SRFs; we can handle
         * any required projection for them in the final ProjectSet node.
         */
        if max_depth < context.current_depth {
            max_depth = context.current_depth;
            need_extra_projection = false;
        }

        /*
         * If any maximum-depth SRF is not at the top level of its expression,
         * we'll need an extra Result node to compute the top-level scalar
         * expression.
         */
        if max_depth == context.current_depth && !IS_SRF_CALL(node) {
            need_extra_projection = true;
        }
    });

    /*
     * If we found no SRFs needing evaluation (maybe they were all present in
     * input_target, or maybe they were all removed by const-simplification),
     * then no ProjectSet is needed; fall out.
     */
    if max_depth == 0 {
        *targets = list_make1(target);
        *targets_contain_srfs = list_make1_int(false as c_int);
        return;
    }

    /*
     * The Vars and SRF outputs needed at top level can be added to the last
     * level_input lists if we don't need an extra projection step.  If we do
     * need one, add a SRF-free level to the lists.
     */
    if need_extra_projection {
        context.level_srfs = lappend(context.level_srfs, NIL as *mut c_void);
        context.level_input_vars = lappend(
            context.level_input_vars,
            context.current_input_vars as *mut c_void,
        );
        context.level_input_srfs = lappend(
            context.level_input_srfs,
            context.current_input_srfs as *mut c_void,
        );
    } else {
        lc = list_nth_cell(context.level_input_vars, max_depth);
        *lfirst(lc) =
            list_concat(*lfirst(lc) as *mut List, context.current_input_vars) as *mut c_void;
        lc = list_nth_cell(context.level_input_srfs, max_depth);
        *lfirst(lc) =
            list_concat(*lfirst(lc) as *mut List, context.current_input_srfs) as *mut c_void;
    }

    /*
     * Now construct the output PathTargets.  The original target can be used
     * as-is for the last one, but we need to construct a new SRF-free target
     * representing what the preceding plan node has to emit, as well as a
     * target for each intermediate ProjectSet node.
     */
    *targets_contain_srfs = NIL;
    *targets = *targets_contain_srfs;
    prev_level_tlist = NIL;

    forthree!(
        lc1,
        context.level_srfs,
        lc2,
        context.level_input_vars,
        lc3,
        context.level_input_srfs,
        {
            let level_srfs: *mut List = *lfirst(lc1) as *mut List;
            let ntarget: *mut PathTarget;

            if lnext(context.level_srfs, lc1).is_null() {
                ntarget = target;
            } else {
                ntarget = create_empty_pathtarget();

                /*
                 * This target should actually evaluate any SRFs of the current
                 * level, and it needs to propagate forward any Vars needed by
                 * later levels, as well as SRFs computed earlier and needed by
                 * later levels.
                 */
                add_sp_items_to_pathtarget(ntarget, level_srfs);
                for_each_cell!(
                    lc,
                    context.level_input_vars,
                    lnext(context.level_input_vars, lc2),
                    {
                        let input_vars: *mut List = *lfirst(lc) as *mut List;

                        add_sp_items_to_pathtarget(ntarget, input_vars);
                    }
                );
                for_each_cell!(
                    lc,
                    context.level_input_srfs,
                    lnext(context.level_input_srfs, lc3),
                    {
                        let input_srfs: *mut List = *lfirst(lc) as *mut List;
                        let mut lcx: *mut ListCell;

                        foreach!(lcx, input_srfs, {
                            let item: *mut split_pathtarget_item =
                                *lfirst(lcx) as *mut split_pathtarget_item;

                            if list_member(prev_level_tlist, (*item).expr as *const c_void) {
                                add_sp_item_to_pathtarget(ntarget, item);
                            }
                        });
                    }
                );
                set_pathtarget_cost_width(root, ntarget);
            }

            /*
             * Add current target and does-it-compute-SRFs flag to output lists.
             */
            *targets = lappend(*targets, ntarget as *mut c_void);
            *targets_contain_srfs =
                lappend_int(*targets_contain_srfs, (level_srfs != NIL) as c_int);

            /* Remember this level's output for next pass */
            prev_level_tlist = (*ntarget).exprs;
        }
    );
}

/*
 * Recursively examine expressions for split_pathtarget_at_srfs.
 *
 * Note we make no effort here to prevent duplicate entries in the output
 * lists.  Duplicates will be gotten rid of later.
 */
unsafe extern "C" fn split_pathtarget_walker(
    node: *mut Node,
    context: *mut split_pathtarget_context,
) -> bool {
    let mut sanitized_node: *mut Node = node;

    if node.is_null() {
        return false;
    }

    /*
     * If we are crossing the grouping boundary (post-grouping target vs
     * pre-grouping input_target), we must ignore the grouping nulling bit to
     * correctly check if the subexpression is available in input_target. This
     * aligns with the matching logic in set_upper_references().
     */
    if (*context).is_grouping_target
        && (*(*(*context).root).parse).hasGroupRTE
        && (*(*(*context).root).parse).groupingSets != NIL
    {
        sanitized_node = remove_nulling_relids(
            node,
            bms_make_singleton((*(*context).root).group_rtindex as c_int),
            null_mut(),
        );
    }

    /*
     * A subexpression that matches an expression already computed in
     * input_target can be treated like a Var (which indeed it will be after
     * setrefs.c gets done with it), even if it's actually a SRF.  Record it
     * as being needed for the current expression, and ignore any
     * substructure.  (Note in particular that this preserves the identity of
     * any expressions that appear as sortgrouprefs in input_target.)
     */
    if list_member(
        (*context).input_target_exprs,
        sanitized_node as *const c_void,
    ) {
        let item: *mut split_pathtarget_item = palloc_object::<split_pathtarget_item>();

        (*item).expr = node;
        (*item).sortgroupref = (*context).current_sgref;
        (*context).current_input_vars = lappend((*context).current_input_vars, item as *mut c_void);
        return false;
    }

    /*
     * Vars and Var-like constructs are expected to be gotten from the input,
     * too.  We assume that these constructs cannot contain any SRFs (if one
     * does, there will be an executor failure from a misplaced SRF).
     */
    if IsA(node, T_Var)
        || IsA(node, T_PlaceHolderVar)
        || IsA(node, T_Aggref)
        || IsA(node, T_GroupingFunc)
        || IsA(node, T_WindowFunc)
    {
        let item: *mut split_pathtarget_item = palloc_object::<split_pathtarget_item>();

        (*item).expr = node;
        (*item).sortgroupref = (*context).current_sgref;
        (*context).current_input_vars = lappend((*context).current_input_vars, item as *mut c_void);
        return false;
    }

    /*
     * If it's a SRF, recursively examine its inputs, determine its level, and
     * make appropriate entries in the output lists.
     */
    if IS_SRF_CALL(node) {
        let item: *mut split_pathtarget_item = palloc_object::<split_pathtarget_item>();
        let save_input_vars: *mut List = (*context).current_input_vars;
        let save_input_srfs: *mut List = (*context).current_input_srfs;
        let save_current_depth: c_int = (*context).current_depth;
        let srf_depth: c_int;
        let mut lc: *mut ListCell;

        (*item).expr = node;
        (*item).sortgroupref = (*context).current_sgref;

        (*context).current_input_vars = NIL;
        (*context).current_input_srfs = NIL;
        (*context).current_depth = 0;
        (*context).current_sgref = 0; /* subexpressions are not sortgroup items */

        expression_tree_walker(node, split_pathtarget_walker, context);

        /* Depth is one more than any SRF below it */
        srf_depth = (*context).current_depth + 1;

        /* If new record depth, initialize another level of output lists */
        if srf_depth >= list_length((*context).level_srfs) {
            (*context).level_srfs = lappend((*context).level_srfs, NIL as *mut c_void);
            (*context).level_input_vars = lappend((*context).level_input_vars, NIL as *mut c_void);
            (*context).level_input_srfs = lappend((*context).level_input_srfs, NIL as *mut c_void);
        }

        /* Record this SRF as needing to be evaluated at appropriate level */
        lc = list_nth_cell((*context).level_srfs, srf_depth);
        *lfirst(lc) = lappend(*lfirst(lc) as *mut List, item as *mut c_void) as *mut c_void;

        /* Record its inputs as being needed at the same level */
        lc = list_nth_cell((*context).level_input_vars, srf_depth);
        *lfirst(lc) =
            list_concat(*lfirst(lc) as *mut List, (*context).current_input_vars) as *mut c_void;
        lc = list_nth_cell((*context).level_input_srfs, srf_depth);
        *lfirst(lc) =
            list_concat(*lfirst(lc) as *mut List, (*context).current_input_srfs) as *mut c_void;

        /*
         * Restore caller-level state and update it for presence of this SRF.
         * Notice we report the SRF itself as being needed for evaluation of
         * surrounding expression.
         */
        (*context).current_input_vars = save_input_vars;
        (*context).current_input_srfs = lappend(save_input_srfs, item as *mut c_void);
        (*context).current_depth = Max(save_current_depth, srf_depth);

        /* We're done here */
        return false;
    }

    /*
     * Otherwise, the node is a scalar (non-set) expression, so recurse to
     * examine its inputs.
     */
    (*context).current_sgref = 0; /* subexpressions are not sortgroup items */
    expression_tree_walker(node, split_pathtarget_walker, context)
}

/*
 * Add a split_pathtarget_item to the PathTarget, unless a matching item is
 * already present.  This is like add_new_column_to_pathtarget, but allows
 * for sortgrouprefs to be handled.  An item having zero sortgroupref can
 * be merged with one that has a sortgroupref, acquiring the latter's
 * sortgroupref.
 *
 * Note that we don't worry about possibly adding duplicate sortgrouprefs
 * to the PathTarget.  That would be bad, but it should be impossible unless
 * the target passed to split_pathtarget_at_srfs already had duplicates.
 * As long as it didn't, we can have at most one split_pathtarget_item with
 * any particular nonzero sortgroupref.
 */
unsafe fn add_sp_item_to_pathtarget(target: *mut PathTarget, item: *mut split_pathtarget_item) {
    let mut lci: c_int;
    let mut lc: *mut ListCell;

    /*
     * Look for a pre-existing entry that is equal() and does not have a
     * conflicting sortgroupref already.
     */
    lci = 0;
    foreach!(lc, (*target).exprs, {
        let node: *mut Node = *lfirst(lc) as *mut Node;
        let sgref: Index = get_pathtarget_sortgroupref(target, lci);

        if ((*item).sortgroupref == sgref || (*item).sortgroupref == 0 || sgref == 0)
            && equal((*item).expr as *const c_void, node as *const c_void)
        {
            /* Found a match.  Assign item's sortgroupref if it has one. */
            if (*item).sortgroupref != 0 {
                if (*target).sortgrouprefs.is_null() {
                    (*target).sortgrouprefs = palloc0(
                        (list_length((*target).exprs) as Size).wrapping_mul(size_of::<Index>()),
                    ) as *mut Index;
                }
                *(*target).sortgrouprefs.offset(lci as isize) = (*item).sortgroupref;
            }
            return;
        }
        lci += 1;
    });

    /*
     * No match, so add item to PathTarget.  Copy the expr for safety.
     */
    add_column_to_pathtarget(
        target,
        copyObject((*item).expr) as *mut Expr,
        (*item).sortgroupref,
    );
}

/*
 * Apply add_sp_item_to_pathtarget to each element of list.
 */
unsafe fn add_sp_items_to_pathtarget(target: *mut PathTarget, items: *mut List) {
    let mut lc: *mut ListCell;

    foreach!(lc, items, {
        let item: *mut split_pathtarget_item = *lfirst(lc) as *mut split_pathtarget_item;

        add_sp_item_to_pathtarget(target, item);
    });
}
