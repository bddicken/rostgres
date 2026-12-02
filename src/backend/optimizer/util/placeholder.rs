/*-------------------------------------------------------------------------
 *
 * placeholder.rs
 *	  PlaceHolderVar and PlaceHolderInfo manipulation routines
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/placeholder.rs
 *
 * Ported from placeholder.c.
 *
 * Port notes.
 *
 * The walkers and the mutator are passed to the node-walking functions
 * through C function pointers, so they have the C ABI; their context
 * parameter keeps the type the C declares for it.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(make_placeholder_expr(_, _, _));
pg_check_decl!(find_placeholder_info(_, _));
pg_check_decl!(find_placeholders_in_jointree(_));
pg_check_decl!(fix_placeholder_input_needed_levels(_));
pg_check_decl!(add_placeholders_to_base_rels(_));
pg_check_decl!(add_placeholders_to_joinrel(_, _, _, _, _));
pg_check_decl!(contain_placeholder_references_to(_, _, _));
pg_check_decl!(get_placeholder_nulling_relids(_, _));
pg_check_decl!(strip_noop_phvs(_));

#[repr(C)]
struct contain_placeholder_references_context {
    relid: c_int,
    sublevels_up: c_int,
}

/* size and offsets of the context struct, as the C compiler lays it out */
const _: () = {
    assert!(size_of::<contain_placeholder_references_context>() == 8);
    assert!(offset_of!(contain_placeholder_references_context, relid) == 0);
    assert!(offset_of!(contain_placeholder_references_context, sublevels_up) == 4);
};

/*
 * make_placeholder_expr
 *		Make a PlaceHolderVar for the given expression.
 *
 * phrels is the syntactic location (as a set of relids) to attribute
 * to the expression.
 *
 * The caller is responsible for adjusting phlevelsup and phnullingrels
 * as needed.  Because we do not know here which query level the PHV
 * will be associated with, it's important that this function touches
 * only root->glob; messing with other parts of PlannerInfo would be
 * likely to do the wrong thing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_placeholder_expr(
    root: *mut PlannerInfo,
    expr: *mut Expr,
    phrels: Relids,
) -> *mut PlaceHolderVar {
    let phv: *mut PlaceHolderVar = makeNode::<PlaceHolderVar>(T_PlaceHolderVar);

    (*phv).phexpr = expr;
    (*phv).phrels = phrels;
    (*phv).phnullingrels = null_mut(); /* caller may change this later */
    (*(*root).glob).lastPHId += 1;
    (*phv).phid = (*(*root).glob).lastPHId;
    (*phv).phlevelsup = 0; /* caller may change this later */

    phv
}

/*
 * find_placeholder_info
 *		Fetch the PlaceHolderInfo for the given PHV
 *
 * If the PlaceHolderInfo doesn't exist yet, create it if we haven't yet
 * frozen the set of PlaceHolderInfos for the query; else throw an error.
 *
 * This is separate from make_placeholder_expr because subquery pullup has
 * to make PlaceHolderVars for expressions that might not be used at all in
 * the upper query, or might not remain after const-expression simplification.
 * We build PlaceHolderInfos only for PHVs that are still present in the
 * simplified query passed to query_planner().
 *
 * Note: this should only be called after query_planner() has started.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_placeholder_info(
    root: *mut PlannerInfo,
    phv: *mut PlaceHolderVar,
) -> *mut PlaceHolderInfo {
    pg_func!(find_placeholder_info);
    let mut phinfo: *mut PlaceHolderInfo;
    let rels_used: Relids;

    /* if this ever isn't true, we'd need to be able to look in parent lists */
    Assert!((*phv).phlevelsup == 0);

    /* Use placeholder_array to look up existing PlaceHolderInfo quickly */
    if (*phv).phid < (*root).placeholder_array_size as Index {
        phinfo = *(*root).placeholder_array.offset((*phv).phid as isize);
    } else {
        phinfo = null_mut();
    }
    if !phinfo.is_null() {
        Assert!((*phinfo).phid == (*phv).phid);
        return phinfo;
    }

    /* Not found, so create it */
    if (*root).placeholdersFrozen {
        elog!(ERROR, "too late to create a new PlaceHolderInfo");
    }

    phinfo = makeNode::<PlaceHolderInfo>(T_PlaceHolderInfo);

    (*phinfo).phid = (*phv).phid;
    (*phinfo).ph_var = copyObject(phv);

    /*
     * By convention, phinfo->ph_var->phnullingrels is always empty, since the
     * PlaceHolderInfo represents the initially-calculated state of the
     * PlaceHolderVar.  PlaceHolderVars appearing in the query tree might have
     * varying values of phnullingrels, reflecting outer joins applied above
     * the calculation level.
     */
    (*(*phinfo).ph_var).phnullingrels = null_mut();

    /*
     * Any referenced rels that are outside the PHV's syntactic scope are
     * LATERAL references, which should be included in ph_lateral but not in
     * ph_eval_at.  If no referenced rels are within the syntactic scope,
     * force evaluation at the syntactic location.
     */
    rels_used = pull_varnos(root, (*phv).phexpr as *mut Node);
    (*phinfo).ph_lateral = bms_difference(rels_used, (*phv).phrels);
    (*phinfo).ph_eval_at = bms_int_members(rels_used, (*phv).phrels);
    /* If no contained vars, force evaluation at syntactic location */
    if bms_is_empty((*phinfo).ph_eval_at) {
        (*phinfo).ph_eval_at = bms_copy((*phv).phrels);
        Assert!(!bms_is_empty((*phinfo).ph_eval_at));
    }
    (*phinfo).ph_needed = null_mut(); /* initially it's unused */
    /* for the moment, estimate width using just the datatype info */
    (*phinfo).ph_width = get_typavgwidth(
        exprType((*phv).phexpr as *mut Node),
        exprTypmod((*phv).phexpr as *mut Node),
    );

    /*
     * Add to both placeholder_list and placeholder_array.  Note: because we
     * store pointers to the PlaceHolderInfos in two data structures, it'd be
     * unsafe to pass the whole placeholder_list structure through
     * expression_tree_mutator or the like --- or at least, you'd have to
     * rebuild the placeholder_array afterwards.
     */
    (*root).placeholder_list = lappend((*root).placeholder_list, phinfo as *mut c_void);

    if (*phinfo).phid >= (*root).placeholder_array_size as Index {
        /* Must allocate or enlarge placeholder_array */
        let mut new_size: c_int;

        new_size = if (*root).placeholder_array_size != 0 {
            (*root).placeholder_array_size * 2
        } else {
            8
        };
        while (*phinfo).phid >= new_size as Index {
            new_size *= 2;
        }
        if !(*root).placeholder_array.is_null() {
            (*root).placeholder_array = repalloc0_array::<*mut PlaceHolderInfo>(
                (*root).placeholder_array,
                (*root).placeholder_array_size as Size,
                new_size as Size,
            );
        } else {
            (*root).placeholder_array = palloc0_array::<*mut PlaceHolderInfo>(new_size as Size);
        }
        (*root).placeholder_array_size = new_size;
    }
    *(*root).placeholder_array.offset((*phinfo).phid as isize) = phinfo;

    /*
     * The PHV's contained expression may contain other, lower-level PHVs.  We
     * now know we need to get those into the PlaceHolderInfo list, too, so we
     * may as well do that immediately.
     */
    find_placeholders_in_expr(root, (*(*phinfo).ph_var).phexpr as *mut Node);

    phinfo
}

/*
 * find_placeholders_in_jointree
 *		Search the jointree for PlaceHolderVars, and build PlaceHolderInfos
 *
 * We don't need to look at the targetlist because build_base_rel_tlists()
 * will already have made entries for any PHVs in the tlist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_placeholders_in_jointree(root: *mut PlannerInfo) {
    /* This must be done before freezing the set of PHIs */
    Assert!(!(*root).placeholdersFrozen);

    /* We need do nothing if the query contains no PlaceHolderVars */
    if (*(*root).glob).lastPHId != 0 {
        /* Start recursion at top of jointree */
        Assert!(!(*(*root).parse).jointree.is_null() && IsA((*(*root).parse).jointree, T_FromExpr));
        find_placeholders_recurse(root, (*(*root).parse).jointree as *mut Node);
    }
}

/*
 * find_placeholders_recurse
 *	  One recursion level of find_placeholders_in_jointree.
 *
 * jtnode is the current jointree node to examine.
 */
unsafe fn find_placeholders_recurse(root: *mut PlannerInfo, jtnode: *mut Node) {
    pg_func!(find_placeholders_recurse);
    if jtnode.is_null() {
        return;
    }
    if IsA(jtnode, T_RangeTblRef) {
        /* No quals to deal with here */
    } else if IsA(jtnode, T_FromExpr) {
        let f: *mut FromExpr = jtnode as *mut FromExpr;
        let mut l: *mut ListCell;

        /*
         * First, recurse to handle child joins.
         */
        foreach!(l, (*f).fromlist, {
            find_placeholders_recurse(root, *lfirst(l) as *mut Node);
        });

        /*
         * Now process the top-level quals.
         */
        find_placeholders_in_expr(root, (*f).quals);
    } else if IsA(jtnode, T_JoinExpr) {
        let j: *mut JoinExpr = jtnode as *mut JoinExpr;

        /*
         * First, recurse to handle child joins.
         */
        find_placeholders_recurse(root, (*j).larg);
        find_placeholders_recurse(root, (*j).rarg);

        /* Process the qual clauses */
        find_placeholders_in_expr(root, (*j).quals);
    } else {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag(jtnode) as c_int
        );
    }
}

/*
 * find_placeholders_in_expr
 *		Find all PlaceHolderVars in the given expression, and create
 *		PlaceHolderInfo entries for them.
 */
unsafe fn find_placeholders_in_expr(root: *mut PlannerInfo, expr: *mut Node) {
    let vars: *mut List;
    let mut vl: *mut ListCell;

    /*
     * pull_var_clause does more than we need here, but it'll do and it's
     * convenient to use.
     */
    vars = pull_var_clause(
        expr,
        PVC_RECURSE_AGGREGATES | PVC_RECURSE_WINDOWFUNCS | PVC_INCLUDE_PLACEHOLDERS,
    );
    foreach!(vl, vars, {
        let phv: *mut PlaceHolderVar = *lfirst(vl) as *mut PlaceHolderVar;

        /* Ignore any plain Vars */
        if !IsA(phv, T_PlaceHolderVar) {
            continue;
        }

        /* Create a PlaceHolderInfo entry if there's not one already */
        let _ = find_placeholder_info(root, phv);
    });
    list_free(vars);
}

/*
 * fix_placeholder_input_needed_levels
 *		Adjust the "needed at" levels for placeholder inputs
 *
 * This is called after we've finished determining the eval_at levels for
 * all placeholders.  We need to make sure that all vars and placeholders
 * needed to evaluate each placeholder will be available at the scan or join
 * level where the evaluation will be done.  (It might seem that scan-level
 * evaluations aren't interesting, but that's not so: a LATERAL reference
 * within a placeholder's expression needs to cause the referenced var or
 * placeholder to be marked as needed in the scan where it's evaluated.)
 * Note that this loop can have side-effects on the ph_needed sets of other
 * PlaceHolderInfos; that's okay because we don't examine ph_needed here, so
 * there are no ordering issues to worry about.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fix_placeholder_input_needed_levels(root: *mut PlannerInfo) {
    let mut lc: *mut ListCell;

    foreach!(lc, (*root).placeholder_list, {
        let phinfo: *mut PlaceHolderInfo = *lfirst(lc) as *mut PlaceHolderInfo;
        let vars: *mut List = pull_var_clause(
            (*(*phinfo).ph_var).phexpr as *mut Node,
            PVC_RECURSE_AGGREGATES | PVC_RECURSE_WINDOWFUNCS | PVC_INCLUDE_PLACEHOLDERS,
        );

        add_vars_to_targetlist(root, vars, (*phinfo).ph_eval_at);
        list_free(vars);
    });
}

/*
 * add_placeholders_to_base_rels
 *		Add any required PlaceHolderVars to base rels' targetlists.
 *
 * If any placeholder can be computed at a base rel and is needed above it,
 * add it to that rel's targetlist.  This might look like it could be merged
 * with fix_placeholder_input_needed_levels, but it must be separate because
 * join removal happens in between, and can change the ph_eval_at sets.  There
 * is essentially the same logic in add_placeholders_to_joinrel, but we can't
 * do that part until joinrels are formed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_placeholders_to_base_rels(root: *mut PlannerInfo) {
    let mut lc: *mut ListCell;

    foreach!(lc, (*root).placeholder_list, {
        let phinfo: *mut PlaceHolderInfo = *lfirst(lc) as *mut PlaceHolderInfo;
        let eval_at: Relids = (*phinfo).ph_eval_at;
        /* uninitialized in the C */
        let mut varno: c_int = 0;

        if bms_get_singleton_member(eval_at, &raw mut varno)
            && bms_nonempty_difference((*phinfo).ph_needed, eval_at)
        {
            let rel: *mut RelOptInfo = find_base_rel(root, varno);

            /*
             * As in add_vars_to_targetlist(), a value computed at scan level
             * has not yet been nulled by any outer join, so its phnullingrels
             * should be empty.
             */
            Assert!((*(*phinfo).ph_var).phnullingrels.is_null());

            /* Copying the PHV might be unnecessary here, but be safe */
            (*(*rel).reltarget).exprs = lappend(
                (*(*rel).reltarget).exprs,
                copyObject((*phinfo).ph_var) as *mut c_void,
            );
            /* reltarget's cost and width fields will be updated later */
        }
    });
}

/*
 * add_placeholders_to_joinrel
 *		Add any newly-computable PlaceHolderVars to a join rel's targetlist;
 *		and if computable PHVs contain lateral references, add those
 *		references to the joinrel's direct_lateral_relids.
 *
 * A join rel should emit a PlaceHolderVar if (a) the PHV can be computed
 * at or below this join level and (b) the PHV is needed above this level.
 * Our caller build_join_rel() has already added any PHVs that were computed
 * in either join input rel, so we need add only newly-computable ones to
 * the targetlist.  However, direct_lateral_relids must be updated for every
 * PHV computable at or below this join, as explained below.
 */
#[allow(unused_variables)] /* sjinfo, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_placeholders_to_joinrel(
    root: *mut PlannerInfo,
    joinrel: *mut RelOptInfo,
    outer_rel: *mut RelOptInfo,
    inner_rel: *mut RelOptInfo,
    sjinfo: *mut SpecialJoinInfo,
) {
    let relids: Relids = (*joinrel).relids;
    let mut tuple_width: int64 = (*(*joinrel).reltarget).width as int64;
    let mut lc: *mut ListCell;

    foreach!(lc, (*root).placeholder_list, {
        let phinfo: *mut PlaceHolderInfo = *lfirst(lc) as *mut PlaceHolderInfo;

        /* Is it computable here? */
        if bms_is_subset((*phinfo).ph_eval_at, relids) {
            /* Is it still needed above this joinrel? */
            if bms_nonempty_difference((*phinfo).ph_needed, relids) {
                /*
                 * Yes, but only add to tlist if it wasn't computed in either
                 * input; otherwise it should be there already.  Also, we
                 * charge the cost of evaluating the contained expression if
                 * the PHV can be computed here but not in either input.  This
                 * is a bit bogus because we make the decision based on the
                 * first pair of possible input relations considered for the
                 * joinrel.  With other pairs, it might be possible to compute
                 * the PHV in one input or the other, and then we'd be double
                 * charging the PHV's cost for some join paths.  For now, live
                 * with that; but we might want to improve it later by
                 * refiguring the reltarget costs for each pair of inputs.
                 */
                if !bms_is_subset((*phinfo).ph_eval_at, (*outer_rel).relids)
                    && !bms_is_subset((*phinfo).ph_eval_at, (*inner_rel).relids)
                {
                    /* Copying might be unnecessary here, but be safe */
                    let phv: *mut PlaceHolderVar = copyObject((*phinfo).ph_var);
                    let mut cost: MaybeUninit<QualCost> = MaybeUninit::uninit();

                    /*
                     * It'll start out not nulled by anything.  Joins above
                     * this one might add to its phnullingrels later, in much
                     * the same way as for Vars.
                     */
                    Assert!((*phv).phnullingrels.is_null());

                    (*(*joinrel).reltarget).exprs =
                        lappend((*(*joinrel).reltarget).exprs, phv as *mut c_void);
                    cost_qual_eval_node(cost.as_mut_ptr(), (*phv).phexpr as *mut Node, root);
                    (*(*joinrel).reltarget).cost.startup += (*cost.as_ptr()).startup;
                    (*(*joinrel).reltarget).cost.per_tuple += (*cost.as_ptr()).per_tuple;
                    tuple_width = tuple_width.wrapping_add((*phinfo).ph_width as int64);
                }
            }

            /*
             * Also adjust joinrel's direct_lateral_relids to include the
             * PHV's source rel(s).  We must do this even if we're not
             * actually going to emit the PHV, otherwise join_is_legal() will
             * reject valid join orderings.  (In principle maybe we could
             * instead remove the joinrel's lateral_relids dependency; but
             * that's complicated to get right, and cases where we're not
             * going to emit the PHV are too rare to justify the work.)
             *
             * In principle we should only do this if the join doesn't yet
             * include the PHV's source rel(s).  But our caller
             * build_join_rel() will clean things up by removing the join's
             * own relids from its direct_lateral_relids, so we needn't
             * account for that here.
             */
            (*joinrel).direct_lateral_relids =
                bms_add_members((*joinrel).direct_lateral_relids, (*phinfo).ph_lateral);
        }
    });

    (*(*joinrel).reltarget).width = clamp_width_est(tuple_width);
}

/*
 * contain_placeholder_references_to
 *		Detect whether any PlaceHolderVars in the given clause contain
 *		references to the given relid (typically an OJ relid).
 *
 * "Contain" means that there's a use of the relid inside the PHV's
 * contained expression, so that changing the nullability status of
 * the rel might change what the PHV computes.
 *
 * The code here to cope with upper-level PHVs is likely dead, but keep it
 * anyway just in case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn contain_placeholder_references_to(
    root: *mut PlannerInfo,
    clause: *mut Node,
    relid: c_int,
) -> bool {
    /* uninitialized in the C */
    let mut context: contain_placeholder_references_context = core::mem::zeroed();

    /* We can answer quickly in the common case that there's no PHVs at all */
    if (*(*root).glob).lastPHId == 0 {
        return false;
    }
    /* Else run the recursive search */
    context.relid = relid;
    context.sublevels_up = 0;
    contain_placeholder_references_walker(clause, &raw mut context)
}

unsafe extern "C" fn contain_placeholder_references_walker(
    node: *mut Node,
    context: *mut contain_placeholder_references_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        /* We should just look through PHVs of other query levels */
        if (*phv).phlevelsup == (*context).sublevels_up as Index {
            /* If phrels matches, we found what we came for */
            if bms_is_member((*context).relid, (*phv).phrels) {
                return true;
            }

            /*
             * We should not examine phnullingrels: what we are looking for is
             * references in the contained expression, not OJs that might null
             * the result afterwards.  Also, we don't need to recurse into the
             * contained expression, because phrels should adequately
             * summarize what's in there.  So we're done here.
             */
            return false;
        }
    } else if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        let result: bool;

        (*context).sublevels_up += 1;
        result = query_tree_walker(
            node as *mut Query,
            contain_placeholder_references_walker,
            context,
            0,
        );
        (*context).sublevels_up -= 1;
        return result;
    }
    expression_tree_walker(node, contain_placeholder_references_walker, context)
}

/*
 * Compute the set of outer-join relids that can null a placeholder.
 *
 * This is analogous to RelOptInfo.nulling_relids for Vars, but we compute it
 * on-the-fly rather than saving it somewhere.  Currently the value is needed
 * at most once per query, so there's little value in doing otherwise.  If it
 * ever gains more widespread use, perhaps we should cache the result in
 * PlaceHolderInfo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_placeholder_nulling_relids(
    root: *mut PlannerInfo,
    phinfo: *mut PlaceHolderInfo,
) -> Relids {
    let mut result: Relids = null_mut();
    let mut relid: c_int = -1;

    /*
     * Form the union of all potential nulling OJs for each baserel included
     * in ph_eval_at.
     */
    loop {
        relid = bms_next_member((*phinfo).ph_eval_at, relid);
        if relid <= 0 {
            break;
        }
        let rel: *mut RelOptInfo = *(*root).simple_rel_array.offset(relid as isize);

        /* ignore the RTE_GROUP RTE */
        if relid == (*root).group_rtindex {
            continue;
        }

        if rel.is_null() {
            /* must be an outer join */
            Assert!(bms_is_member(relid, (*root).outer_join_rels));
            continue;
        }
        result = bms_add_members(result, (*rel).nulling_relids);
    }

    /* Now remove any OJs already included in ph_eval_at, and we're done. */
    result = bms_del_members(result, (*phinfo).ph_eval_at);
    result
}

/*
 * strip_noop_phvs
 *	  Strip no-op PlaceHolderVar nodes from the given expression tree.
 *
 * A PlaceHolderVar that is not marked as nullable (i.e., its phnullingrels
 * is empty) is effectively a no-op when it appears in a relation-scan-level
 * expression.  This function strips such PlaceHolderVars, which is useful
 * for matching expressions to index keys or partition keys in cases where
 * the expression has been wrapped in PlaceHolderVars during subquery pullup.
 *
 * IMPORTANT: the caller must ensure that the expression is a scan-level
 * expression, so that non-nullable PlaceHolderVars in it are indeed no-ops.
 *
 * The removal is performed recursively because PlaceHolderVars can be nested
 * or interleaved with other node types.  We must peel back all layers to
 * expose the base expression.
 *
 * As a performance optimization, we first use a lightweight walker to check
 * for the presence of strippable PlaceHolderVars.  The expensive mutator is
 * invoked only if a candidate is found, avoiding unnecessary memory allocation
 * and tree copying in the common case where no PlaceHolderVars are present.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strip_noop_phvs(node: *mut Node) -> *mut Node {
    /* Don't mutate/copy if no target PHVs exist */
    if !contain_noop_phv_walker(node, null_mut()) {
        return node;
    }

    strip_noop_phvs_mutator(node, null_mut())
}

/*
 * contain_noop_phv_walker
 *	  Detect if there are any PlaceHolderVars in the tree that are candidates
 *	  for stripping.
 *
 * We identify a PlaceHolderVar as strippable only if its phnullingrels is
 * empty.
 */
unsafe extern "C" fn contain_noop_phv_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }

    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        if bms_is_empty((*phv).phnullingrels) {
            return true;
        }
    }

    expression_tree_walker(node, contain_noop_phv_walker, context)
}

/*
 * strip_noop_phvs_mutator
 *	  Recursively remove PlaceHolderVars that are not marked nullable.
 *
 * We strip a PlaceHolderVar only if its phnullingrels is empty, replacing it
 * with its contained expression.
 */
unsafe extern "C" fn strip_noop_phvs_mutator(node: *mut Node, context: *mut c_void) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }

    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        if bms_is_empty((*phv).phnullingrels) {
            /* Recurse on its contained expression */
            return strip_noop_phvs_mutator((*phv).phexpr as *mut Node, context);
        }

        /* Otherwise, keep this PHV but check its contained expression */
    }

    expression_tree_mutator(node, strip_noop_phvs_mutator, context)
}
