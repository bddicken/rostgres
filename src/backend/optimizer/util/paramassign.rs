/*-------------------------------------------------------------------------
 *
 * paramassign.rs
 *		Functions for assigning PARAM_EXEC slots during planning.
 *
 * This module is responsible for managing three planner data structures:
 *
 * root->glob->paramExecTypes: records actual assignments of PARAM_EXEC slots.
 * The i'th list element holds the data type OID of the i'th parameter slot.
 * (Elements can be InvalidOid if they represent slots that are needed for
 * chgParam signaling, but will never hold a value at runtime.)  This list is
 * global to the whole plan since the executor has only one PARAM_EXEC array.
 * Assignments are permanent for the plan: we never remove entries once added.
 *
 * root->plan_params: a list of PlannerParamItem nodes, recording Vars and
 * PlaceHolderVars that the root's query level needs to supply to lower-level
 * subqueries, along with the PARAM_EXEC number to use for each such value.
 * Elements are added to this list while planning a subquery, and the list
 * is reset to empty after completion of each subquery.
 *
 * root->curOuterParams: a list of NestLoopParam nodes, recording Vars and
 * PlaceHolderVars that some outer level of nestloop needs to pass down to
 * a lower-level plan node in its righthand side.  Elements are added to this
 * list as createplan.c creates lower Plan nodes that need such Params, and
 * are removed when it creates a NestLoop Plan node that will supply those
 * values.
 *
 * The latter two data structures are used to prevent creating multiple
 * PARAM_EXEC slots (each requiring work to fill) when the same upper
 * SubPlan or NestLoop supplies a value that is referenced in more than
 * one place in its child plan nodes.  However, when the same Var has to
 * be supplied to different subplan trees by different SubPlan or NestLoop
 * parent nodes, we don't recognize any commonality; a fresh plan_params or
 * curOuterParams entry will be made (since the old one has been removed
 * when we finished processing the earlier SubPlan or NestLoop) and a fresh
 * PARAM_EXEC number will be assigned.  At one time we tried to avoid
 * allocating duplicate PARAM_EXEC numbers in such cases, but it's harder
 * than it seems to avoid bugs due to overlapping Param lifetimes, so we
 * don't risk that anymore.  Minimizing the number of PARAM_EXEC slots
 * doesn't really save much executor work anyway.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/paramassign.rs
 *
 * Ported from paramassign.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};

use pg_sys::*;

pg_check_decl!(replace_outer_var(_, _));
pg_check_decl!(replace_outer_placeholdervar(_, _));
pg_check_decl!(replace_outer_agg(_, _));
pg_check_decl!(replace_outer_grouping(_, _));
pg_check_decl!(replace_outer_merge_support(_, _));
pg_check_decl!(replace_outer_returning(_, _));
pg_check_decl!(replace_nestloop_param_var(_, _));
pg_check_decl!(replace_nestloop_param_placeholdervar(_, _));
pg_check_decl!(process_subquery_nestloop_params(_, _));
pg_check_decl!(identify_current_nestloop_params(_, _, _));
pg_check_decl!(generate_new_exec_param(_, _, _, _));
pg_check_decl!(assign_special_exec_param(_));

/*
 * Select a PARAM_EXEC number to identify the given Var as a parameter for
 * the current subquery.  (It might already have one.)
 * Record the need for the Var in the proper upper-level root->plan_params.
 */
unsafe fn assign_param_for_var(mut root: *mut PlannerInfo, mut var: *mut Var) -> c_int {
    let mut ppl: *mut ListCell;
    let mut pitem: *mut PlannerParamItem;
    let mut levelsup: Index;

    /* Find the query level the Var belongs to */
    levelsup = (*var).varlevelsup;
    while levelsup > 0 {
        root = (*root).parent_root;
        levelsup -= 1;
    }

    /* If there's already a matching PlannerParamItem there, just use it */
    foreach!(ppl, (*root).plan_params, {
        pitem = *lfirst(ppl) as *mut PlannerParamItem;
        if IsA((*pitem).item, T_Var) {
            let pvar: *mut Var = (*pitem).item as *mut Var;

            /*
             * This comparison must match _equalVar(), except for ignoring
             * varlevelsup.  Note that _equalVar() ignores varnosyn,
             * varattnosyn, and location, so this does too.
             */
            if (*pvar).varno == (*var).varno
                && (*pvar).varattno == (*var).varattno
                && (*pvar).vartype == (*var).vartype
                && (*pvar).vartypmod == (*var).vartypmod
                && (*pvar).varcollid == (*var).varcollid
                && (*pvar).varreturningtype == (*var).varreturningtype
                && bms_equal((*pvar).varnullingrels, (*var).varnullingrels)
            {
                return (*pitem).paramId;
            }
        }
    });

    /* Nope, so make a new one */
    var = copyObject(var);
    (*var).varlevelsup = 0;

    pitem = makeNode::<PlannerParamItem>(T_PlannerParamItem);
    (*pitem).item = var as *mut Node;
    (*pitem).paramId = list_length((*(*root).glob).paramExecTypes);
    (*(*root).glob).paramExecTypes = lappend_oid((*(*root).glob).paramExecTypes, (*var).vartype);

    (*root).plan_params = lappend((*root).plan_params, pitem as *mut c_void);

    (*pitem).paramId
}

/*
 * Generate a Param node to replace the given Var,
 * which is expected to have varlevelsup > 0 (ie, it is not local).
 * Record the need for the Var in the proper upper-level root->plan_params.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_outer_var(root: *mut PlannerInfo, var: *mut Var) -> *mut Param {
    let retval: *mut Param;
    let i: c_int;

    Assert!((*var).varlevelsup > 0 && (*var).varlevelsup < (*root).query_level);

    /* Find the Var in the appropriate plan_params, or add it if not present */
    i = assign_param_for_var(root, var);

    retval = makeNode::<Param>(T_Param);
    (*retval).paramkind = PARAM_EXEC;
    (*retval).paramid = i;
    (*retval).paramtype = (*var).vartype;
    (*retval).paramtypmod = (*var).vartypmod;
    (*retval).paramcollid = (*var).varcollid;
    (*retval).location = (*var).location;

    retval
}

/*
 * Select a PARAM_EXEC number to identify the given PlaceHolderVar as a
 * parameter for the current subquery.  (It might already have one.)
 * Record the need for the PHV in the proper upper-level root->plan_params.
 *
 * This is just like assign_param_for_var, except for PlaceHolderVars.
 */
unsafe fn assign_param_for_placeholdervar(
    mut root: *mut PlannerInfo,
    mut phv: *mut PlaceHolderVar,
) -> c_int {
    let mut ppl: *mut ListCell;
    let mut pitem: *mut PlannerParamItem;
    let mut levelsup: Index;

    /* Find the query level the PHV belongs to */
    levelsup = (*phv).phlevelsup;
    while levelsup > 0 {
        root = (*root).parent_root;
        levelsup -= 1;
    }

    /* If there's already a matching PlannerParamItem there, just use it */
    foreach!(ppl, (*root).plan_params, {
        pitem = *lfirst(ppl) as *mut PlannerParamItem;
        if IsA((*pitem).item, T_PlaceHolderVar) {
            let pphv: *mut PlaceHolderVar = (*pitem).item as *mut PlaceHolderVar;

            /* We assume comparing the PHIDs is sufficient */
            if (*pphv).phid == (*phv).phid {
                return (*pitem).paramId;
            }
        }
    });

    /* Nope, so make a new one */
    phv = copyObject(phv);
    IncrementVarSublevelsUp(
        phv as *mut Node,
        ((*phv).phlevelsup as c_int).wrapping_neg(),
        0,
    );
    Assert!((*phv).phlevelsup == 0);

    pitem = makeNode::<PlannerParamItem>(T_PlannerParamItem);
    (*pitem).item = phv as *mut Node;
    (*pitem).paramId = list_length((*(*root).glob).paramExecTypes);
    (*(*root).glob).paramExecTypes = lappend_oid(
        (*(*root).glob).paramExecTypes,
        exprType((*phv).phexpr as *mut Node),
    );

    (*root).plan_params = lappend((*root).plan_params, pitem as *mut c_void);

    (*pitem).paramId
}

/*
 * Generate a Param node to replace the given PlaceHolderVar,
 * which is expected to have phlevelsup > 0 (ie, it is not local).
 * Record the need for the PHV in the proper upper-level root->plan_params.
 *
 * This is just like replace_outer_var, except for PlaceHolderVars.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_outer_placeholdervar(
    root: *mut PlannerInfo,
    phv: *mut PlaceHolderVar,
) -> *mut Param {
    let retval: *mut Param;
    let i: c_int;

    Assert!((*phv).phlevelsup > 0 && (*phv).phlevelsup < (*root).query_level);

    /* Find the PHV in the appropriate plan_params, or add it if not present */
    i = assign_param_for_placeholdervar(root, phv);

    retval = makeNode::<Param>(T_Param);
    (*retval).paramkind = PARAM_EXEC;
    (*retval).paramid = i;
    (*retval).paramtype = exprType((*phv).phexpr as *mut Node);
    (*retval).paramtypmod = exprTypmod((*phv).phexpr as *mut Node);
    (*retval).paramcollid = exprCollation((*phv).phexpr as *mut Node);
    (*retval).location = -1;

    retval
}

/*
 * Generate a Param node to replace the given Aggref
 * which is expected to have agglevelsup > 0 (ie, it is not local).
 * Record the need for the Aggref in the proper upper-level root->plan_params.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_outer_agg(
    mut root: *mut PlannerInfo,
    mut agg: *mut Aggref,
) -> *mut Param {
    let retval: *mut Param;
    let pitem: *mut PlannerParamItem;
    let mut levelsup: Index;

    Assert!((*agg).agglevelsup > 0 && (*agg).agglevelsup < (*root).query_level);

    /* Find the query level the Aggref belongs to */
    levelsup = (*agg).agglevelsup;
    while levelsup > 0 {
        root = (*root).parent_root;
        levelsup -= 1;
    }

    /*
     * It does not seem worthwhile to try to de-duplicate references to outer
     * aggs.  Just make a new slot every time.
     */
    agg = copyObject(agg);
    IncrementVarSublevelsUp(
        agg as *mut Node,
        ((*agg).agglevelsup as c_int).wrapping_neg(),
        0,
    );
    Assert!((*agg).agglevelsup == 0);

    pitem = makeNode::<PlannerParamItem>(T_PlannerParamItem);
    (*pitem).item = agg as *mut Node;
    (*pitem).paramId = list_length((*(*root).glob).paramExecTypes);
    (*(*root).glob).paramExecTypes = lappend_oid((*(*root).glob).paramExecTypes, (*agg).aggtype);

    (*root).plan_params = lappend((*root).plan_params, pitem as *mut c_void);

    retval = makeNode::<Param>(T_Param);
    (*retval).paramkind = PARAM_EXEC;
    (*retval).paramid = (*pitem).paramId;
    (*retval).paramtype = (*agg).aggtype;
    (*retval).paramtypmod = -1;
    (*retval).paramcollid = (*agg).aggcollid;
    (*retval).location = (*agg).location;

    retval
}

/*
 * Generate a Param node to replace the given GroupingFunc expression which is
 * expected to have agglevelsup > 0 (ie, it is not local).
 * Record the need for the GroupingFunc in the proper upper-level
 * root->plan_params.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_outer_grouping(
    mut root: *mut PlannerInfo,
    mut grp: *mut GroupingFunc,
) -> *mut Param {
    let retval: *mut Param;
    let pitem: *mut PlannerParamItem;
    let mut levelsup: Index;
    let ptype: Oid = exprType(grp as *mut Node);

    Assert!((*grp).agglevelsup > 0 && (*grp).agglevelsup < (*root).query_level);

    /* Find the query level the GroupingFunc belongs to */
    levelsup = (*grp).agglevelsup;
    while levelsup > 0 {
        root = (*root).parent_root;
        levelsup -= 1;
    }

    /*
     * It does not seem worthwhile to try to de-duplicate references to outer
     * aggs.  Just make a new slot every time.
     */
    grp = copyObject(grp);
    IncrementVarSublevelsUp(
        grp as *mut Node,
        ((*grp).agglevelsup as c_int).wrapping_neg(),
        0,
    );
    Assert!((*grp).agglevelsup == 0);

    pitem = makeNode::<PlannerParamItem>(T_PlannerParamItem);
    (*pitem).item = grp as *mut Node;
    (*pitem).paramId = list_length((*(*root).glob).paramExecTypes);
    (*(*root).glob).paramExecTypes = lappend_oid((*(*root).glob).paramExecTypes, ptype);

    (*root).plan_params = lappend((*root).plan_params, pitem as *mut c_void);

    retval = makeNode::<Param>(T_Param);
    (*retval).paramkind = PARAM_EXEC;
    (*retval).paramid = (*pitem).paramId;
    (*retval).paramtype = ptype;
    (*retval).paramtypmod = -1;
    (*retval).paramcollid = InvalidOid;
    (*retval).location = (*grp).location;

    retval
}

/*
 * Generate a Param node to replace the given MergeSupportFunc expression
 * which is expected to be in the RETURNING list of an upper-level MERGE
 * query.  Record the need for the MergeSupportFunc in the proper upper-level
 * root->plan_params.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_outer_merge_support(
    mut root: *mut PlannerInfo,
    mut msf: *mut MergeSupportFunc,
) -> *mut Param {
    pg_func!(replace_outer_merge_support);
    let retval: *mut Param;
    let pitem: *mut PlannerParamItem;
    let ptype: Oid = exprType(msf as *mut Node);

    Assert!((*(*root).parse).commandType != CMD_MERGE);

    /*
     * The parser should have ensured that the MergeSupportFunc is in the
     * RETURNING list of an upper-level MERGE query, so find that query.
     */
    loop {
        root = (*root).parent_root;
        if root.is_null() {
            elog!(ERROR, "MergeSupportFunc found outside MERGE");
        }
        if (*(*root).parse).commandType == CMD_MERGE {
            break;
        }
    }

    /*
     * It does not seem worthwhile to try to de-duplicate references to outer
     * MergeSupportFunc expressions.  Just make a new slot every time.
     */
    msf = copyObject(msf);

    pitem = makeNode::<PlannerParamItem>(T_PlannerParamItem);
    (*pitem).item = msf as *mut Node;
    (*pitem).paramId = list_length((*(*root).glob).paramExecTypes);
    (*(*root).glob).paramExecTypes = lappend_oid((*(*root).glob).paramExecTypes, ptype);

    (*root).plan_params = lappend((*root).plan_params, pitem as *mut c_void);

    retval = makeNode::<Param>(T_Param);
    (*retval).paramkind = PARAM_EXEC;
    (*retval).paramid = (*pitem).paramId;
    (*retval).paramtype = ptype;
    (*retval).paramtypmod = -1;
    (*retval).paramcollid = InvalidOid;
    (*retval).location = (*msf).location;

    retval
}

/*
 * Generate a Param node to replace the given ReturningExpr expression which
 * is expected to have retlevelsup > 0 (ie, it is not local).  Record the need
 * for the ReturningExpr in the proper upper-level root->plan_params.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_outer_returning(
    mut root: *mut PlannerInfo,
    mut rexpr: *mut ReturningExpr,
) -> *mut Param {
    let retval: *mut Param;
    let pitem: *mut PlannerParamItem;
    let mut levelsup: Index;
    let ptype: Oid = exprType((*rexpr).retexpr as *mut Node);

    Assert!((*rexpr).retlevelsup > 0 && ((*rexpr).retlevelsup as Index) < (*root).query_level);

    /* Find the query level the ReturningExpr belongs to */
    levelsup = (*rexpr).retlevelsup as Index;
    while levelsup > 0 {
        root = (*root).parent_root;
        levelsup -= 1;
    }

    /*
     * It does not seem worthwhile to try to de-duplicate references to outer
     * ReturningExprs.  Just make a new slot every time.
     */
    rexpr = copyObject(rexpr);
    IncrementVarSublevelsUp(
        rexpr as *mut Node,
        ((*rexpr).retlevelsup as c_int).wrapping_neg(),
        0,
    );
    Assert!((*rexpr).retlevelsup == 0);

    pitem = makeNode::<PlannerParamItem>(T_PlannerParamItem);
    (*pitem).item = rexpr as *mut Node;
    (*pitem).paramId = list_length((*(*root).glob).paramExecTypes);
    (*(*root).glob).paramExecTypes = lappend_oid((*(*root).glob).paramExecTypes, ptype);

    (*root).plan_params = lappend((*root).plan_params, pitem as *mut c_void);

    retval = makeNode::<Param>(T_Param);
    (*retval).paramkind = PARAM_EXEC;
    (*retval).paramid = (*pitem).paramId;
    (*retval).paramtype = ptype;
    (*retval).paramtypmod = exprTypmod((*rexpr).retexpr as *mut Node);
    (*retval).paramcollid = exprCollation((*rexpr).retexpr as *mut Node);
    (*retval).location = exprLocation((*rexpr).retexpr as *mut Node);

    retval
}

/*
 * Generate a Param node to replace the given Var,
 * which is expected to come from some upper NestLoop plan node.
 * Record the need for the Var in root->curOuterParams.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_nestloop_param_var(
    root: *mut PlannerInfo,
    var: *mut Var,
) -> *mut Param {
    let param: *mut Param;
    let mut nlp: *mut NestLoopParam;
    let mut lc: *mut ListCell;

    /* Is this Var already listed in root->curOuterParams? */
    foreach!(lc, (*root).curOuterParams, {
        nlp = *lfirst(lc) as *mut NestLoopParam;
        if equal(var as *const c_void, (*nlp).paramval as *const c_void) {
            /* Yes, so just make a Param referencing this NLP's slot */
            param = makeNode::<Param>(T_Param);
            (*param).paramkind = PARAM_EXEC;
            (*param).paramid = (*nlp).paramno;
            (*param).paramtype = (*var).vartype;
            (*param).paramtypmod = (*var).vartypmod;
            (*param).paramcollid = (*var).varcollid;
            (*param).location = (*var).location;
            return param;
        }
    });

    /* No, so assign a PARAM_EXEC slot for a new NLP */
    param = generate_new_exec_param(root, (*var).vartype, (*var).vartypmod, (*var).varcollid);
    (*param).location = (*var).location;

    /* Add it to the list of required NLPs */
    nlp = makeNode::<NestLoopParam>(T_NestLoopParam);
    (*nlp).paramno = (*param).paramid;
    (*nlp).paramval = copyObject(var);
    (*root).curOuterParams = lappend((*root).curOuterParams, nlp as *mut c_void);

    /* And return the replacement Param */
    param
}

/*
 * Generate a Param node to replace the given PlaceHolderVar,
 * which is expected to come from some upper NestLoop plan node.
 * Record the need for the PHV in root->curOuterParams.
 *
 * This is just like replace_nestloop_param_var, except for PlaceHolderVars.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replace_nestloop_param_placeholdervar(
    root: *mut PlannerInfo,
    phv: *mut PlaceHolderVar,
) -> *mut Param {
    let param: *mut Param;
    let mut nlp: *mut NestLoopParam;
    let mut lc: *mut ListCell;

    /* Is this PHV already listed in root->curOuterParams? */
    foreach!(lc, (*root).curOuterParams, {
        nlp = *lfirst(lc) as *mut NestLoopParam;
        if equal(phv as *const c_void, (*nlp).paramval as *const c_void) {
            /* Yes, so just make a Param referencing this NLP's slot */
            param = makeNode::<Param>(T_Param);
            (*param).paramkind = PARAM_EXEC;
            (*param).paramid = (*nlp).paramno;
            (*param).paramtype = exprType((*phv).phexpr as *mut Node);
            (*param).paramtypmod = exprTypmod((*phv).phexpr as *mut Node);
            (*param).paramcollid = exprCollation((*phv).phexpr as *mut Node);
            (*param).location = -1;
            return param;
        }
    });

    /* No, so assign a PARAM_EXEC slot for a new NLP */
    param = generate_new_exec_param(
        root,
        exprType((*phv).phexpr as *mut Node),
        exprTypmod((*phv).phexpr as *mut Node),
        exprCollation((*phv).phexpr as *mut Node),
    );

    /* Add it to the list of required NLPs */
    nlp = makeNode::<NestLoopParam>(T_NestLoopParam);
    (*nlp).paramno = (*param).paramid;
    (*nlp).paramval = copyObject(phv) as *mut Var;
    (*root).curOuterParams = lappend((*root).curOuterParams, nlp as *mut c_void);

    /* And return the replacement Param */
    param
}

/*
 * process_subquery_nestloop_params
 *	  Handle params of a parameterized subquery that need to be fed
 *	  from an outer nestloop.
 *
 * Currently, that would be *all* params that a subquery in FROM has demanded
 * from the current query level, since they must be LATERAL references.
 *
 * subplan_params is a list of PlannerParamItems that we intend to pass to
 * a subquery-in-FROM.  (This was constructed in root->plan_params while
 * planning the subquery, but isn't there anymore when this is called.)
 *
 * The subplan's references to the outer variables are already represented
 * as PARAM_EXEC Params, since that conversion was done by the routines above
 * while planning the subquery.  So we need not modify the subplan or the
 * PlannerParamItems here.  What we do need to do is add entries to
 * root->curOuterParams to signal the parent nestloop plan node that it must
 * provide these values.  This differs from replace_nestloop_param_var in
 * that the PARAM_EXEC slots to use have already been determined.
 *
 * Note that we also use root->curOuterRels as an implicit parameter for
 * sanity checks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn process_subquery_nestloop_params(
    root: *mut PlannerInfo,
    subplan_params: *mut List,
) {
    pg_func!(process_subquery_nestloop_params);
    let mut lc: *mut ListCell;

    foreach!(lc, subplan_params, {
        let pitem: *mut PlannerParamItem = lfirst_node::<PlannerParamItem>(T_PlannerParamItem, lc);

        if IsA((*pitem).item, T_Var) {
            let var: *mut Var = (*pitem).item as *mut Var;
            let mut nlp: *mut NestLoopParam;
            let mut lc2: *mut ListCell;

            /* If not from a nestloop outer rel, complain */
            if !bms_is_member((*var).varno, (*root).curOuterRels) {
                elog!(ERROR, "non-LATERAL parameter required by subquery");
            }

            /* Is this param already listed in root->curOuterParams? */
            foreach!(lc2, (*root).curOuterParams, {
                nlp = *lfirst(lc2) as *mut NestLoopParam;
                if (*nlp).paramno == (*pitem).paramId {
                    Assert!(equal(
                        var as *const c_void,
                        (*nlp).paramval as *const c_void
                    ));
                    /* Present, so nothing to do */
                    break;
                }
            });
            if lc2.is_null() {
                /* No, so add it */
                nlp = makeNode::<NestLoopParam>(T_NestLoopParam);
                (*nlp).paramno = (*pitem).paramId;
                (*nlp).paramval = copyObject(var);
                (*root).curOuterParams = lappend((*root).curOuterParams, nlp as *mut c_void);
            }
        } else if IsA((*pitem).item, T_PlaceHolderVar) {
            let phv: *mut PlaceHolderVar = (*pitem).item as *mut PlaceHolderVar;
            let mut nlp: *mut NestLoopParam;
            let mut lc2: *mut ListCell;

            /* If not from a nestloop outer rel, complain */
            if !bms_is_subset(
                (*find_placeholder_info(root, phv)).ph_eval_at,
                (*root).curOuterRels,
            ) {
                elog!(ERROR, "non-LATERAL parameter required by subquery");
            }

            /* Is this param already listed in root->curOuterParams? */
            foreach!(lc2, (*root).curOuterParams, {
                nlp = *lfirst(lc2) as *mut NestLoopParam;
                if (*nlp).paramno == (*pitem).paramId {
                    Assert!(equal(
                        phv as *const c_void,
                        (*nlp).paramval as *const c_void
                    ));
                    /* Present, so nothing to do */
                    break;
                }
            });
            if lc2.is_null() {
                /* No, so add it */
                nlp = makeNode::<NestLoopParam>(T_NestLoopParam);
                (*nlp).paramno = (*pitem).paramId;
                (*nlp).paramval = copyObject(phv) as *mut Var;
                (*root).curOuterParams = lappend((*root).curOuterParams, nlp as *mut c_void);
            }
        } else {
            elog!(ERROR, "unexpected type of subquery parameter");
        }
    });
}

/*
 * Identify any NestLoopParams that should be supplied by a NestLoop
 * plan node with the specified lefthand rels and required-outer rels.
 * Remove them from the active root->curOuterParams list and return
 * them as the result list.
 *
 * Vars and PHVs appearing in the result list must have nullingrel sets
 * that could validly appear in the lefthand rel's output.  Ordinarily that
 * would be true already, but if we have applied outer join identity 3,
 * there could be more or fewer nullingrel bits in the nodes appearing in
 * curOuterParams than are in the nominal leftrelids.  We deal with that by
 * forcing their nullingrel sets to include exactly the outer-join relids
 * that appear in leftrelids and can null the respective Var or PHV.
 * This fix is a bit ad-hoc and intellectually unsatisfactory, because it's
 * essentially jumping to the conclusion that we've placed evaluation of
 * the nestloop parameters correctly, and thus it defeats the intent of the
 * subsequent nullingrel cross-checks in setrefs.c.  But the alternative
 * seems to be to generate multiple versions of each laterally-parameterized
 * subquery, which'd be unduly expensive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn identify_current_nestloop_params(
    root: *mut PlannerInfo,
    leftrelids: Relids,
    outerrelids: Relids,
) -> *mut List {
    let mut result: *mut List;
    let allleftrelids: Relids;
    let mut cell: *mut ListCell;

    /*
     * We'll be able to evaluate a PHV in the lefthand path if it uses the
     * lefthand rels plus any available required-outer rels.  But don't do so
     * if it uses *only* required-outer rels; in that case it should be
     * evaluated higher in the tree.  For Vars, no such hair-splitting is
     * necessary since they depend on only one relid.
     */
    if !outerrelids.is_null() {
        allleftrelids = bms_union(leftrelids, outerrelids);
    } else {
        allleftrelids = leftrelids;
    }

    result = NIL;
    foreach!(cell, (*root).curOuterParams, cell__state, {
        let nlp: *mut NestLoopParam = *lfirst(cell) as *mut NestLoopParam;

        /*
         * We are looking for Vars and PHVs that can be supplied by the
         * lefthand rels.  When we find one, it's okay to modify it in-place
         * because all the routines above make a fresh copy to put into
         * curOuterParams.
         */
        if IsA((*nlp).paramval, T_Var) && bms_is_member((*(*nlp).paramval).varno, leftrelids) {
            let var: *mut Var = (*nlp).paramval;
            let rel: *mut RelOptInfo = *(*root).simple_rel_array.offset((*var).varno as isize);

            (*root).curOuterParams = foreach_delete_current!((*root).curOuterParams, cell__state);
            (*var).varnullingrels = bms_intersect((*rel).nulling_relids, leftrelids);
            result = lappend(result, nlp as *mut c_void);
        } else if IsA((*nlp).paramval, T_PlaceHolderVar) {
            let mut phv: *mut PlaceHolderVar = (*nlp).paramval as *mut PlaceHolderVar;
            let phinfo: *mut PlaceHolderInfo = find_placeholder_info(root, phv);
            let eval_at: Relids = (*phinfo).ph_eval_at;

            if bms_is_subset(eval_at, allleftrelids) && bms_overlap(eval_at, leftrelids) {
                (*root).curOuterParams =
                    foreach_delete_current!((*root).curOuterParams, cell__state);

                /*
                 * Deal with an edge case: if the PHV was pulled up out of a
                 * subquery and it contains a subquery that was originally
                 * pushed down from this query level, then the copy of the PHV
                 * we got from the subquery has its own SubPlan for that,
                 * distinct from the one in the current query level's
                 * placeholder_list.  We'd rather use the placeholder_list's
                 * version of the PHV, so that we don't end up evaluating
                 * duplicate SubPlans.
                 *
                 * Note that the subquery's copy cannot contain any SubLinks:
                 * subquery_planner preprocessed the PHVs of this query level
                 * within the subquery before the subquery was planned.
                 */
                Assert!(!checkExprHasSubLink(phv as *mut Node));
                if (*(*root).parse).hasSubLinks {
                    phv = copyObject((*phinfo).ph_var);

                    /*
                     * The ph_var will have empty nullingrels, but that
                     * doesn't matter since we're about to overwrite
                     * phv->phnullingrels.  Other fields should be OK already.
                     */
                    (*nlp).paramval = phv as *mut Var;
                }

                (*phv).phnullingrels =
                    bms_intersect(get_placeholder_nulling_relids(root, phinfo), leftrelids);

                result = lappend(result, nlp as *mut c_void);
            }
        }
    });
    result
}

/*
 * Generate a new Param node that will not conflict with any other.
 *
 * This is used to create Params representing subplan outputs or
 * NestLoop parameters.
 *
 * We don't need to build a PlannerParamItem for such a Param, but we do
 * need to make sure we record the type in paramExecTypes (otherwise,
 * there won't be a slot allocated for it).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_new_exec_param(
    root: *mut PlannerInfo,
    paramtype: Oid,
    paramtypmod: int32,
    paramcollation: Oid,
) -> *mut Param {
    let retval: *mut Param;

    retval = makeNode::<Param>(T_Param);
    (*retval).paramkind = PARAM_EXEC;
    (*retval).paramid = list_length((*(*root).glob).paramExecTypes);
    (*(*root).glob).paramExecTypes = lappend_oid((*(*root).glob).paramExecTypes, paramtype);
    (*retval).paramtype = paramtype;
    (*retval).paramtypmod = paramtypmod;
    (*retval).paramcollid = paramcollation;
    (*retval).location = -1;

    retval
}

/*
 * Assign a (nonnegative) PARAM_EXEC ID for a special parameter (one that
 * is not actually used to carry a value at runtime).  Such parameters are
 * used for special runtime signaling purposes, such as connecting a
 * recursive union node to its worktable scan node or forcing plan
 * re-evaluation within the EvalPlanQual mechanism.  No actual Param node
 * exists with this ID, however.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_special_exec_param(root: *mut PlannerInfo) -> c_int {
    let paramId: c_int = list_length((*(*root).glob).paramExecTypes);

    (*(*root).glob).paramExecTypes = lappend_oid((*(*root).glob).paramExecTypes, InvalidOid);
    paramId
}
