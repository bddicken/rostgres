/*-------------------------------------------------------------------------
 *
 * parse_collate.rs
 *		Routines for assigning collation information.
 *
 * We choose to handle collation analysis in a post-pass over the output
 * of expression parse analysis.  This is because we need more state to
 * perform this processing than is needed in the finished tree.  If we
 * did it on-the-fly while building the tree, all that state would have
 * to be kept in expression node trees permanently.  This way, the extra
 * storage is just local variables in this recursive routine.
 *
 * The info that is actually saved in the finished tree is:
 * 1. The output collation of each expression node, or InvalidOid if it
 * returns a noncollatable data type.  This can also be InvalidOid if the
 * result type is collatable but the collation is indeterminate.
 * 2. The collation to be used in executing each function.  InvalidOid means
 * that there are no collatable inputs or their collation is indeterminate.
 * This value is only stored in node types that might call collation-using
 * functions.
 *
 * You might think we could get away with storing only one collation per
 * node, but the two concepts really need to be kept distinct.  Otherwise
 * it's too confusing when a function produces a collatable output type but
 * has no collatable inputs or produces noncollatable output from collatable
 * inputs.
 *
 * Cases with indeterminate collation might result in an error being thrown
 * at runtime.  If we knew exactly which functions require collation
 * information, we could throw those errors at parse time instead.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_collate.rs
 *
 * Ported from parse_collate.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uint};
use core::mem::{offset_of, size_of};

use pg_sys::*;

pg_check_decl!(assign_query_collations(_, _));
pg_check_decl!(assign_list_collations(_, _));
pg_check_decl!(assign_expr_collations(_, _));
pg_check_decl!(select_common_collation(_, _, _));

/*
 * Collation strength (the SQL standard calls this "derivation").  Order is
 * chosen to allow comparisons to work usefully.  Note: the standard doesn't
 * seem to distinguish between NONE and CONFLICT.
 */
type CollateStrength = c_uint;
const COLLATE_NONE: CollateStrength = 0; /* expression is of a noncollatable datatype */
const COLLATE_IMPLICIT: CollateStrength = 1; /* collation was derived implicitly */
const COLLATE_CONFLICT: CollateStrength = 2; /* we had a conflict of implicit collations */
const COLLATE_EXPLICIT: CollateStrength = 3; /* collation was derived explicitly */

#[repr(C)]
struct assign_collations_context {
    pstate: *mut ParseState,   /* parse state (for error reporting) */
    collation: Oid,            /* OID of current collation, if any */
    strength: CollateStrength, /* strength of current collation choice */
    location: c_int,           /* location of expr that set collation */
    /* Remaining fields are only valid when strength == COLLATE_CONFLICT */
    collation2: Oid,  /* OID of conflicting collation */
    location2: c_int, /* location of expr that set collation2 */
}

/* The C's layout (sizeof/offsetof compiled against the oracle's headers) */
const _: () = assert!(size_of::<CollateStrength>() == 4);
const _: () = assert!(size_of::<assign_collations_context>() == 32);
const _: () = assert!(offset_of!(assign_collations_context, pstate) == 0);
const _: () = assert!(offset_of!(assign_collations_context, collation) == 8);
const _: () = assert!(offset_of!(assign_collations_context, strength) == 12);
const _: () = assert!(offset_of!(assign_collations_context, location) == 16);
const _: () = assert!(offset_of!(assign_collations_context, collation2) == 20);
const _: () = assert!(offset_of!(assign_collations_context, location2) == 24);

/*
 * assign_query_collations()
 *		Mark all expressions in the given Query with collation information.
 *
 * This should be applied to each Query after completion of parse analysis
 * for expressions.  Note that we do not recurse into sub-Queries, since
 * those should have been processed when built.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_query_collations(pstate: *mut ParseState, query: *mut Query) {
    /*
     * We just use query_tree_walker() to visit all the contained expressions.
     * We can skip the rangetable and CTE subqueries, though, since RTEs and
     * subqueries had better have been processed already (else Vars referring
     * to them would not get created with the right collation).
     */
    let _ = query_tree_walker(
        query,
        assign_query_collations_walker,
        pstate,
        QTW_IGNORE_RANGE_TABLE | QTW_IGNORE_CTE_SUBQUERIES,
    );
}

/*
 * Walker for assign_query_collations
 *
 * Each expression found by query_tree_walker is processed independently.
 * Note that query_tree_walker may pass us a whole List, such as the
 * targetlist, in which case each subexpression must be processed
 * independently --- we don't want to bleat if two different targetentries
 * have different collations.
 */
/* extern "C": query_tree_walker calls it through a function pointer */
unsafe extern "C" fn assign_query_collations_walker(
    node: *mut Node,
    pstate: *mut ParseState,
) -> bool {
    /* Need do nothing for empty subexpressions */
    if node.is_null() {
        return false;
    }

    /*
     * We don't want to recurse into a set-operations tree; it's already been
     * fully processed in transformSetOperationStmt.
     */
    if IsA(node, T_SetOperationStmt) {
        return false;
    }

    if IsA(node, T_List) {
        assign_list_collations(pstate, node as *mut List);
    } else {
        assign_expr_collations(pstate, node);
    }

    false
}

/*
 * assign_list_collations()
 *		Mark all nodes in the list of expressions with collation information.
 *
 * The list member expressions are processed independently; they do not have
 * to share a common collation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_list_collations(pstate: *mut ParseState, exprs: *mut List) {
    let mut lc: *mut ListCell;

    foreach!(lc, exprs, {
        let node: *mut Node = *lfirst(lc) as *mut Node;

        assign_expr_collations(pstate, node);
    });
}

/*
 * assign_expr_collations()
 *		Mark all nodes in the given expression tree with collation information.
 *
 * This is exported for the benefit of various utility commands that process
 * expressions without building a complete Query.  It should be applied after
 * calling transformExpr() plus any expression-modifying operations such as
 * coerce_to_boolean().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_expr_collations(pstate: *mut ParseState, expr: *mut Node) {
    /* uninitialized in the C */
    let mut context: assign_collations_context = core::mem::zeroed();

    /* initialize context for tree walk */
    context.pstate = pstate;
    context.collation = InvalidOid;
    context.strength = COLLATE_NONE;
    context.location = -1;

    /* and away we go */
    let _ = assign_collations_walker(expr, &raw mut context);
}

/*
 * select_common_collation()
 *		Identify a common collation for a list of expressions.
 *
 * The expressions should all return the same datatype, else this is not
 * terribly meaningful.
 *
 * none_ok means that it is permitted to return InvalidOid, indicating that
 * no common collation could be identified, even for collatable datatypes.
 * Otherwise, an error is thrown for conflict of implicit collations.
 *
 * In theory, none_ok = true reflects the rules of SQL standard clause "Result
 * of data type combinations", none_ok = false reflects the rules of clause
 * "Collation determination" (in some cases invoked via "Grouping
 * operations").
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn select_common_collation(
    pstate: *mut ParseState,
    exprs: *mut List,
    none_ok: bool,
) -> Oid {
    pg_func!(select_common_collation);
    /* uninitialized in the C */
    let mut context: assign_collations_context = core::mem::zeroed();

    /* initialize context for tree walk */
    context.pstate = pstate;
    context.collation = InvalidOid;
    context.strength = COLLATE_NONE;
    context.location = -1;

    /* and away we go */
    let _ = assign_collations_walker(exprs as *mut Node, &raw mut context);

    /* deal with collation conflict */
    if context.strength == COLLATE_CONFLICT {
        if none_ok {
            return InvalidOid;
        }
        ereport!(
            ERROR,
            errcode(ERRCODE_COLLATION_MISMATCH),
            errmsg!(
                "collation mismatch between implicit collations \"%s\" and \"%s\"",
                get_collation_name(context.collation),
                get_collation_name(context.collation2)
            ),
            errhint!(
                "You can choose the collation by applying the COLLATE clause to one or both expressions."
            ),
            parser_errposition(context.pstate, context.location2)
        );
    }

    /*
     * Note: if strength is still COLLATE_NONE, we'll return InvalidOid, but
     * that's okay because it must mean none of the expressions returned
     * collatable datatypes.
     */
    context.collation
}

/*
 * assign_collations_walker()
 *		Recursive guts of collation processing.
 *
 * Nodes with no children (eg, Vars, Consts, Params) must have been marked
 * when built.  All upper-level nodes are marked here.
 *
 * Note: if this is invoked directly on a List, it will attempt to infer a
 * common collation for all the list members.  In particular, it will throw
 * error if there are conflicting explicit collations for different members.
 */
/* extern "C": expression_tree_walker calls it through a function pointer */
unsafe extern "C" fn assign_collations_walker(
    node: *mut Node,
    context: *mut assign_collations_context,
) -> bool {
    pg_func!(assign_collations_walker);
    /* uninitialized in the C */
    let mut loccontext: assign_collations_context = core::mem::zeroed();
    let collation: Oid;
    let strength: CollateStrength;
    let location: c_int;

    /* Need do nothing for empty subexpressions */
    if node.is_null() {
        return false;
    }

    /*
     * Prepare for recursion.  For most node types, though not all, the first
     * thing we do is recurse to process all nodes below this one. Each level
     * of the tree has its own local context.
     */
    loccontext.pstate = (*context).pstate;
    loccontext.collation = InvalidOid;
    loccontext.strength = COLLATE_NONE;
    loccontext.location = -1;
    /* Set these fields just to suppress uninitialized-value warnings: */
    loccontext.collation2 = InvalidOid;
    loccontext.location2 = -1;

    /*
     * Recurse if appropriate, then determine the collation for this node.
     *
     * Note: the general cases are at the bottom of the switch, after various
     * special cases.
     */
    match nodeTag(node) {
        T_CollateExpr => {
            /*
             * COLLATE sets an explicitly derived collation, regardless of
             * what the child state is.  But we must recurse to set up
             * collation info below here.
             */
            let expr: *mut CollateExpr = node as *mut CollateExpr;

            let _ = expression_tree_walker(node, assign_collations_walker, &raw mut loccontext);

            collation = (*expr).collOid;
            Assert!(OidIsValid(collation));
            strength = COLLATE_EXPLICIT;
            location = (*expr).location;
        }
        T_FieldSelect => {
            /*
             * For FieldSelect, the result has the field's declared
             * collation, independently of what happened in the arguments.
             * (The immediate argument must be composite and thus not
             * collatable, anyhow.)  The field's collation was already
             * looked up and saved in the node.
             */
            let expr: *mut FieldSelect = node as *mut FieldSelect;

            /* ... but first, recurse */
            let _ = expression_tree_walker(node, assign_collations_walker, &raw mut loccontext);

            if OidIsValid((*expr).resultcollid) {
                /* Node's result type is collatable. */
                /* Pass up field's collation as an implicit choice. */
                collation = (*expr).resultcollid;
                strength = COLLATE_IMPLICIT;
                location = exprLocation(node);
            } else {
                /* Node's result type isn't collatable. */
                collation = InvalidOid;
                strength = COLLATE_NONE;
                location = -1; /* won't be used */
            }
        }
        T_RowExpr => {
            /*
             * RowExpr is a special case because the subexpressions are
             * independent: we don't want to complain if some of them have
             * incompatible explicit collations.
             */
            let expr: *mut RowExpr = node as *mut RowExpr;

            assign_list_collations((*context).pstate, (*expr).args);

            /*
             * Since the result is always composite and therefore never
             * has a collation, we can just stop here: this node has no
             * impact on the collation of its parent.
             */
            return false; /* done */
        }
        T_RowCompareExpr => {
            /*
             * For RowCompare, we have to find the common collation of
             * each pair of input columns and build a list.  If we can't
             * find a common collation, we just put InvalidOid into the
             * list, which may or may not cause an error at runtime.
             */
            let expr: *mut RowCompareExpr = node as *mut RowCompareExpr;
            let mut colls: *mut List = NIL;
            let mut l: *mut ListCell;
            let mut r: *mut ListCell;

            forboth!(l, (*expr).largs, r, (*expr).rargs, {
                let le: *mut Node = *lfirst(l) as *mut Node;
                let re: *mut Node = *lfirst(r) as *mut Node;
                let coll: Oid;

                coll = select_common_collation((*context).pstate, list_make2(le, re), true);
                colls = lappend_oid(colls, coll);
            });
            (*expr).inputcollids = colls;

            /*
             * Since the result is always boolean and therefore never has
             * a collation, we can just stop here: this node has no impact
             * on the collation of its parent.
             */
            return false; /* done */
        }
        T_CoerceToDomain => {
            /*
             * If the domain declaration included a non-default COLLATE
             * spec, then use that collation as the output collation of
             * the coercion.  Otherwise allow the input collation to
             * bubble up.  (The input should be of the domain's base type,
             * therefore we don't need to worry about it not being
             * collatable when the domain is.)
             */
            let expr: *mut CoerceToDomain = node as *mut CoerceToDomain;
            let typcollation: Oid = get_typcollation((*expr).resulttype);

            /* ... but first, recurse */
            let _ = expression_tree_walker(node, assign_collations_walker, &raw mut loccontext);

            if OidIsValid(typcollation) {
                /* Node's result type is collatable. */
                if typcollation == DEFAULT_COLLATION_OID as Oid {
                    /* Collation state bubbles up from child. */
                    collation = loccontext.collation;
                    strength = loccontext.strength;
                    location = loccontext.location;
                } else {
                    /* Use domain's collation as an implicit choice. */
                    collation = typcollation;
                    strength = COLLATE_IMPLICIT;
                    location = exprLocation(node);
                }
            } else {
                /* Node's result type isn't collatable. */
                collation = InvalidOid;
                strength = COLLATE_NONE;
                location = -1; /* won't be used */
            }

            /*
             * Save the state into the expression node.  We know it
             * doesn't care about input collation.
             */
            if strength == COLLATE_CONFLICT {
                exprSetCollation(node, InvalidOid);
            } else {
                exprSetCollation(node, collation);
            }
        }
        T_TargetEntry => {
            let _ = expression_tree_walker(node, assign_collations_walker, &raw mut loccontext);

            /*
             * TargetEntry can have only one child, and should bubble that
             * state up to its parent.  We can't use the general-case code
             * below because exprType and friends don't work on TargetEntry.
             */
            collation = loccontext.collation;
            strength = loccontext.strength;
            location = loccontext.location;

            /*
             * Throw error if the collation is indeterminate for a TargetEntry
             * that is a sort/group target.  We prefer to do this now, instead
             * of leaving the comparison functions to fail at runtime, because
             * we can give a syntax error pointer to help locate the problem.
             * There are some cases where there might not be a failure, for
             * example if the planner chooses to use hash aggregation instead
             * of sorting for grouping; but it seems better to predictably
             * throw an error.  (Compare transformSetOperationTree, which will
             * throw error for indeterminate collation of set-op columns, even
             * though the planner might be able to implement the set-op
             * without sorting.)
             */
            if strength == COLLATE_CONFLICT && (*(node as *mut TargetEntry)).ressortgroupref != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_COLLATION_MISMATCH),
                    errmsg!(
                        "collation mismatch between implicit collations \"%s\" and \"%s\"",
                        get_collation_name(loccontext.collation),
                        get_collation_name(loccontext.collation2)
                    ),
                    errhint!(
                        "You can choose the collation by applying the COLLATE clause to one or both expressions."
                    ),
                    parser_errposition((*context).pstate, loccontext.location2)
                );
            }
        }
        T_InferenceElem | T_RangeTblRef | T_JoinExpr | T_FromExpr | T_OnConflictExpr
        | T_SortGroupClause | T_MergeAction => {
            let _ = expression_tree_walker(node, assign_collations_walker, &raw mut loccontext);

            /*
             * When we're invoked on a query's jointree, we don't need to do
             * anything with join nodes except recurse through them to process
             * WHERE/ON expressions.  So just stop here.  Likewise, we don't
             * need to do anything when invoked on sort/group lists.
             */
            return false;
        }
        T_Query => {
            /*
             * We get here when we're invoked on the Query belonging to a
             * SubLink.  Act as though the Query returns its first output
             * column, which indeed is what it does for EXPR_SUBLINK and
             * ARRAY_SUBLINK cases.  In the cases where the SubLink
             * returns boolean, this info will be ignored.  Special case:
             * in EXISTS, the Query might return no columns, in which case
             * we need do nothing.
             *
             * We needn't recurse, since the Query is already processed.
             */
            let qtree: *mut Query = node as *mut Query;
            let tent: *mut TargetEntry;

            if (*qtree).targetList.is_null() {
                return false;
            }
            tent = linitial_node::<TargetEntry>(T_TargetEntry, (*qtree).targetList);
            if (*tent).resjunk {
                return false;
            }

            collation = exprCollation((*tent).expr as *mut Node);
            /* collation doesn't change if it's converted to array */
            strength = COLLATE_IMPLICIT;
            location = exprLocation((*tent).expr as *mut Node);
        }
        T_List => {
            let _ = expression_tree_walker(node, assign_collations_walker, &raw mut loccontext);

            /*
             * When processing a list, collation state just bubbles up from
             * the list elements.
             */
            collation = loccontext.collation;
            strength = loccontext.strength;
            location = loccontext.location;
        }

        T_Var
        | T_Const
        | T_Param
        | T_CoerceToDomainValue
        | T_CaseTestExpr
        | T_SetToDefault
        | T_CurrentOfExpr => {
            /*
             * General case for childless expression nodes.  These should
             * already have a collation assigned; it is not this function's
             * responsibility to look into the catalogs for base-case
             * information.
             */
            collation = exprCollation(node);

            /*
             * Note: in most cases, there will be an assigned collation
             * whenever type_is_collatable(exprType(node)); but an exception
             * occurs for a Var referencing a subquery output column for which
             * a unique collation was not determinable.  That may lead to a
             * runtime failure if a collation-sensitive function is applied to
             * the Var.
             */

            if OidIsValid(collation) {
                strength = COLLATE_IMPLICIT;
            } else {
                strength = COLLATE_NONE;
            }
            location = exprLocation(node);
        }

        _ => {
            /*
             * General case for most expression nodes with children. First
             * recurse, then figure out what to assign to this node.
             */
            let typcollation: Oid;

            /*
             * For most node types, we want to treat all the child
             * expressions alike; but there are a few exceptions, hence
             * this inner switch.
             */
            match nodeTag(node) {
                T_Aggref => {
                    /*
                     * Aggref is messy enough that we give it its own
                     * function, in fact three of them.  The FILTER
                     * clause is independent of the rest of the
                     * aggregate, however, so it can be processed
                     * separately.
                     */
                    let aggref: *mut Aggref = node as *mut Aggref;

                    match (*aggref).aggkind as u8 {
                        AGGKIND_NORMAL => {
                            assign_aggregate_collations(aggref, &raw mut loccontext);
                        }
                        AGGKIND_ORDERED_SET => {
                            assign_ordered_set_collations(aggref, &raw mut loccontext);
                        }
                        AGGKIND_HYPOTHETICAL => {
                            assign_hypothetical_collations(aggref, &raw mut loccontext);
                        }
                        _ => {
                            elog!(
                                ERROR,
                                "unrecognized aggkind: %d",
                                (*aggref).aggkind as c_int
                            );
                        }
                    }

                    assign_expr_collations((*context).pstate, (*aggref).aggfilter as *mut Node);
                }
                T_WindowFunc => {
                    /*
                     * WindowFunc requires special processing only for
                     * its aggfilter clause, as for aggregates.
                     */
                    let wfunc: *mut WindowFunc = node as *mut WindowFunc;

                    let _ =
                        assign_collations_walker((*wfunc).args as *mut Node, &raw mut loccontext);

                    assign_expr_collations((*context).pstate, (*wfunc).aggfilter as *mut Node);
                }
                T_CaseExpr => {
                    /*
                     * CaseExpr is a special case because we do not
                     * want to recurse into the test expression (if
                     * any).  It was already marked with collations
                     * during transformCaseExpr, and furthermore its
                     * collation is not relevant to the result of the
                     * CASE --- only the output expressions are.
                     */
                    let expr: *mut CaseExpr = node as *mut CaseExpr;
                    let mut lc: *mut ListCell;

                    foreach!(lc, (*expr).args, {
                        let when: *mut CaseWhen = lfirst_node::<CaseWhen>(T_CaseWhen, lc);

                        /*
                         * The condition expressions mustn't affect
                         * the CASE's result collation either; but
                         * since they are known to yield boolean, it's
                         * safe to recurse directly on them --- they
                         * won't change loccontext.
                         */
                        let _ = assign_collations_walker(
                            (*when).expr as *mut Node,
                            &raw mut loccontext,
                        );
                        let _ = assign_collations_walker(
                            (*when).result as *mut Node,
                            &raw mut loccontext,
                        );
                    });
                    let _ = assign_collations_walker(
                        (*expr).defresult as *mut Node,
                        &raw mut loccontext,
                    );
                }
                T_SubscriptingRef => {
                    /*
                     * The subscripts are treated as independent
                     * expressions not contributing to the node's
                     * collation.  Only the container, and the source
                     * expression if any, contribute.  (This models
                     * the old behavior, in which the subscripts could
                     * be counted on to be integers and thus not
                     * contribute anything.)
                     */
                    let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;

                    assign_expr_collations(
                        (*context).pstate,
                        (*sbsref).refupperindexpr as *mut Node,
                    );
                    assign_expr_collations(
                        (*context).pstate,
                        (*sbsref).reflowerindexpr as *mut Node,
                    );
                    let _ = assign_collations_walker(
                        (*sbsref).refexpr as *mut Node,
                        &raw mut loccontext,
                    );
                    let _ = assign_collations_walker(
                        (*sbsref).refassgnexpr as *mut Node,
                        &raw mut loccontext,
                    );
                }
                _ => {
                    /*
                     * Normal case: all child expressions contribute
                     * equally to loccontext.
                     */
                    let _ =
                        expression_tree_walker(node, assign_collations_walker, &raw mut loccontext);
                }
            }

            /*
             * Now figure out what collation to assign to this node.
             */
            typcollation = get_typcollation(exprType(node));
            if OidIsValid(typcollation) {
                /* Node's result is collatable; what about its input? */
                if loccontext.strength > COLLATE_NONE {
                    /* Collation state bubbles up from children. */
                    collation = loccontext.collation;
                    strength = loccontext.strength;
                    location = loccontext.location;
                } else {
                    /*
                     * Collatable output produced without any collatable
                     * input.  Use the type's collation (which is usually
                     * DEFAULT_COLLATION_OID, but might be different for a
                     * domain).
                     */
                    collation = typcollation;
                    strength = COLLATE_IMPLICIT;
                    location = exprLocation(node);
                }
            } else {
                /* Node's result type isn't collatable. */
                collation = InvalidOid;
                strength = COLLATE_NONE;
                location = -1; /* won't be used */
            }

            /*
             * Save the result collation into the expression node. If the
             * state is COLLATE_CONFLICT, we'll set the collation to
             * InvalidOid, which might result in an error at runtime.
             */
            if strength == COLLATE_CONFLICT {
                exprSetCollation(node, InvalidOid);
            } else {
                exprSetCollation(node, collation);
            }

            /*
             * Likewise save the input collation, which is the one that
             * any function called by this node should use.
             */
            if loccontext.strength == COLLATE_CONFLICT {
                exprSetInputCollation(node, InvalidOid);
            } else {
                exprSetInputCollation(node, loccontext.collation);
            }
        }
    }

    /*
     * Now, merge my information into my parent's state.
     */
    merge_collation_state(
        collation,
        strength,
        location,
        loccontext.collation2,
        loccontext.location2,
        context,
    );

    false
}

/*
 * Merge collation state of a subexpression into the context for its parent.
 */
unsafe fn merge_collation_state(
    collation: Oid,
    strength: CollateStrength,
    location: c_int,
    collation2: Oid,
    location2: c_int,
    context: *mut assign_collations_context,
) {
    pg_func!(merge_collation_state);
    /*
     * If the collation strength for this node is different from what's
     * already in *context, then this node either dominates or is dominated by
     * earlier siblings.
     */
    if strength > (*context).strength {
        /* Override previous parent state */
        (*context).collation = collation;
        (*context).strength = strength;
        (*context).location = location;
        /* Bubble up error info if applicable */
        if strength == COLLATE_CONFLICT {
            (*context).collation2 = collation2;
            (*context).location2 = location2;
        }
    } else if strength == (*context).strength {
        /* Merge, or detect error if there's a collation conflict */
        match strength {
            COLLATE_NONE => { /* Nothing + nothing is still nothing */ }
            COLLATE_IMPLICIT => {
                if collation != (*context).collation {
                    /*
                     * Non-default implicit collation always beats default.
                     */
                    if (*context).collation == DEFAULT_COLLATION_OID as Oid {
                        /* Override previous parent state */
                        (*context).collation = collation;
                        (*context).strength = strength;
                        (*context).location = location;
                    } else if collation != DEFAULT_COLLATION_OID as Oid {
                        /*
                         * Oops, we have a conflict.  We cannot throw error
                         * here, since the conflict could be resolved by a
                         * later sibling CollateExpr, or the parent might not
                         * care about collation anyway.  Return enough info to
                         * throw the error later, if needed.
                         */
                        (*context).strength = COLLATE_CONFLICT;
                        (*context).collation2 = collation;
                        (*context).location2 = location;
                    }
                }
            }
            COLLATE_CONFLICT => { /* We're still conflicted ... */ }
            COLLATE_EXPLICIT => {
                if collation != (*context).collation {
                    /*
                     * Oops, we have a conflict of explicit COLLATE clauses.
                     * Here we choose to throw error immediately; that is what
                     * the SQL standard says to do, and there's no good reason
                     * to be less strict.
                     */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_COLLATION_MISMATCH),
                        errmsg!(
                            "collation mismatch between explicit collations \"%s\" and \"%s\"",
                            get_collation_name((*context).collation),
                            get_collation_name(collation)
                        ),
                        parser_errposition((*context).pstate, location)
                    );
                }
            }
            /* the C's switch has no default: no other value reaches it */
            _ => {}
        }
    }
}

/*
 * Aggref is a special case because expressions used only for ordering
 * shouldn't be taken to conflict with each other or with regular args,
 * indeed shouldn't affect the aggregate's result collation at all.
 * We handle this by applying assign_expr_collations() to them rather than
 * passing down our loccontext.
 *
 * Note that we recurse to each TargetEntry, not directly to its contained
 * expression, so that the case above for T_TargetEntry will complain if we
 * can't resolve a collation for an ORDER BY item (whether or not it is also
 * a normal aggregate arg).
 *
 * We need not recurse into the aggorder or aggdistinct lists, because those
 * contain only SortGroupClause nodes which we need not process.
 */
unsafe fn assign_aggregate_collations(
    aggref: *mut Aggref,
    loccontext: *mut assign_collations_context,
) {
    let mut lc: *mut ListCell;

    /* Plain aggregates have no direct args */
    Assert!((*aggref).aggdirectargs.is_null());

    /* Process aggregated args, holding resjunk ones at arm's length */
    foreach!(lc, (*aggref).args, {
        let tle: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, lc);

        if (*tle).resjunk {
            assign_expr_collations((*loccontext).pstate, tle as *mut Node);
        } else {
            let _ = assign_collations_walker(tle as *mut Node, loccontext);
        }
    });
}

/*
 * For ordered-set aggregates, it's somewhat unclear how best to proceed.
 * The spec-defined inverse distribution functions have only one sort column
 * and don't return collatable types, but this is clearly too restrictive in
 * the general case.  Our solution is to consider that the aggregate's direct
 * arguments contribute normally to determination of the aggregate's own
 * collation, while aggregated arguments contribute only when the aggregate
 * is designed to have exactly one aggregated argument (i.e., it has a single
 * aggregated argument and is non-variadic).  If it can have more than one
 * aggregated argument, we process the aggregated arguments as independent
 * sort columns.  This avoids throwing error for something like
 *		agg(...) within group (order by x collate "foo", y collate "bar")
 * while also guaranteeing that variadic aggregates don't change in behavior
 * depending on how many sort columns a particular call happens to have.
 *
 * Otherwise this is much like the plain-aggregate case.
 */
unsafe fn assign_ordered_set_collations(
    aggref: *mut Aggref,
    loccontext: *mut assign_collations_context,
) {
    let merge_sort_collations: bool;
    let mut lc: *mut ListCell;

    /* Merge sort collations to parent only if there can be only one */
    merge_sort_collations =
        list_length((*aggref).args) == 1 && get_func_variadictype((*aggref).aggfnoid) == InvalidOid;

    /* Direct args, if any, are normal children of the Aggref node */
    let _ = assign_collations_walker((*aggref).aggdirectargs as *mut Node, loccontext);

    /* Process aggregated args appropriately */
    foreach!(lc, (*aggref).args, {
        let tle: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, lc);

        if merge_sort_collations {
            let _ = assign_collations_walker(tle as *mut Node, loccontext);
        } else {
            assign_expr_collations((*loccontext).pstate, tle as *mut Node);
        }
    });
}

/*
 * Hypothetical-set aggregates are even more special: per spec, we need to
 * unify the collations of each pair of hypothetical and aggregated args.
 * And we need to force the choice of collation down into the sort column
 * to ensure that the sort happens with the chosen collation.  Other than
 * that, the behavior is like regular ordered-set aggregates.  Note that
 * hypothetical direct arguments contribute to the aggregate collation
 * only when their partner aggregated arguments do.
 */
unsafe fn assign_hypothetical_collations(
    aggref: *mut Aggref,
    loccontext: *mut assign_collations_context,
) {
    pg_func!(assign_hypothetical_collations);
    let mut h_cell: *mut ListCell = list_head((*aggref).aggdirectargs);
    let mut s_cell: *mut ListCell = list_head((*aggref).args);
    let merge_sort_collations: bool;
    let mut extra_args: c_int;

    /* Merge sort collations to parent only if there can be only one */
    merge_sort_collations =
        list_length((*aggref).args) == 1 && get_func_variadictype((*aggref).aggfnoid) == InvalidOid;

    /* Process any non-hypothetical direct args */
    extra_args = list_length((*aggref).aggdirectargs) - list_length((*aggref).args);
    Assert!(extra_args >= 0);
    /* while (extra_args-- > 0); extra_args is not read after the loop */
    while extra_args > 0 {
        extra_args -= 1;
        let _ = assign_collations_walker(*lfirst(h_cell) as *mut Node, loccontext);
        h_cell = lnext((*aggref).aggdirectargs, h_cell);
    }

    /* Scan hypothetical args and aggregated args in parallel */
    while !h_cell.is_null() && !s_cell.is_null() {
        let h_arg: *mut Node = *lfirst(h_cell) as *mut Node;
        let s_tle: *mut TargetEntry = *lfirst(s_cell) as *mut TargetEntry;
        /* uninitialized in the C */
        let mut paircontext: assign_collations_context = core::mem::zeroed();

        /*
         * Assign collations internally in this pair of expressions, then
         * choose a common collation for them.  This should match
         * select_common_collation(), but we can't use that function as-is
         * because we need access to the whole collation state so we can
         * bubble it up to the aggregate function's level.
         */
        paircontext.pstate = (*loccontext).pstate;
        paircontext.collation = InvalidOid;
        paircontext.strength = COLLATE_NONE;
        paircontext.location = -1;
        /* Set these fields just to suppress uninitialized-value warnings: */
        paircontext.collation2 = InvalidOid;
        paircontext.location2 = -1;

        let _ = assign_collations_walker(h_arg, &raw mut paircontext);
        let _ = assign_collations_walker((*s_tle).expr as *mut Node, &raw mut paircontext);

        /* deal with collation conflict */
        if paircontext.strength == COLLATE_CONFLICT {
            ereport!(
                ERROR,
                errcode(ERRCODE_COLLATION_MISMATCH),
                errmsg!(
                    "collation mismatch between implicit collations \"%s\" and \"%s\"",
                    get_collation_name(paircontext.collation),
                    get_collation_name(paircontext.collation2)
                ),
                errhint!(
                    "You can choose the collation by applying the COLLATE clause to one or both expressions."
                ),
                parser_errposition(paircontext.pstate, paircontext.location2)
            );
        }

        /*
         * At this point paircontext.collation can be InvalidOid only if the
         * type is not collatable; no need to do anything in that case.  If we
         * do have to change the sort column's collation, do it by inserting a
         * RelabelType node into the sort column TLE.
         *
         * XXX This is pretty grotty for a couple of reasons:
         * assign_collations_walker isn't supposed to be changing the
         * expression structure like this, and a parse-time change of
         * collation ought to be signaled by a CollateExpr not a RelabelType
         * (the use of RelabelType for collation marking is supposed to be a
         * planner/executor thing only).  But we have no better alternative.
         * In particular, injecting a CollateExpr could result in the
         * expression being interpreted differently after dump/reload, since
         * we might be effectively promoting an implicit collation to
         * explicit.  This kluge is relying on ruleutils.c not printing a
         * COLLATE clause for a RelabelType, and probably on some other
         * fragile behaviors.
         */
        if OidIsValid(paircontext.collation)
            && paircontext.collation != exprCollation((*s_tle).expr as *mut Node)
        {
            (*s_tle).expr = makeRelabelType(
                (*s_tle).expr,
                exprType((*s_tle).expr as *mut Node),
                exprTypmod((*s_tle).expr as *mut Node),
                paircontext.collation,
                COERCE_IMPLICIT_CAST,
            ) as *mut Expr;
        }

        /*
         * If appropriate, merge this column's collation state up to the
         * aggregate function.
         */
        if merge_sort_collations {
            merge_collation_state(
                paircontext.collation,
                paircontext.strength,
                paircontext.location,
                paircontext.collation2,
                paircontext.location2,
                loccontext,
            );
        }

        h_cell = lnext((*aggref).aggdirectargs, h_cell);
        s_cell = lnext((*aggref).args, s_cell);
    }
    Assert!(h_cell.is_null() && s_cell.is_null());
}
