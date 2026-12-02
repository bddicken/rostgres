/*-------------------------------------------------------------------------
 *
 * rewriteHandler.rs
 *		Primary module of query rewriter.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/rewrite/rewriteHandler.rs
 *
 * Ported from rewriteHandler.c.
 *
 * NOTES
 *	  Some of the terms used in this file are of historic nature: "retrieve"
 *	  was the PostQUEL keyword for what today is SELECT. "RIR" stands for
 *	  "Retrieve-Instead-Retrieve", that is an ON SELECT DO INSTEAD SELECT rule
 *	  (which has to be unconditional and where only one rule can exist on each
 *	  relation).
 *
 * Port notes.
 *
 * The C's forward declarations of the static functions have no
 * counterpart.  The two walkers (acquireLocksOnSubLinks, fireRIRonSubLink)
 * are called through a function pointer by expression_tree_walker and
 * query_tree_walker, so they are extern "C" without being exported.
 * gettext_noop("...") is the bare literal, as the C macro expands to it;
 * _() is written gettext(), its expansion.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(AcquireRewriteLocks(_, _, _));
pg_check_decl!(build_column_default(_, _));
pg_check_decl!(get_view_query(_));
pg_check_decl!(view_has_instead_trigger(_, _, _));
pg_check_decl!(view_query_is_auto_updatable(_, _));
pg_check_decl!(relation_is_updatable(_, _, _, _));
pg_check_decl!(error_view_not_updatable(_, _, _, _));
pg_check_decl!(expand_generated_columns_in_expr(_, _, _));
pg_check_decl!(build_generation_expression(_, _));
pg_check_decl!(QueryRewrite(_));

/* We use a list of these to detect recursion in RewriteQuery */
#[repr(C)]
struct rewrite_event {
    relation: Oid,  /* OID of relation having rules */
    event: CmdType, /* type of rule being fired */
}

#[repr(C)]
struct acquireLocksOnSubLinks_context {
    for_execute: bool, /* AcquireRewriteLocks' forExecute param */
}

#[repr(C)]
struct fireRIRonSubLink_context {
    activeRIRs: *mut List,
    hasRowSecurity: bool,
}

/* layouts as the C compiler gives them (sizeof, offsetof) */
const _: () = assert!(size_of::<rewrite_event>() == 8);
const _: () = assert!(offset_of!(rewrite_event, relation) == 0);
const _: () = assert!(offset_of!(rewrite_event, event) == 4);
const _: () = assert!(size_of::<acquireLocksOnSubLinks_context>() == 1);
const _: () = assert!(offset_of!(acquireLocksOnSubLinks_context, for_execute) == 0);
const _: () = assert!(size_of::<fireRIRonSubLink_context>() == 16);
const _: () = assert!(offset_of!(fireRIRonSubLink_context, activeRIRs) == 0);
const _: () = assert!(offset_of!(fireRIRonSubLink_context, hasRowSecurity) == 8);

/*
 * AcquireRewriteLocks -
 *	  Acquire suitable locks on all the relations mentioned in the Query.
 *	  These locks will ensure that the relation schemas don't change under us
 *	  while we are rewriting, planning, and executing the query.
 *
 * Caution: this may modify the querytree, therefore caller should usually
 * have done a copyObject() to make a writable copy of the querytree in the
 * current memory context.
 *
 * forExecute indicates that the query is about to be executed.  If so,
 * we'll acquire the lock modes specified in the RTE rellockmode fields.
 * If forExecute is false, AccessShareLock is acquired on all relations.
 * This case is suitable for ruleutils.c, for example, where we only need
 * schema stability and we don't intend to actually modify any relations.
 *
 * forUpdatePushedDown indicates that a pushed-down FOR [KEY] UPDATE/SHARE
 * applies to the current subquery, requiring all rels to be opened with at
 * least RowShareLock.  This should always be false at the top of the
 * recursion.  When it is true, we adjust RTE rellockmode fields to reflect
 * the higher lock level.  This flag is ignored if forExecute is false.
 *
 * A secondary purpose of this routine is to fix up JOIN RTE references to
 * dropped columns (see details below).  Such RTEs are modified in-place.
 *
 * This processing can, and for efficiency's sake should, be skipped when the
 * querytree has just been built by the parser: parse analysis already got
 * all the same locks we'd get here, and the parser will have omitted dropped
 * columns from JOINs to begin with.  But we must do this whenever we are
 * dealing with a querytree produced earlier than the current command.
 *
 * About JOINs and dropped columns: although the parser never includes an
 * already-dropped column in a JOIN RTE's alias var list, it is possible for
 * such a list in a stored rule to include references to dropped columns.
 * (If the column is not explicitly referenced anywhere else in the query,
 * the dependency mechanism won't consider it used by the rule and so won't
 * prevent the column drop.)  To support get_rte_attribute_is_dropped(), we
 * replace join alias vars that reference dropped columns with null pointers.
 *
 * (In PostgreSQL 8.0, we did not do this processing but instead had
 * get_rte_attribute_is_dropped() recurse to detect dropped columns in joins.
 * That approach had horrible performance unfortunately; in particular
 * construction of a nested join was O(N^2) in the nesting depth.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AcquireRewriteLocks(
    parsetree: *mut Query,
    forExecute: bool,
    forUpdatePushedDown: bool,
) {
    pg_func!(AcquireRewriteLocks);
    let mut l: *mut ListCell;
    let mut rt_index: c_int;
    let mut context: acquireLocksOnSubLinks_context =
        acquireLocksOnSubLinks_context { for_execute: false }; /* uninitialized in the C */

    context.for_execute = forExecute;

    /*
     * First, process RTEs of the current query level.
     */
    rt_index = 0;
    foreach!(l, (*parsetree).rtable, {
        let rte: *mut RangeTblEntry = *lfirst(l) as *mut RangeTblEntry;
        let rel: Relation;
        let lockmode: LOCKMODE;
        let mut newaliasvars: *mut List;
        let mut curinputvarno: Index;
        let mut curinputrte: *mut RangeTblEntry;
        let mut ll: *mut ListCell;

        rt_index += 1;
        match (*rte).rtekind {
            RTE_RELATION => {
                /*
                 * Grab the appropriate lock type for the relation, and do not
                 * release it until end of transaction.  This protects the
                 * rewriter, planner, and executor against schema changes
                 * mid-query.
                 *
                 * If forExecute is false, ignore rellockmode and just use
                 * AccessShareLock.
                 */
                if !forExecute {
                    lockmode = AccessShareLock as LOCKMODE;
                } else if forUpdatePushedDown {
                    /* Upgrade RTE's lock mode to reflect pushed-down lock */
                    if (*rte).rellockmode == AccessShareLock as c_int {
                        (*rte).rellockmode = RowShareLock as c_int;
                    }
                    lockmode = (*rte).rellockmode;
                } else {
                    lockmode = (*rte).rellockmode;
                }

                rel = relation_open((*rte).relid, lockmode);

                /*
                 * While we have the relation open, update the RTE's relkind,
                 * just in case it changed since this rule was made.
                 */
                (*rte).relkind = (*(*rel).rd_rel).relkind;

                relation_close(rel, NoLock as LOCKMODE);
            }

            RTE_JOIN => {
                /*
                 * Scan the join's alias var list to see if any columns have
                 * been dropped, and if so replace those Vars with null
                 * pointers.
                 *
                 * Since a join has only two inputs, we can expect to see
                 * multiple references to the same input RTE; optimize away
                 * multiple fetches.
                 */
                newaliasvars = NIL;
                curinputvarno = 0;
                curinputrte = null_mut();
                foreach!(ll, (*rte).joinaliasvars, {
                    let mut aliasitem: *mut Var = *lfirst(ll) as *mut Var;
                    let mut aliasvar: *mut Var = aliasitem;

                    /* Look through any implicit coercion */
                    aliasvar = strip_implicit_coercions(aliasvar as *mut Node) as *mut Var;

                    /*
                     * If the list item isn't a simple Var, then it must
                     * represent a merged column, ie a USING column, and so it
                     * couldn't possibly be dropped, since it's referenced in
                     * the join clause.  (Conceivably it could also be a null
                     * pointer already?  But that's OK too.)
                     */
                    if !aliasvar.is_null() && IsA(aliasvar, T_Var) {
                        /*
                         * The elements of an alias list have to refer to
                         * earlier RTEs of the same rtable, because that's the
                         * order the planner builds things in.  So we already
                         * processed the referenced RTE, and so it's safe to
                         * use get_rte_attribute_is_dropped on it. (This might
                         * not hold after rewriting or planning, but it's OK
                         * to assume here.)
                         */
                        Assert!((*aliasvar).varlevelsup == 0);
                        if (*aliasvar).varno as Index != curinputvarno {
                            curinputvarno = (*aliasvar).varno as Index;
                            if curinputvarno >= rt_index as Index {
                                elog!(
                                    ERROR,
                                    "unexpected varno %d in JOIN RTE %d",
                                    curinputvarno as c_int,
                                    rt_index
                                );
                            }
                            curinputrte = rt_fetch(curinputvarno as c_int, (*parsetree).rtable);
                        }
                        if get_rte_attribute_is_dropped(curinputrte, (*aliasvar).varattno) {
                            /* Replace the join alias item with a NULL */
                            aliasitem = null_mut();
                        }
                    }
                    newaliasvars = lappend(newaliasvars, aliasitem as *mut c_void);
                });
                (*rte).joinaliasvars = newaliasvars;
            }

            RTE_SUBQUERY => {
                /*
                 * The subquery RTE itself is all right, but we have to
                 * recurse to process the represented subquery.
                 */
                AcquireRewriteLocks(
                    (*rte).subquery,
                    forExecute,
                    forUpdatePushedDown
                        || !get_parse_rowmark(parsetree, rt_index as Index).is_null(),
                );
            }

            _ => { /* ignore other types of RTEs */ }
        }
    });

    /* Recurse into subqueries in WITH */
    foreach!(l, (*parsetree).cteList, {
        let cte: *mut CommonTableExpr = *lfirst(l) as *mut CommonTableExpr;

        AcquireRewriteLocks((*cte).ctequery as *mut Query, forExecute, false);
    });

    /*
     * Recurse into sublink subqueries, too.  But we already did the ones in
     * the rtable and cteList.
     */
    if (*parsetree).hasSubLinks {
        query_tree_walker(
            parsetree,
            acquireLocksOnSubLinks,
            &raw mut context,
            QTW_IGNORE_RC_SUBQUERIES as c_int,
        );
    }
}

/*
 * Walker to find sublink subqueries for AcquireRewriteLocks
 */
unsafe extern "C" fn acquireLocksOnSubLinks(
    node: *mut Node,
    context: *mut acquireLocksOnSubLinks_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_SubLink) {
        let sub: *mut SubLink = node as *mut SubLink;

        /* Do what we came for */
        AcquireRewriteLocks(
            (*sub).subselect as *mut Query,
            (*context).for_execute,
            false,
        );
        /* Fall through to process lefthand args of SubLink */
    }

    /*
     * Do NOT recurse into Query nodes, because AcquireRewriteLocks already
     * processed subselects of subselects for us.
     */
    expression_tree_walker(node, acquireLocksOnSubLinks, context)
}

/*
 * rewriteRuleAction -
 *	  Rewrite the rule action with appropriate qualifiers (taken from
 *	  the triggering query).
 *
 * Input arguments:
 *	parsetree - original query
 *	rule_action - one action (query) of a rule
 *	rule_qual - WHERE condition of rule, or NULL if unconditional
 *	rt_index - RT index of result relation in original query
 *	event - type of rule event
 * Output arguments:
 *	*returning_flag - set true if we rewrite RETURNING clause in rule_action
 *					(must be initialized to false)
 * Return value:
 *	rewritten form of rule_action
 */
unsafe fn rewriteRuleAction(
    parsetree: *mut Query,
    mut rule_action: *mut Query,
    mut rule_qual: *mut Node,
    rt_index: c_int,
    event: CmdType,
    returning_flag: *mut bool,
) -> *mut Query {
    pg_func!(rewriteRuleAction);
    let current_varno: c_int;
    let new_varno: c_int;
    let rt_length: c_int;
    let mut sub_action: *mut Query;
    let mut sub_action_ptr: *mut *mut Query = null_mut();
    let mut context: acquireLocksOnSubLinks_context =
        acquireLocksOnSubLinks_context { for_execute: false }; /* uninitialized in the C */
    let mut lc: *mut ListCell;

    context.for_execute = true;

    /*
     * Make modifiable copies of rule action and qual (what we're passed are
     * the stored versions in the relcache; don't touch 'em!).
     */
    rule_action = copyObject(rule_action);
    rule_qual = copyObject(rule_qual);

    /*
     * Acquire necessary locks and fix any deleted JOIN RTE entries.
     */
    AcquireRewriteLocks(rule_action, true, false);
    let _ = acquireLocksOnSubLinks(rule_qual, &raw mut context);

    current_varno = rt_index;
    rt_length = list_length((*parsetree).rtable);
    new_varno = PRS2_NEW_VARNO as c_int + rt_length;

    /*
     * Adjust rule action and qual to offset its varnos, so that we can merge
     * its rtable with the main parsetree's rtable.
     *
     * If the rule action is an INSERT...SELECT, the OLD/NEW rtable entries
     * will be in the SELECT part, and we have to modify that rather than the
     * top-level INSERT (kluge!).
     */
    sub_action = getInsertSelectQuery(rule_action, &raw mut sub_action_ptr);

    OffsetVarNodes(sub_action as *mut Node, rt_length, 0);
    OffsetVarNodes(rule_qual, rt_length, 0);
    /* but references to OLD should point at original rt_index */
    ChangeVarNodes(
        sub_action as *mut Node,
        PRS2_OLD_VARNO as c_int + rt_length,
        rt_index,
        0,
    );
    ChangeVarNodes(rule_qual, PRS2_OLD_VARNO as c_int + rt_length, rt_index, 0);

    /*
     * Mark any subquery RTEs in the rule action as LATERAL if they contain
     * Vars referring to the current query level (references to NEW/OLD).
     * Those really are lateral references, but we've historically not
     * required users to mark such subqueries with LATERAL explicitly.  But
     * the planner will complain if such Vars exist in a non-LATERAL subquery,
     * so we have to fix things up here.
     */
    foreach!(lc, (*sub_action).rtable, {
        let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;

        if (*rte).rtekind == RTE_SUBQUERY
            && !(*rte).lateral
            && contain_vars_of_level((*rte).subquery as *mut Node, 1)
        {
            (*rte).lateral = true;
        }
    });

    /*
     * Generate expanded rtable consisting of main parsetree's rtable plus
     * rule action's rtable; this becomes the complete rtable for the rule
     * action.  Some of the entries may be unused after we finish rewriting,
     * but we leave them all in place to avoid having to adjust the query's
     * varnos.  RT entries that are not referenced in the completed jointree
     * will be ignored by the planner, so they do not affect query semantics.
     *
     * Also merge RTEPermissionInfo lists to ensure that all permissions are
     * checked correctly.
     *
     * If the rule is INSTEAD, then the original query won't be executed at
     * all, and so its rteperminfos must be preserved so that the executor
     * will do the correct permissions checks on the relations referenced in
     * it. This allows us to check that the caller has, say, insert-permission
     * on a view, when the view is not semantically referenced at all in the
     * resulting query.
     *
     * When a rule is not INSTEAD, the permissions checks done using the
     * copied entries will be redundant with those done during execution of
     * the original query, but we don't bother to treat that case differently.
     *
     * NOTE: because planner will destructively alter rtable and rteperminfos,
     * we must ensure that rule action's lists are separate and shares no
     * substructure with the main query's lists.  Hence do a deep copy here
     * for both.
     */
    {
        let rtable_tail: *mut List = (*sub_action).rtable;
        let perminfos_tail: *mut List = (*sub_action).rteperminfos;

        /*
         * RewriteQuery relies on the fact that RT entries from the original
         * query appear at the start of the expanded rtable, so we put the
         * action's original table at the end of the list.
         */
        (*sub_action).rtable = copyObject((*parsetree).rtable);
        (*sub_action).rteperminfos = copyObject((*parsetree).rteperminfos);
        CombineRangeTables(
            &raw mut (*sub_action).rtable,
            &raw mut (*sub_action).rteperminfos,
            rtable_tail,
            perminfos_tail,
        );
    }

    /*
     * There could have been some SubLinks in parsetree's rtable, in which
     * case we'd better mark the sub_action correctly.
     */
    if (*parsetree).hasSubLinks && !(*sub_action).hasSubLinks {
        foreach!(lc, (*parsetree).rtable, {
            let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;

            match (*rte).rtekind {
                RTE_RELATION => {
                    (*sub_action).hasSubLinks =
                        checkExprHasSubLink((*rte).tablesample as *mut Node);
                }
                RTE_FUNCTION => {
                    (*sub_action).hasSubLinks = checkExprHasSubLink((*rte).functions as *mut Node);
                }
                RTE_TABLEFUNC => {
                    (*sub_action).hasSubLinks = checkExprHasSubLink((*rte).tablefunc as *mut Node);
                }
                RTE_VALUES => {
                    (*sub_action).hasSubLinks =
                        checkExprHasSubLink((*rte).values_lists as *mut Node);
                }
                _ => { /* other RTE types don't contain bare expressions */ }
            }
            (*sub_action).hasSubLinks |= checkExprHasSubLink((*rte).securityQuals as *mut Node);
            if (*sub_action).hasSubLinks {
                break; /* no need to keep scanning rtable */
            }
        });
    }

    /*
     * Also, we might have absorbed some RTEs with RLS conditions into the
     * sub_action.  If so, mark it as hasRowSecurity, whether or not those
     * RTEs will be referenced after we finish rewriting.  (Note: currently
     * this is a no-op because RLS conditions aren't added till later, but it
     * seems like good future-proofing to do this anyway.)
     */
    (*sub_action).hasRowSecurity |= (*parsetree).hasRowSecurity;

    /*
     * Each rule action's jointree should be the main parsetree's jointree
     * plus that rule's jointree, but usually *without* the original rtindex
     * that we're replacing (if present, which it won't be for INSERT). Note
     * that if the rule action refers to OLD, its jointree will add a
     * reference to rt_index.  If the rule action doesn't refer to OLD, but
     * either the rule_qual or the user query quals do, then we need to keep
     * the original rtindex in the jointree to provide data for the quals.  We
     * don't want the original rtindex to be joined twice, however, so avoid
     * keeping it if the rule action mentions it.
     *
     * As above, the action's jointree must not share substructure with the
     * main parsetree's.
     */
    if (*sub_action).commandType != CMD_UTILITY {
        let keeporig: bool;
        let newjointree: *mut List;

        Assert!(!(*sub_action).jointree.is_null());
        keeporig = (!rangeTableEntry_used((*sub_action).jointree as *mut Node, rt_index, 0))
            && (rangeTableEntry_used(rule_qual, rt_index, 0)
                || rangeTableEntry_used((*(*parsetree).jointree).quals, rt_index, 0));
        newjointree = adjustJoinTreeList(parsetree, !keeporig, rt_index);
        if newjointree != NIL {
            /*
             * If sub_action is a setop, manipulating its jointree will do no
             * good at all, because the jointree is dummy.  (Perhaps someday
             * we could push the joining and quals down to the member
             * statements of the setop?)
             */
            if !(*sub_action).setOperations.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("conditional UNION/INTERSECT/EXCEPT statements are not implemented")
                );
            }

            (*(*sub_action).jointree).fromlist =
                list_concat(newjointree, (*(*sub_action).jointree).fromlist);

            /*
             * There could have been some SubLinks in newjointree, in which
             * case we'd better mark the sub_action correctly.
             */
            if (*parsetree).hasSubLinks && !(*sub_action).hasSubLinks {
                (*sub_action).hasSubLinks = checkExprHasSubLink(newjointree as *mut Node);
            }
        }
    }

    /*
     * If the original query has any CTEs, copy them into the rule action. But
     * we don't need them for a utility action.
     */
    if (*parsetree).cteList != NIL && (*sub_action).commandType != CMD_UTILITY {
        /*
         * Annoying implementation restriction: because CTEs are identified by
         * name within a cteList, we can't merge a CTE from the original query
         * if it has the same name as any CTE in the rule action.
         *
         * This could possibly be fixed by using some sort of internally
         * generated ID, instead of names, to link CTE RTEs to their CTEs.
         * However, decompiling the results would be quite confusing; note the
         * merge of hasRecursive flags below, which could change the apparent
         * semantics of such redundantly-named CTEs.
         */
        foreach!(lc, (*parsetree).cteList, {
            let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;
            let mut lc2: *mut ListCell;

            foreach!(lc2, (*sub_action).cteList, {
                let cte2: *mut CommonTableExpr = *lfirst(lc2) as *mut CommonTableExpr;

                if strcmp((*cte).ctename, (*cte2).ctename) == 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "WITH query name \"%s\" appears in both a rule action and the query being rewritten",
                            (*cte).ctename
                        )
                    );
                }
            });
        });

        /*
         * OK, it's safe to combine the CTE lists.  Beware that RewriteQuery
         * knows we concatenate the lists in this order.
         */
        (*sub_action).cteList =
            list_concat((*sub_action).cteList, copyObject((*parsetree).cteList));
        /* ... and don't forget about the associated flags */
        (*sub_action).hasRecursive |= (*parsetree).hasRecursive;
        (*sub_action).hasModifyingCTE |= (*parsetree).hasModifyingCTE;

        /*
         * If rule_action is different from sub_action (i.e., the rule action
         * is an INSERT...SELECT), then we might have just added some
         * data-modifying CTEs that are not at the top query level.  This is
         * disallowed by the parser and we mustn't generate such trees here
         * either, so throw an error.
         *
         * Conceivably such cases could be supported by attaching the original
         * query's CTEs to rule_action not sub_action.  But to do that, we'd
         * have to increment ctelevelsup in RTEs and SubLinks copied from the
         * original query.  For now, it doesn't seem worth the trouble.
         */
        if (*sub_action).hasModifyingCTE && rule_action != sub_action {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "INSERT ... SELECT rule actions are not supported for queries having data-modifying statements in WITH"
                )
            );
        }
    }

    /*
     * Event Qualification forces copying of parsetree and splitting into two
     * queries one w/rule_qual, one w/NOT rule_qual. Also add user query qual
     * onto rule action
     */
    AddQual(sub_action, rule_qual);

    AddQual(sub_action, (*(*parsetree).jointree).quals);

    /*
     * Rewrite new.attribute with right hand side of target-list entry for
     * appropriate field name in insert/update.
     *
     * KLUGE ALERT: since ReplaceVarsFromTargetList returns a mutated copy, we
     * can't just apply it to sub_action; we have to remember to update the
     * sublink inside rule_action, too.
     */
    if (event == CMD_INSERT || event == CMD_UPDATE) && (*sub_action).commandType != CMD_UTILITY {
        let new_rte: *mut RangeTblEntry = rt_fetch(new_varno, (*sub_action).rtable);
        let new_rel: Relation;
        let mut gen_cols: *mut List;

        /*
         * The target list does not contain entries for generated columns
         * (they are removed by rewriteTargetListIU), so we must build entries
         * for them here, so that new.gen_col can be rewritten correctly.
         */
        new_rel = relation_open((*new_rte).relid, NoLock as LOCKMODE);
        gen_cols = get_generated_columns(new_rel, new_varno, true);
        relation_close(new_rel, NoLock as LOCKMODE);

        /*
         * The generated column expressions refer to new.attribute, so they
         * must be rewritten before they can be used as replacements.
         */
        gen_cols = ReplaceVarsFromTargetList(
            gen_cols as *mut Node,
            new_varno,
            0,
            new_rte,
            (*parsetree).targetList,
            (*sub_action).resultRelation,
            if event == CMD_UPDATE {
                REPLACEVARS_CHANGE_VARNO
            } else {
                REPLACEVARS_SUBSTITUTE_NULL
            },
            current_varno,
            &raw mut (*sub_action).hasSubLinks,
        ) as *mut List;

        /*
         * Now rewrite new.attribute in sub_action, using both the target list
         * and the rewritten generated column expressions.
         */
        sub_action = ReplaceVarsFromTargetList(
            sub_action as *mut Node,
            new_varno,
            0,
            new_rte,
            list_concat(gen_cols, (*parsetree).targetList),
            (*sub_action).resultRelation,
            if event == CMD_UPDATE {
                REPLACEVARS_CHANGE_VARNO
            } else {
                REPLACEVARS_SUBSTITUTE_NULL
            },
            current_varno,
            null_mut(),
        ) as *mut Query;
        if !sub_action_ptr.is_null() {
            *sub_action_ptr = sub_action;
        } else {
            rule_action = sub_action;
        }
    }

    /*
     * If rule_action is INSERT .. ON CONFLICT DO SELECT, the parser should
     * have verified that it has a RETURNING clause, but we must also check
     * that the triggering query has a RETURNING clause.
     */
    if !(*rule_action).onConflict.is_null()
        && (*(*rule_action).onConflict).action == ONCONFLICT_SELECT
        && ((*rule_action).returningList.is_null() || (*parsetree).returningList.is_null())
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("ON CONFLICT DO SELECT requires a RETURNING clause"),
            errdetail!(
                "A rule action is INSERT ... ON CONFLICT DO SELECT, which requires a RETURNING clause."
            )
        );
    }

    /*
     * If rule_action has a RETURNING clause, then either throw it away if the
     * triggering query has no RETURNING clause, or rewrite it to emit what
     * the triggering query's RETURNING clause asks for.  Throw an error if
     * more than one rule has a RETURNING clause.
     */
    if (*parsetree).returningList.is_null() {
        (*rule_action).returningList = NIL;
    } else if !(*rule_action).returningList.is_null() {
        if *returning_flag {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot have RETURNING lists in multiple rules")
            );
        }
        *returning_flag = true;
        (*rule_action).returningList = ReplaceVarsFromTargetList(
            (*parsetree).returningList as *mut Node,
            (*parsetree).resultRelation,
            0,
            rt_fetch((*parsetree).resultRelation, (*parsetree).rtable),
            (*rule_action).returningList,
            (*rule_action).resultRelation,
            REPLACEVARS_REPORT_ERROR,
            0,
            &raw mut (*rule_action).hasSubLinks,
        ) as *mut List;

        /* use triggering query's aliases for OLD and NEW in RETURNING list */
        (*rule_action).returningOldAlias = (*parsetree).returningOldAlias;
        (*rule_action).returningNewAlias = (*parsetree).returningNewAlias;

        /*
         * There could have been some SubLinks in parsetree's returningList,
         * in which case we'd better mark the rule_action correctly.
         */
        if (*parsetree).hasSubLinks && !(*rule_action).hasSubLinks {
            (*rule_action).hasSubLinks =
                checkExprHasSubLink((*rule_action).returningList as *mut Node);
        }
    }

    rule_action
}

/*
 * Copy the query's jointree list, and optionally attempt to remove any
 * occurrence of the given rt_index as a top-level join item (we do not look
 * for it within join items; this is OK because we are only expecting to find
 * it as an UPDATE or DELETE target relation, which will be at the top level
 * of the join).  Returns modified jointree list --- this is a separate copy
 * sharing no nodes with the original.
 */
unsafe fn adjustJoinTreeList(parsetree: *mut Query, removert: bool, rt_index: c_int) -> *mut List {
    let mut newjointree: *mut List = copyObject((*(*parsetree).jointree).fromlist);
    let mut l: *mut ListCell;

    if removert {
        foreach!(l, newjointree, l__state, {
            let rtr: *mut RangeTblRef = *lfirst(l) as *mut RangeTblRef;

            if IsA(rtr, T_RangeTblRef) && (*rtr).rtindex == rt_index {
                newjointree = foreach_delete_current!(newjointree, l__state);
                break;
            }
        });
    }
    newjointree
}

/*
 * rewriteTargetListIU - rewrite INSERT/UPDATE targetlist into standard form
 *
 * This has the following responsibilities:
 *
 * 1. For an INSERT, add tlist entries to compute default values for any
 * attributes that have defaults and are not assigned to in the given tlist.
 * (We do not insert anything for default-less attributes, however.  The
 * planner will later insert NULLs for them, but there's no reason to slow
 * down rewriter processing with extra tlist nodes.)  Also, for both INSERT
 * and UPDATE, replace explicit DEFAULT specifications with column default
 * expressions.
 *
 * 2. Merge multiple entries for the same target attribute, or declare error
 * if we can't.  Multiple entries are only allowed for INSERT/UPDATE of
 * portions of an array or record field, for example
 *			UPDATE table SET foo[2] = 42, foo[4] = 43;
 * We can merge such operations into a single assignment op.  Essentially,
 * the expression we want to produce in this case is like
 *		foo = array_set_element(array_set_element(foo, 2, 42), 4, 43)
 *
 * 3. Sort the tlist into standard order: non-junk fields in order by resno,
 * then junk fields (these in no particular order).
 *
 * We must do items 1 and 2 before firing rewrite rules, else rewritten
 * references to NEW.foo will produce wrong or incomplete results.  Item 3
 * is not needed for rewriting, but it is helpful for the planner, and we
 * can do it essentially for free while handling the other items.
 *
 * If values_rte is non-NULL (i.e., we are doing a multi-row INSERT using
 * values from a VALUES RTE), we populate *unused_values_attrnos with the
 * attribute numbers of any unused columns from the VALUES RTE.  This can
 * happen for identity and generated columns whose targetlist entries are
 * replaced with generated expressions (if INSERT ... OVERRIDING USER VALUE is
 * used, or all the values to be inserted are DEFAULT).  This information is
 * required by rewriteValuesRTE() to handle any DEFAULT items in the unused
 * columns.  The caller must have initialized *unused_values_attrnos to NULL.
 */
unsafe fn rewriteTargetListIU(
    targetList: *mut List,
    commandType: CmdType,
    override_: OverridingKind,
    target_relation: Relation,
    values_rte: *mut RangeTblEntry,
    values_rte_index: c_int,
    unused_values_attrnos: *mut *mut Bitmapset,
) -> *mut List {
    pg_func!(rewriteTargetListIU);
    let new_tles: *mut *mut TargetEntry;
    let mut new_tlist: *mut List = NIL;
    let mut junk_tlist: *mut List = NIL;
    let mut att_tup: Form_pg_attribute;
    let mut attrno: c_int;
    let mut next_junk_attrno: c_int;
    let numattrs: c_int;
    let mut temp: *mut ListCell;
    let mut default_only_cols: *mut Bitmapset = null_mut();

    /*
     * We process the normal (non-junk) attributes by scanning the input tlist
     * once and transferring TLEs into an array, then scanning the array to
     * build an output tlist.  This avoids O(N^2) behavior for large numbers
     * of attributes.
     *
     * Junk attributes are tossed into a separate list during the same tlist
     * scan, then appended to the reconstructed tlist.
     */
    numattrs = RelationGetNumberOfAttributes(target_relation) as c_int;
    new_tles = palloc0((numattrs as Size).wrapping_mul(size_of::<*mut TargetEntry>()))
        as *mut *mut TargetEntry;
    next_junk_attrno = numattrs + 1;

    foreach!(temp, targetList, {
        let mut old_tle: *mut TargetEntry = *lfirst(temp) as *mut TargetEntry;

        if !(*old_tle).resjunk {
            /* Normal attr: stash it into new_tles[] */
            attrno = (*old_tle).resno as c_int;
            if attrno < 1 || attrno > numattrs {
                elog!(ERROR, "bogus resno %d in targetlist", attrno);
            }
            att_tup = TupleDescAttr((*target_relation).rd_att, attrno - 1);

            /* We can (and must) ignore deleted attributes */
            if (*att_tup).attisdropped {
                continue;
            }

            /* Merge with any prior assignment to same attribute */
            *new_tles.offset((attrno - 1) as isize) = process_matched_tle(
                old_tle,
                *new_tles.offset((attrno - 1) as isize),
                NameStr(&raw const (*att_tup).attname),
            );
        } else {
            /*
             * Copy all resjunk tlist entries to junk_tlist, and assign them
             * resnos above the last real resno.
             *
             * Typical junk entries include ORDER BY or GROUP BY expressions
             * (are these actually possible in an INSERT or UPDATE?), system
             * attribute references, etc.
             */

            /* Get the resno right, but don't copy unnecessarily */
            if (*old_tle).resno as c_int != next_junk_attrno {
                old_tle = flatCopyTargetEntry(old_tle);
                (*old_tle).resno = next_junk_attrno as AttrNumber;
            }
            junk_tlist = lappend(junk_tlist, old_tle as *mut c_void);
            next_junk_attrno += 1;
        }
    });

    attrno = 1;
    while attrno <= numattrs {
        let mut new_tle: *mut TargetEntry = *new_tles.offset((attrno - 1) as isize);
        let mut apply_default: bool;

        att_tup = TupleDescAttr((*target_relation).rd_att, attrno - 1);

        /* We can (and must) ignore deleted attributes */
        if (*att_tup).attisdropped {
            attrno += 1;
            continue;
        }

        /*
         * Handle the two cases where we need to insert a default expression:
         * it's an INSERT and there's no tlist entry for the column, or the
         * tlist entry is a DEFAULT placeholder node.
         */
        apply_default = (new_tle.is_null() && commandType == CMD_INSERT)
            || (!new_tle.is_null()
                && !(*new_tle).expr.is_null()
                && IsA((*new_tle).expr, T_SetToDefault));

        if commandType == CMD_INSERT {
            let mut values_attrno: c_int = 0;

            /* Source attribute number for values that come from a VALUES RTE */
            if !values_rte.is_null() && !new_tle.is_null() && IsA((*new_tle).expr, T_Var) {
                let var: *mut Var = (*new_tle).expr as *mut Var;

                if (*var).varno == values_rte_index {
                    values_attrno = (*var).varattno as c_int;
                }
            }

            /*
             * Can only insert DEFAULT into GENERATED ALWAYS identity columns,
             * unless either OVERRIDING USER VALUE or OVERRIDING SYSTEM VALUE
             * is specified.
             */
            if (*att_tup).attidentity == ATTRIBUTE_IDENTITY_ALWAYS as c_char && !apply_default {
                if override_ == OVERRIDING_USER_VALUE {
                    apply_default = true;
                } else if override_ != OVERRIDING_SYSTEM_VALUE {
                    /*
                     * If this column's values come from a VALUES RTE, test
                     * whether it contains only SetToDefault items.  Since the
                     * VALUES list might be quite large, we arrange to only
                     * scan it once.
                     */
                    if values_attrno != 0 {
                        if default_only_cols.is_null() {
                            default_only_cols = findDefaultOnlyColumns(values_rte);
                        }

                        if bms_is_member(values_attrno, default_only_cols) {
                            apply_default = true;
                        }
                    }

                    if !apply_default {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_GENERATED_ALWAYS),
                            errmsg!(
                                "cannot insert a non-DEFAULT value into column \"%s\"",
                                NameStr(&raw const (*att_tup).attname)
                            ),
                            errdetail!(
                                "Column \"%s\" is an identity column defined as GENERATED ALWAYS.",
                                NameStr(&raw const (*att_tup).attname)
                            ),
                            errhint!("Use OVERRIDING SYSTEM VALUE to override.")
                        );
                    }
                }
            }

            /*
             * Although inserting into a GENERATED BY DEFAULT identity column
             * is allowed, apply the default if OVERRIDING USER VALUE is
             * specified.
             */
            if (*att_tup).attidentity == ATTRIBUTE_IDENTITY_BY_DEFAULT as c_char
                && override_ == OVERRIDING_USER_VALUE
            {
                apply_default = true;
            }

            /*
             * Can only insert DEFAULT into generated columns.  (The
             * OVERRIDING clause does not apply to generated columns, so we
             * don't consider it here.)
             */
            if (*att_tup).attgenerated != 0 && !apply_default {
                /*
                 * If this column's values come from a VALUES RTE, test
                 * whether it contains only SetToDefault items, as above.
                 */
                if values_attrno != 0 {
                    if default_only_cols.is_null() {
                        default_only_cols = findDefaultOnlyColumns(values_rte);
                    }

                    if bms_is_member(values_attrno, default_only_cols) {
                        apply_default = true;
                    }
                }

                if !apply_default {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_GENERATED_ALWAYS),
                        errmsg!(
                            "cannot insert a non-DEFAULT value into column \"%s\"",
                            NameStr(&raw const (*att_tup).attname)
                        ),
                        errdetail!(
                            "Column \"%s\" is a generated column.",
                            NameStr(&raw const (*att_tup).attname)
                        )
                    );
                }
            }

            /*
             * For an INSERT from a VALUES RTE, return the attribute numbers
             * of any VALUES columns that will no longer be used (due to the
             * targetlist entry being replaced by a default expression).
             */
            if values_attrno != 0 && apply_default && !unused_values_attrnos.is_null() {
                *unused_values_attrnos = bms_add_member(*unused_values_attrnos, values_attrno);
            }
        }

        /*
         * Updates to identity and generated columns follow the same rules as
         * above, except that UPDATE doesn't admit OVERRIDING clauses.  Also,
         * the source can't be a VALUES RTE, so we needn't consider that.
         */
        if commandType == CMD_UPDATE {
            if (*att_tup).attidentity == ATTRIBUTE_IDENTITY_ALWAYS as c_char
                && !new_tle.is_null()
                && !apply_default
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_GENERATED_ALWAYS),
                    errmsg!(
                        "column \"%s\" can only be updated to DEFAULT",
                        NameStr(&raw const (*att_tup).attname)
                    ),
                    errdetail!(
                        "Column \"%s\" is an identity column defined as GENERATED ALWAYS.",
                        NameStr(&raw const (*att_tup).attname)
                    )
                );
            }

            if (*att_tup).attgenerated != 0 && !new_tle.is_null() && !apply_default {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_GENERATED_ALWAYS),
                    errmsg!(
                        "column \"%s\" can only be updated to DEFAULT",
                        NameStr(&raw const (*att_tup).attname)
                    ),
                    errdetail!(
                        "Column \"%s\" is a generated column.",
                        NameStr(&raw const (*att_tup).attname)
                    )
                );
            }
        }

        if (*att_tup).attgenerated != 0 {
            /*
             * virtual generated column stores a null value; stored generated
             * column will be fixed in executor
             */
            new_tle = null_mut();
        } else if apply_default {
            let mut new_expr: *mut Node;

            new_expr = build_column_default(target_relation, attrno);

            /*
             * If there is no default (ie, default is effectively NULL), we
             * can omit the tlist entry in the INSERT case, since the planner
             * can insert a NULL for itself, and there's no point in spending
             * any more rewriter cycles on the entry.  But in the UPDATE case
             * we've got to explicitly set the column to NULL.
             */
            if new_expr.is_null() {
                if commandType == CMD_INSERT {
                    new_tle = null_mut();
                } else {
                    new_expr = coerce_null_to_domain(
                        (*att_tup).atttypid,
                        (*att_tup).atttypmod,
                        (*att_tup).attcollation,
                        (*att_tup).attlen as c_int,
                        (*att_tup).attbyval,
                    );
                }
            }

            if !new_expr.is_null() {
                new_tle = makeTargetEntry(
                    new_expr as *mut Expr,
                    attrno as AttrNumber,
                    pstrdup(NameStr(&raw const (*att_tup).attname)),
                    false,
                );
            }
        }

        if !new_tle.is_null() {
            new_tlist = lappend(new_tlist, new_tle as *mut c_void);
        }
        attrno += 1;
    }

    pfree(new_tles as *mut c_void);

    list_concat(new_tlist, junk_tlist)
}

/*
 * Convert a matched TLE from the original tlist into a correct new TLE.
 *
 * This routine detects and handles multiple assignments to the same target
 * attribute.  (The attribute name is needed only for error messages.)
 */
unsafe fn process_matched_tle(
    src_tle: *mut TargetEntry,
    prior_tle: *mut TargetEntry,
    attrName: *const c_char,
) -> *mut TargetEntry {
    pg_func!(process_matched_tle);
    let result: *mut TargetEntry;
    let mut coerce_expr: *mut CoerceToDomain = null_mut();
    let mut src_expr: *mut Node;
    let mut prior_expr: *mut Node;
    let src_input: *mut Node;
    let prior_input: *mut Node;
    let mut priorbottom: *mut Node;
    let mut newexpr: *mut Node;

    if prior_tle.is_null() {
        /*
         * Normal case where this is the first assignment to the attribute.
         */
        return src_tle;
    }

    /*----------
     * Multiple assignments to same attribute.  Allow only if all are
     * FieldStore or SubscriptingRef assignment operations.  This is a bit
     * tricky because what we may actually be looking at is a nest of
     * such nodes; consider
     *		UPDATE tab SET col.fld1.subfld1 = x, col.fld2.subfld2 = y
     * The two expressions produced by the parser will look like
     *		FieldStore(col, fld1, FieldStore(placeholder, subfld1, x))
     *		FieldStore(col, fld2, FieldStore(placeholder, subfld2, y))
     * However, we can ignore the substructure and just consider the top
     * FieldStore or SubscriptingRef from each assignment, because it works to
     * combine these as
     *		FieldStore(FieldStore(col, fld1,
     *							  FieldStore(placeholder, subfld1, x)),
     *				   fld2, FieldStore(placeholder, subfld2, y))
     * Note the leftmost expression goes on the inside so that the
     * assignments appear to occur left-to-right.
     *
     * For FieldStore, instead of nesting we can generate a single
     * FieldStore with multiple target fields.  We must nest when
     * SubscriptingRefs are involved though.
     *
     * As a further complication, the destination column might be a domain,
     * resulting in each assignment containing a CoerceToDomain node over a
     * FieldStore or SubscriptingRef.  These should have matching target
     * domains, so we strip them and reconstitute a single CoerceToDomain over
     * the combined FieldStore/SubscriptingRef nodes.  (Notice that this has
     * the result that the domain's checks are applied only after we do all
     * the field or element updates, not after each one.  This is desirable.)
     *----------
     */
    src_expr = (*src_tle).expr as *mut Node;
    prior_expr = (*prior_tle).expr as *mut Node;

    if !src_expr.is_null()
        && IsA(src_expr, T_CoerceToDomain)
        && !prior_expr.is_null()
        && IsA(prior_expr, T_CoerceToDomain)
        && (*(src_expr as *mut CoerceToDomain)).resulttype
            == (*(prior_expr as *mut CoerceToDomain)).resulttype
    {
        /* we assume without checking that resulttypmod/resultcollid match */
        coerce_expr = src_expr as *mut CoerceToDomain;
        src_expr = (*(src_expr as *mut CoerceToDomain)).arg as *mut Node;
        prior_expr = (*(prior_expr as *mut CoerceToDomain)).arg as *mut Node;
    }

    src_input = get_assignment_input(src_expr);
    prior_input = get_assignment_input(prior_expr);
    if src_input.is_null() || prior_input.is_null() || exprType(src_expr) != exprType(prior_expr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("multiple assignments to same column \"%s\"", attrName)
        );
    }

    /*
     * Prior TLE could be a nest of assignments if we do this more than once.
     */
    priorbottom = prior_input;
    loop {
        let newbottom: *mut Node = get_assignment_input(priorbottom);

        if newbottom.is_null() {
            break; /* found the original Var reference */
        }
        priorbottom = newbottom;
    }
    if !equal(priorbottom as *const c_void, src_input as *const c_void) {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("multiple assignments to same column \"%s\"", attrName)
        );
    }

    /*
     * Looks OK to nest 'em.
     */
    if IsA(src_expr, T_FieldStore) {
        let fstore: *mut FieldStore = makeNode::<FieldStore>(T_FieldStore);

        if IsA(prior_expr, T_FieldStore) {
            /* combine the two */
            memcpy(
                fstore as *mut c_void,
                prior_expr as *const c_void,
                size_of::<FieldStore>(),
            );
            (*fstore).newvals = list_concat_copy(
                (*(prior_expr as *mut FieldStore)).newvals,
                (*(src_expr as *mut FieldStore)).newvals,
            );
            (*fstore).fieldnums = list_concat_copy(
                (*(prior_expr as *mut FieldStore)).fieldnums,
                (*(src_expr as *mut FieldStore)).fieldnums,
            );
        } else {
            /* general case, just nest 'em */
            memcpy(
                fstore as *mut c_void,
                src_expr as *const c_void,
                size_of::<FieldStore>(),
            );
            (*fstore).arg = prior_expr as *mut Expr;
        }
        newexpr = fstore as *mut Node;
    } else if IsA(src_expr, T_SubscriptingRef) {
        let sbsref: *mut SubscriptingRef = makeNode::<SubscriptingRef>(T_SubscriptingRef);

        memcpy(
            sbsref as *mut c_void,
            src_expr as *const c_void,
            size_of::<SubscriptingRef>(),
        );
        (*sbsref).refexpr = prior_expr as *mut Expr;
        newexpr = sbsref as *mut Node;
    } else {
        elog!(ERROR, "cannot happen");
        #[allow(unreachable_code)]
        {
            newexpr = null_mut();
        }
    }

    if !coerce_expr.is_null() {
        /* put back the CoerceToDomain */
        let newcoerce: *mut CoerceToDomain = makeNode::<CoerceToDomain>(T_CoerceToDomain);

        memcpy(
            newcoerce as *mut c_void,
            coerce_expr as *const c_void,
            size_of::<CoerceToDomain>(),
        );
        (*newcoerce).arg = newexpr as *mut Expr;
        newexpr = newcoerce as *mut Node;
    }

    result = flatCopyTargetEntry(src_tle);
    (*result).expr = newexpr as *mut Expr;
    result
}

/*
 * If node is an assignment node, return its input; else return NULL
 */
unsafe fn get_assignment_input(node: *mut Node) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_FieldStore) {
        let fstore: *mut FieldStore = node as *mut FieldStore;

        return (*fstore).arg as *mut Node;
    } else if IsA(node, T_SubscriptingRef) {
        let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;

        if (*sbsref).refassgnexpr.is_null() {
            return null_mut();
        }

        return (*sbsref).refexpr as *mut Node;
    }

    null_mut()
}

/*
 * Make an expression tree for the default value for a column.
 *
 * If there is no default, return a NULL instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_column_default(rel: Relation, attrno: c_int) -> *mut Node {
    pg_func!(build_column_default);
    let rd_att: TupleDesc = (*rel).rd_att;
    let att_tup: Form_pg_attribute = TupleDescAttr(rd_att, attrno - 1);
    let atttype: Oid = (*att_tup).atttypid;
    let atttypmod: int32 = (*att_tup).atttypmod;
    let mut expr: *mut Node = null_mut();
    let exprtype: Oid;

    if (*att_tup).attidentity != 0 {
        let nve: *mut NextValueExpr = makeNode::<NextValueExpr>(T_NextValueExpr);

        (*nve).seqid = getIdentitySequence(rel, attrno as AttrNumber, false);
        (*nve).typeId = (*att_tup).atttypid;

        return nve as *mut Node;
    }

    /*
     * If relation has a default for this column, fetch that expression.
     */
    if (*att_tup).atthasdef {
        expr = TupleDescGetDefault(rd_att, attrno as AttrNumber);
        if expr.is_null() {
            elog!(
                ERROR,
                "default expression not found for attribute %d of relation \"%s\"",
                attrno,
                RelationGetRelationName(rel)
            );
        }
    }

    /*
     * No per-column default, so look for a default for the type itself.  But
     * not for generated columns.
     */
    if expr.is_null() && (*att_tup).attgenerated == 0 {
        expr = get_typdefault(atttype);
    }

    if expr.is_null() {
        return null_mut(); /* No default anywhere */
    }

    /*
     * Make sure the value is coerced to the target column type; this will
     * generally be true already, but there seem to be some corner cases
     * involving domain defaults where it might not be true. This should match
     * the parser's processing of non-defaulted expressions --- see
     * transformAssignedExpr().
     */
    exprtype = exprType(expr);

    expr = coerce_to_target_type(
        null_mut(), /* no UNKNOWN params here */
        expr,
        exprtype,
        atttype,
        atttypmod,
        COERCION_ASSIGNMENT,
        COERCE_IMPLICIT_CAST,
        -1,
    );
    if expr.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "column \"%s\" is of type %s but default expression is of type %s",
                NameStr(&raw const (*att_tup).attname),
                format_type_be(atttype),
                format_type_be(exprtype)
            ),
            errhint!("You will need to rewrite or cast the expression.")
        );
    }

    expr
}

/* Does VALUES RTE contain any SetToDefault items? */
unsafe fn searchForDefault(rte: *mut RangeTblEntry) -> bool {
    let mut lc: *mut ListCell;

    foreach!(lc, (*rte).values_lists, {
        let sublist: *mut List = *lfirst(lc) as *mut List;
        let mut lc2: *mut ListCell;

        foreach!(lc2, sublist, {
            let col: *mut Node = *lfirst(lc2) as *mut Node;

            if IsA(col, T_SetToDefault) {
                return true;
            }
        });
    });
    false
}

/*
 * Search a VALUES RTE for columns that contain only SetToDefault items,
 * returning a Bitmapset containing the attribute numbers of any such columns.
 */
unsafe fn findDefaultOnlyColumns(rte: *mut RangeTblEntry) -> *mut Bitmapset {
    let mut default_only_cols: *mut Bitmapset = null_mut();
    let mut lc: *mut ListCell;

    foreach!(lc, (*rte).values_lists, {
        let sublist: *mut List = *lfirst(lc) as *mut List;
        let mut lc2: *mut ListCell;
        let mut i: c_int;

        if default_only_cols.is_null() {
            /* Populate the initial result bitmap from the first row */
            i = 0;
            foreach!(lc2, sublist, {
                let col: *mut Node = *lfirst(lc2) as *mut Node;

                i += 1;
                if IsA(col, T_SetToDefault) {
                    default_only_cols = bms_add_member(default_only_cols, i);
                }
            });
        } else {
            /* Update the result bitmap from this next row */
            i = 0;
            foreach!(lc2, sublist, {
                let col: *mut Node = *lfirst(lc2) as *mut Node;

                i += 1;
                if !IsA(col, T_SetToDefault) {
                    default_only_cols = bms_del_member(default_only_cols, i);
                }
            });
        }

        /*
         * If no column in the rows read so far contains only DEFAULT items,
         * we are done.
         */
        if bms_is_empty(default_only_cols) {
            break;
        }
    });

    default_only_cols
}

/*
 * When processing INSERT ... VALUES with a VALUES RTE (ie, multiple VALUES
 * lists), we have to replace any DEFAULT items in the VALUES lists with
 * the appropriate default expressions.  The other aspects of targetlist
 * rewriting need be applied only to the query's targetlist proper.
 *
 * For an auto-updatable view, each DEFAULT item in the VALUES list is
 * replaced with the default from the view, if it has one.  Otherwise it is
 * left untouched so that the underlying base relation's default can be
 * applied instead (when we later recurse to here after rewriting the query
 * to refer to the base relation instead of the view).
 *
 * For other types of relation, including rule- and trigger-updatable views,
 * all DEFAULT items are replaced, and if the target relation doesn't have a
 * default, the value is explicitly set to NULL.
 *
 * Also, if a DEFAULT item is found in a column mentioned in unused_cols,
 * it is explicitly set to NULL.  This happens for columns in the VALUES RTE
 * whose corresponding targetlist entries have already been replaced with the
 * relation's default expressions, so that any values in those columns of the
 * VALUES RTE are no longer used.  This can happen for identity and generated
 * columns (if INSERT ... OVERRIDING USER VALUE is used, or all the values to
 * be inserted are DEFAULT).  In principle we could replace all entries in
 * such a column with NULL, whether DEFAULT or not; but it doesn't seem worth
 * the trouble.
 *
 * Note that we may have subscripted or field assignment targetlist entries,
 * as well as more complex expressions from already-replaced DEFAULT items if
 * we have recursed to here for an auto-updatable view. However, it ought to
 * be impossible for such entries to have DEFAULTs assigned to them, except
 * for unused columns, as described above --- we should only have to replace
 * DEFAULT items for targetlist entries that contain simple Vars referencing
 * the VALUES RTE, or which are no longer referred to by the targetlist.
 *
 * Returns true if all DEFAULT items were replaced, and false if some were
 * left untouched.
 */
unsafe fn rewriteValuesRTE(
    parsetree: *mut Query,
    rte: *mut RangeTblEntry,
    rti: c_int,
    target_relation: Relation,
    unused_cols: *mut Bitmapset,
) -> bool {
    pg_func!(rewriteValuesRTE);
    let mut newValues: *mut List;
    let mut lc: *mut ListCell;
    let mut isAutoUpdatableView: bool;
    let mut allReplaced: bool;
    let numattrs: c_int;
    let attrnos: *mut c_int;

    /* Steps below are not sensible for non-INSERT queries */
    Assert!((*parsetree).commandType == CMD_INSERT);
    Assert!((*rte).rtekind == RTE_VALUES);

    /*
     * Rebuilding all the lists is a pretty expensive proposition in a big
     * VALUES list, and it's a waste of time if there aren't any DEFAULT
     * placeholders.  So first scan to see if there are any.
     */
    if !searchForDefault(rte) {
        return true; /* nothing to do */
    }

    /*
     * Scan the targetlist for entries referring to the VALUES RTE, and note
     * the target attributes. As noted above, we should only need to do this
     * for targetlist entries containing simple Vars --- nothing else in the
     * VALUES RTE should contain DEFAULT items (except possibly for unused
     * columns), and we complain if such a thing does occur.
     */
    numattrs = list_length(*linitial((*rte).values_lists) as *mut List);
    attrnos = palloc0((numattrs as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;

    foreach!(lc, (*parsetree).targetList, {
        let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

        if IsA((*tle).expr, T_Var) {
            let var: *mut Var = (*tle).expr as *mut Var;

            if (*var).varno == rti {
                let attrno: c_int = (*var).varattno as c_int;

                Assert!(attrno >= 1 && attrno <= numattrs);
                *attrnos.offset((attrno - 1) as isize) = (*tle).resno as c_int;
            }
        }
    });

    /*
     * Check if the target relation is an auto-updatable view, in which case
     * unresolved defaults will be left untouched rather than being set to
     * NULL.
     */
    isAutoUpdatableView = false;
    if (*(*target_relation).rd_rel).relkind == RELKIND_VIEW as c_char
        && !view_has_instead_trigger(target_relation, CMD_INSERT, NIL)
    {
        let locks: *mut List;
        let mut hasUpdate: bool = false; /* uninitialized in the C */
        let mut found: bool;
        let mut l: *mut ListCell;

        /* Look for an unconditional DO INSTEAD rule */
        locks = matchLocks(
            CMD_INSERT,
            target_relation,
            (*parsetree).resultRelation,
            parsetree,
            &raw mut hasUpdate,
        );

        found = false;
        foreach!(l, locks, {
            let rule_lock: *mut RewriteRule = *lfirst(l) as *mut RewriteRule;

            if (*rule_lock).isInstead && (*rule_lock).qual.is_null() {
                found = true;
                break;
            }
        });

        /*
         * If we didn't find an unconditional DO INSTEAD rule, assume that the
         * view is auto-updatable.  If it isn't, rewriteTargetView() will
         * throw an error.
         */
        if !found {
            isAutoUpdatableView = true;
        }
    }

    newValues = NIL;
    allReplaced = true;
    foreach!(lc, (*rte).values_lists, {
        let sublist: *mut List = *lfirst(lc) as *mut List;
        let mut newList: *mut List = NIL;
        let mut lc2: *mut ListCell;
        let mut i: c_int;

        Assert!(list_length(sublist) == numattrs);

        i = 0;
        foreach!(lc2, sublist, {
            let col: *mut Node = *lfirst(lc2) as *mut Node;
            /* attrnos[i++] */
            let attrno: c_int = *attrnos.offset(i as isize);
            i += 1;

            if IsA(col, T_SetToDefault) {
                let att_tup: Form_pg_attribute;
                let mut new_expr: *mut Node;

                /*
                 * If this column isn't used, just replace the DEFAULT with
                 * NULL (attrno will be 0 in this case because the targetlist
                 * entry will have been replaced by the default expression).
                 */
                if bms_is_member(i, unused_cols) {
                    let def: *mut SetToDefault = col as *mut SetToDefault;

                    newList = lappend(
                        newList,
                        makeNullConst((*def).typeId, (*def).typeMod, (*def).collation)
                            as *mut c_void,
                    );
                    continue;
                }

                if attrno == 0 {
                    elog!(ERROR, "cannot set value in column %d to DEFAULT", i);
                }
                Assert!(attrno > 0 && attrno <= (*(*target_relation).rd_att).natts);
                att_tup = TupleDescAttr((*target_relation).rd_att, attrno - 1);

                if !(*att_tup).attisdropped {
                    new_expr = build_column_default(target_relation, attrno);
                } else {
                    new_expr = null_mut(); /* force a NULL if dropped */
                }

                /*
                 * If there is no default (ie, default is effectively NULL),
                 * we've got to explicitly set the column to NULL, unless the
                 * target relation is an auto-updatable view.
                 */
                if new_expr.is_null() {
                    if isAutoUpdatableView {
                        /* Leave the value untouched */
                        newList = lappend(newList, col as *mut c_void);
                        allReplaced = false;
                        continue;
                    }

                    new_expr = coerce_null_to_domain(
                        (*att_tup).atttypid,
                        (*att_tup).atttypmod,
                        (*att_tup).attcollation,
                        (*att_tup).attlen as c_int,
                        (*att_tup).attbyval,
                    );
                }
                newList = lappend(newList, new_expr as *mut c_void);
            } else {
                newList = lappend(newList, col as *mut c_void);
            }
        });
        newValues = lappend(newValues, newList as *mut c_void);
    });
    (*rte).values_lists = newValues;

    pfree(attrnos as *mut c_void);

    allReplaced
}

/*
 * Mop up any remaining DEFAULT items in the given VALUES RTE by
 * replacing them with NULL constants.
 *
 * This is used for the product queries generated by DO ALSO rules attached to
 * an auto-updatable view.  The action can't depend on the "target relation"
 * since the product query might not have one (it needn't be an INSERT).
 * Essentially, such queries are treated as being attached to a rule-updatable
 * view.
 */
/* parsetree is unused, as in the C */
#[allow(unused_variables)]
unsafe fn rewriteValuesRTEToNulls(parsetree: *mut Query, rte: *mut RangeTblEntry) {
    let mut newValues: *mut List;
    let mut lc: *mut ListCell;

    newValues = NIL;
    foreach!(lc, (*rte).values_lists, {
        let sublist: *mut List = *lfirst(lc) as *mut List;
        let mut newList: *mut List = NIL;
        let mut lc2: *mut ListCell;

        foreach!(lc2, sublist, {
            let col: *mut Node = *lfirst(lc2) as *mut Node;

            if IsA(col, T_SetToDefault) {
                let def: *mut SetToDefault = col as *mut SetToDefault;

                newList = lappend(
                    newList,
                    makeNullConst((*def).typeId, (*def).typeMod, (*def).collation) as *mut c_void,
                );
            } else {
                newList = lappend(newList, col as *mut c_void);
            }
        });
        newValues = lappend(newValues, newList as *mut c_void);
    });
    (*rte).values_lists = newValues;
}

/*
 * matchLocks -
 *	  match a relation's list of locks and returns the matching rules
 */
unsafe fn matchLocks(
    event: CmdType,
    relation: Relation,
    varno: c_int,
    parsetree: *mut Query,
    hasUpdate: *mut bool,
) -> *mut List {
    pg_func!(matchLocks);
    let rulelocks: *mut RuleLock = (*relation).rd_rules;
    let mut matching_locks: *mut List = NIL;
    let nlocks: c_int;
    let mut i: c_int;

    if rulelocks.is_null() {
        return NIL;
    }

    if (*parsetree).commandType != CMD_SELECT {
        if (*parsetree).resultRelation != varno {
            return NIL;
        }
    }

    nlocks = (*rulelocks).numLocks;

    i = 0;
    while i < nlocks {
        let oneLock: *mut RewriteRule = *(*rulelocks).rules.offset(i as isize);

        if (*oneLock).event == CMD_UPDATE {
            *hasUpdate = true;
        }

        /*
         * Suppress ON INSERT/UPDATE/DELETE rules that are disabled or
         * configured to not fire during the current session's replication
         * role. ON SELECT rules will always be applied in order to keep views
         * working even in LOCAL or REPLICA role.
         */
        if (*oneLock).event != CMD_SELECT {
            if (&raw const SessionReplicationRole).read()
                == SESSION_REPLICATION_ROLE_REPLICA as c_int
            {
                if (*oneLock).enabled == RULE_FIRES_ON_ORIGIN as c_char
                    || (*oneLock).enabled == RULE_DISABLED as c_char
                {
                    i += 1;
                    continue;
                }
            } else {
                /* ORIGIN or LOCAL ROLE */
                if (*oneLock).enabled == RULE_FIRES_ON_REPLICA as c_char
                    || (*oneLock).enabled == RULE_DISABLED as c_char
                {
                    i += 1;
                    continue;
                }
            }

            /* Non-SELECT rules are not supported for MERGE */
            if (*parsetree).commandType == CMD_MERGE {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "cannot execute MERGE on relation \"%s\"",
                        RelationGetRelationName(relation)
                    ),
                    errdetail!("MERGE is not supported for relations with rules.")
                );
            }
        }

        if (*oneLock).event == event {
            if (*parsetree).commandType != CMD_SELECT
                || rangeTableEntry_used(parsetree as *mut Node, varno, 0)
            {
                matching_locks = lappend(matching_locks, oneLock as *mut c_void);
            }
        }
        i += 1;
    }

    matching_locks
}

/*
 * ApplyRetrieveRule - expand an ON SELECT rule
 */
unsafe fn ApplyRetrieveRule(
    parsetree: *mut Query,
    rule: *mut RewriteRule,
    rt_index: c_int,
    relation: Relation,
    activeRIRs: *mut List,
) -> *mut Query {
    pg_func!(ApplyRetrieveRule);
    let mut rule_action: *mut Query;
    let mut rte: *mut RangeTblEntry;
    let rc: *mut RowMarkClause;
    let numCols: c_int;

    if list_length((*rule).actions) != 1 {
        elog!(ERROR, "expected just one rule action");
    }
    if !(*rule).qual.is_null() {
        elog!(ERROR, "cannot handle qualified ON SELECT rule");
    }

    /* Check if the expansion of non-system views are restricted */
    if unlikely(
        ((&raw const restrict_nonsystem_relation_kind).read() & RESTRICT_RELKIND_VIEW as c_int)
            != 0
            && RelationGetRelid(relation) >= FirstNormalObjectId as Oid,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "access to non-system view \"%s\" is restricted",
                RelationGetRelationName(relation)
            )
        );
    }

    if rt_index == (*parsetree).resultRelation {
        /*
         * We have a view as the result relation of the query, and it wasn't
         * rewritten by any rule.  This case is supported if there is an
         * INSTEAD OF trigger that will trap attempts to insert/update/delete
         * view rows.  The executor will check that; for the moment just plow
         * ahead.  We have two cases:
         *
         * For INSERT, we needn't do anything.  The unmodified RTE will serve
         * fine as the result relation.
         *
         * For UPDATE/DELETE/MERGE, we need to expand the view so as to have
         * source data for the operation.  But we also need an unmodified RTE
         * to serve as the target.  So, copy the RTE and add the copy to the
         * rangetable.  Note that the copy does not get added to the jointree.
         * Also note that there's a hack in fireRIRrules to avoid calling this
         * function again when it arrives at the copied RTE.
         */
        if (*parsetree).commandType == CMD_INSERT {
            return parsetree;
        } else if (*parsetree).commandType == CMD_UPDATE
            || (*parsetree).commandType == CMD_DELETE
            || (*parsetree).commandType == CMD_MERGE
        {
            let newrte: *mut RangeTblEntry;
            let var: *mut Var;
            let tle: *mut TargetEntry;

            rte = rt_fetch(rt_index, (*parsetree).rtable);
            newrte = copyObject(rte);
            (*parsetree).rtable = lappend((*parsetree).rtable, newrte as *mut c_void);
            (*parsetree).resultRelation = list_length((*parsetree).rtable);
            /* parsetree->mergeTargetRelation unchanged (use expanded view) */

            /*
             * For the most part, Vars referencing the view should remain as
             * they are, meaning that they implicitly represent OLD values.
             * But in the RETURNING list if any, we want such Vars to
             * represent NEW values, so change them to reference the new RTE.
             *
             * Since ChangeVarNodes scribbles on the tree in-place, copy the
             * RETURNING list first for safety.
             */
            (*parsetree).returningList = copyObject((*parsetree).returningList);
            ChangeVarNodes(
                (*parsetree).returningList as *mut Node,
                rt_index,
                (*parsetree).resultRelation,
                0,
            );

            /*
             * To allow the executor to compute the original view row to pass
             * to the INSTEAD OF trigger, we add a resjunk whole-row Var
             * referencing the original RTE.  This will later get expanded
             * into a RowExpr computing all the OLD values of the view row.
             */
            var = makeWholeRowVar(rte, rt_index, 0, false);
            tle = makeTargetEntry(
                var as *mut Expr,
                (list_length((*parsetree).targetList) + 1) as AttrNumber,
                pstrdup(c"wholerow".as_ptr()),
                true,
            );

            (*parsetree).targetList = lappend((*parsetree).targetList, tle as *mut c_void);

            /* Now, continue with expanding the original view RTE */
        } else {
            elog!(
                ERROR,
                "unrecognized commandType: %d",
                (*parsetree).commandType as c_int
            );
        }
    }

    /*
     * Check if there's a FOR [KEY] UPDATE/SHARE clause applying to this view.
     *
     * Note: we needn't explicitly consider any such clauses appearing in
     * ancestor query levels; their effects have already been pushed down to
     * here by markQueryForLocking, and will be reflected in "rc".
     */
    rc = get_parse_rowmark(parsetree, rt_index as Index);

    /*
     * Make a modifiable copy of the view query, and acquire needed locks on
     * the relations it mentions.  Force at least RowShareLock for all such
     * rels if there's a FOR [KEY] UPDATE/SHARE clause affecting this view.
     */
    rule_action = copyObject(*linitial((*rule).actions) as *mut Query);

    AcquireRewriteLocks(rule_action, true, !rc.is_null());

    /*
     * If FOR [KEY] UPDATE/SHARE of view, mark all the contained tables as
     * implicit FOR [KEY] UPDATE/SHARE, the same as the parser would have done
     * if the view's subquery had been written out explicitly.
     */
    if !rc.is_null() {
        markQueryForLocking(
            rule_action,
            (*rule_action).jointree as *mut Node,
            (*rc).strength,
            (*rc).waitPolicy,
            true,
        );
    }

    /*
     * Recursively expand any view references inside the view.
     */
    rule_action = fireRIRrules(rule_action, activeRIRs);

    /*
     * Make sure the query is marked as having row security if the view query
     * does.
     */
    (*parsetree).hasRowSecurity |= (*rule_action).hasRowSecurity;

    /*
     * Now, plug the view query in as a subselect, converting the relation's
     * original RTE to a subquery RTE.
     */
    rte = rt_fetch(rt_index, (*parsetree).rtable);

    (*rte).rtekind = RTE_SUBQUERY;
    (*rte).subquery = rule_action;
    (*rte).security_barrier = RelationIsSecurityView(relation);

    /*
     * Clear fields that should not be set in a subquery RTE.  Note that we
     * leave the relid, relkind, rellockmode, and perminfoindex fields set, so
     * that the view relation can be appropriately locked before execution and
     * its permissions checked.
     */
    (*rte).tablesample = null_mut();
    (*rte).inh = false; /* must not be set for a subquery */

    /*
     * Since we allow CREATE OR REPLACE VIEW to add columns to a view, the
     * rule_action might emit more columns than we expected when the current
     * query was parsed.  Various places expect rte->eref->colnames to be
     * consistent with the non-junk output columns of the subquery, so patch
     * things up if necessary by adding some dummy column names.
     */
    numCols = ExecCleanTargetListLength((*rule_action).targetList);
    while list_length((*(*rte).eref).colnames) < numCols {
        (*(*rte).eref).colnames = lappend(
            (*(*rte).eref).colnames,
            makeString(pstrdup(c"?column?".as_ptr())) as *mut c_void,
        );
    }

    parsetree
}

/*
 * Recursively mark all relations used by a view as FOR [KEY] UPDATE/SHARE.
 *
 * This may generate an invalid query, eg if some sub-query uses an
 * aggregate.  We leave it to the planner to detect that.
 *
 * NB: this must agree with the parser's transformLockingClause() routine.
 * However, we used to have to avoid marking a view's OLD and NEW rels for
 * updating, which motivated scanning the jointree to determine which rels
 * are used.  Possibly that could now be simplified into just scanning the
 * rangetable as the parser does.
 */
unsafe fn markQueryForLocking(
    qry: *mut Query,
    jtnode: *mut Node,
    strength: LockClauseStrength,
    waitPolicy: LockWaitPolicy,
    pushedDown: bool,
) {
    pg_func!(markQueryForLocking);
    if jtnode.is_null() {
        return;
    }
    if IsA(jtnode, T_RangeTblRef) {
        let rti: c_int = (*(jtnode as *mut RangeTblRef)).rtindex;
        let rte: *mut RangeTblEntry = rt_fetch(rti, (*qry).rtable);

        if (*rte).rtekind == RTE_RELATION {
            let perminfo: *mut RTEPermissionInfo;

            applyLockingClause(qry, rti as Index, strength, waitPolicy, pushedDown);

            perminfo = getRTEPermissionInfo((*qry).rteperminfos, rte);
            (*perminfo).requiredPerms |= ACL_SELECT_FOR_UPDATE as AclMode;
        } else if (*rte).rtekind == RTE_SUBQUERY {
            applyLockingClause(qry, rti as Index, strength, waitPolicy, pushedDown);
            /* FOR UPDATE/SHARE of subquery is propagated to subquery's rels */
            markQueryForLocking(
                (*rte).subquery,
                (*(*rte).subquery).jointree as *mut Node,
                strength,
                waitPolicy,
                true,
            );
        }
        /* other RTE types are unaffected by FOR UPDATE */
    } else if IsA(jtnode, T_FromExpr) {
        let f: *mut FromExpr = jtnode as *mut FromExpr;
        let mut l: *mut ListCell;

        foreach!(l, (*f).fromlist, {
            markQueryForLocking(
                qry,
                *lfirst(l) as *mut Node,
                strength,
                waitPolicy,
                pushedDown,
            );
        });
    } else if IsA(jtnode, T_JoinExpr) {
        let j: *mut JoinExpr = jtnode as *mut JoinExpr;

        markQueryForLocking(qry, (*j).larg, strength, waitPolicy, pushedDown);
        markQueryForLocking(qry, (*j).rarg, strength, waitPolicy, pushedDown);
    } else {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag(jtnode) as c_int
        );
    }
}

/*
 * fireRIRonSubLink -
 *	Apply fireRIRrules() to each SubLink (subselect in expression) found
 *	in the given tree.
 *
 * NOTE: although this has the form of a walker, we cheat and modify the
 * SubLink nodes in-place.  It is caller's responsibility to ensure that
 * no unwanted side-effects occur!
 *
 * This is unlike most of the other routines that recurse into subselects,
 * because we must take control at the SubLink node in order to replace
 * the SubLink's subselect link with the possibly-rewritten subquery.
 */
unsafe extern "C" fn fireRIRonSubLink(
    node: *mut Node,
    context: *mut fireRIRonSubLink_context,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_SubLink) {
        let sub: *mut SubLink = node as *mut SubLink;

        /* Do what we came for */
        (*sub).subselect =
            fireRIRrules((*sub).subselect as *mut Query, (*context).activeRIRs) as *mut Node;

        /*
         * Remember if any of the sublinks have row security.
         */
        (*context).hasRowSecurity |= (*((*sub).subselect as *mut Query)).hasRowSecurity;

        /* Fall through to process lefthand args of SubLink */
    }

    /*
     * Do NOT recurse into Query nodes, because fireRIRrules already processed
     * subselects of subselects for us.
     */
    expression_tree_walker(node, fireRIRonSubLink, context)
}

/*
 * fireRIRrules -
 *	Apply all RIR rules on each rangetable entry in the given query
 *
 * activeRIRs is a list of the OIDs of views we're already processing RIR
 * rules for, used to detect/reject recursion.
 */
unsafe fn fireRIRrules(mut parsetree: *mut Query, mut activeRIRs: *mut List) -> *mut Query {
    pg_func!(fireRIRrules);
    let origResultRelation: c_int = (*parsetree).resultRelation;
    let mut rt_index: c_int;
    let mut lc: *mut ListCell;

    /*
     * Expand SEARCH and CYCLE clauses in CTEs.
     *
     * This is just a convenient place to do this, since we are already
     * looking at each Query.
     */
    foreach!(lc, (*parsetree).cteList, {
        let mut cte: *mut CommonTableExpr = lfirst_node::<CommonTableExpr>(T_CommonTableExpr, lc);

        if !(*cte).search_clause.is_null() || !(*cte).cycle_clause.is_null() {
            cte = rewriteSearchAndCycle(cte);
            *lfirst(lc) = cte as *mut c_void;
        }
    });

    /*
     * don't try to convert this into a foreach loop, because rtable list can
     * get changed each time through...
     */
    rt_index = 0;
    while rt_index < list_length((*parsetree).rtable) {
        let rte: *mut RangeTblEntry;
        let rel: Relation;
        let mut locks: *mut List;
        let rules: *mut RuleLock;
        let mut rule: *mut RewriteRule;
        let mut i: c_int;

        rt_index += 1;

        rte = rt_fetch(rt_index, (*parsetree).rtable);

        /*
         * A subquery RTE can't have associated rules, so there's nothing to
         * do to this level of the query, but we must recurse into the
         * subquery to expand any rule references in it.
         */
        if (*rte).rtekind == RTE_SUBQUERY {
            (*rte).subquery = fireRIRrules((*rte).subquery, activeRIRs);

            /*
             * While we are here, make sure the query is marked as having row
             * security if any of its subqueries do.
             */
            (*parsetree).hasRowSecurity |= (*(*rte).subquery).hasRowSecurity;

            continue;
        }

        /*
         * Joins and other non-relation RTEs can be ignored completely.
         */
        if (*rte).rtekind != RTE_RELATION {
            continue;
        }

        /*
         * Always ignore RIR rules for materialized views referenced in
         * queries.  (This does not prevent refreshing MVs, since they aren't
         * referenced in their own query definitions.)
         *
         * Note: in the future we might want to allow MVs to be conditionally
         * expanded as if they were regular views, if they are not scannable.
         * In that case this test would need to be postponed till after we've
         * opened the rel, so that we could check its state.
         */
        if (*rte).relkind == RELKIND_MATVIEW as c_char {
            continue;
        }

        /*
         * In INSERT ... ON CONFLICT, ignore the EXCLUDED pseudo-relation;
         * even if it points to a view, we needn't expand it, and should not
         * because we want the RTE to remain of RTE_RELATION type.  Otherwise,
         * it would get changed to RTE_SUBQUERY type, which is an
         * untested/unsupported situation.
         */
        if !(*parsetree).onConflict.is_null() && rt_index == (*(*parsetree).onConflict).exclRelIndex
        {
            continue;
        }

        /*
         * If the table is not referenced in the query, then we ignore it.
         * This prevents infinite expansion loop due to new rtable entries
         * inserted by expansion of a rule. A table is referenced if it is
         * part of the join set (a source table), or is referenced by any Var
         * nodes, or is the result table.
         */
        if rt_index != (*parsetree).resultRelation
            && !rangeTableEntry_used(parsetree as *mut Node, rt_index, 0)
        {
            continue;
        }

        /*
         * Also, if this is a new result relation introduced by
         * ApplyRetrieveRule, we don't want to do anything more with it.
         */
        if rt_index == (*parsetree).resultRelation && rt_index != origResultRelation {
            continue;
        }

        /*
         * We can use NoLock here since either the parser or
         * AcquireRewriteLocks should have locked the rel already.
         */
        rel = relation_open((*rte).relid, NoLock as LOCKMODE);

        /*
         * Collect the RIR rules that we must apply
         */
        rules = (*rel).rd_rules;
        if !rules.is_null() {
            locks = NIL;
            i = 0;
            while i < (*rules).numLocks {
                rule = *(*rules).rules.offset(i as isize);
                if (*rule).event != CMD_SELECT {
                    i += 1;
                    continue;
                }

                locks = lappend(locks, rule as *mut c_void);
                i += 1;
            }

            /*
             * If we found any, apply them --- but first check for recursion!
             */
            if locks != NIL {
                let mut l: *mut ListCell;

                if list_member_oid(activeRIRs, RelationGetRelid(rel)) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "infinite recursion detected in rules for relation \"%s\"",
                            RelationGetRelationName(rel)
                        )
                    );
                }
                activeRIRs = lappend_oid(activeRIRs, RelationGetRelid(rel));

                foreach!(l, locks, {
                    rule = *lfirst(l) as *mut RewriteRule;

                    parsetree = ApplyRetrieveRule(parsetree, rule, rt_index, rel, activeRIRs);
                });

                activeRIRs = list_delete_last(activeRIRs);
            }
        }

        table_close(rel, NoLock as LOCKMODE);
    }

    /* Recurse into subqueries in WITH */
    foreach!(lc, (*parsetree).cteList, {
        let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

        (*cte).ctequery = fireRIRrules((*cte).ctequery as *mut Query, activeRIRs) as *mut Node;

        /*
         * While we are here, make sure the query is marked as having row
         * security if any of its CTEs do.
         */
        (*parsetree).hasRowSecurity |= (*((*cte).ctequery as *mut Query)).hasRowSecurity;
    });

    /*
     * Recurse into sublink subqueries, too.  But we already did the ones in
     * the rtable and cteList.
     */
    if (*parsetree).hasSubLinks {
        let mut context: fireRIRonSubLink_context = fireRIRonSubLink_context {
            activeRIRs: null_mut(),
            hasRowSecurity: false,
        }; /* uninitialized in the C */

        context.activeRIRs = activeRIRs;
        context.hasRowSecurity = false;

        query_tree_walker(
            parsetree,
            fireRIRonSubLink,
            &raw mut context,
            QTW_IGNORE_RC_SUBQUERIES as c_int,
        );

        /*
         * Make sure the query is marked as having row security if any of its
         * sublinks do.
         */
        (*parsetree).hasRowSecurity |= context.hasRowSecurity;
    }

    /*
     * Apply any row-level security policies.  We do this last because it
     * requires special recursion detection if the new quals have sublink
     * subqueries, and if we did it in the loop above query_tree_walker would
     * then recurse into those quals a second time.
     */
    rt_index = 0;
    foreach!(lc, (*parsetree).rtable, {
        let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;
        let rel: Relation;
        let mut securityQuals: *mut List = NIL; /* uninitialized in the C */
        let mut withCheckOptions: *mut List = NIL; /* uninitialized in the C */
        let mut hasRowSecurity: bool = false; /* uninitialized in the C */
        let mut hasSubLinks: bool = false; /* uninitialized in the C */

        rt_index += 1;

        /* Only normal relations can have RLS policies */
        if (*rte).rtekind != RTE_RELATION
            || ((*rte).relkind != RELKIND_RELATION as c_char
                && (*rte).relkind != RELKIND_PARTITIONED_TABLE as c_char)
        {
            continue;
        }

        rel = relation_open((*rte).relid, NoLock as LOCKMODE);

        /*
         * Fetch any new security quals that must be applied to this RTE.
         */
        get_row_security_policies(
            parsetree,
            rte,
            rt_index,
            &raw mut securityQuals,
            &raw mut withCheckOptions,
            &raw mut hasRowSecurity,
            &raw mut hasSubLinks,
        );

        if securityQuals != NIL || withCheckOptions != NIL {
            if hasSubLinks {
                let mut context: acquireLocksOnSubLinks_context =
                    acquireLocksOnSubLinks_context { for_execute: false }; /* uninitialized in the C */
                let mut fire_context: fireRIRonSubLink_context = fireRIRonSubLink_context {
                    activeRIRs: null_mut(),
                    hasRowSecurity: false,
                }; /* uninitialized in the C */

                /*
                 * Recursively process the new quals, checking for infinite
                 * recursion.
                 */
                if list_member_oid(activeRIRs, RelationGetRelid(rel)) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "infinite recursion detected in policy for relation \"%s\"",
                            RelationGetRelationName(rel)
                        )
                    );
                }

                activeRIRs = lappend_oid(activeRIRs, RelationGetRelid(rel));

                /*
                 * get_row_security_policies just passed back securityQuals
                 * and/or withCheckOptions, and there were SubLinks, make sure
                 * we lock any relations which are referenced.
                 *
                 * These locks would normally be acquired by the parser, but
                 * securityQuals and withCheckOptions are added post-parsing.
                 */
                context.for_execute = true;
                let _ = acquireLocksOnSubLinks(securityQuals as *mut Node, &raw mut context);
                let _ = acquireLocksOnSubLinks(withCheckOptions as *mut Node, &raw mut context);

                /*
                 * Now that we have the locks on anything added by
                 * get_row_security_policies, fire any RIR rules for them.
                 */
                fire_context.activeRIRs = activeRIRs;
                fire_context.hasRowSecurity = false;

                expression_tree_walker(
                    securityQuals as *mut Node,
                    fireRIRonSubLink,
                    &raw mut fire_context,
                );

                expression_tree_walker(
                    withCheckOptions as *mut Node,
                    fireRIRonSubLink,
                    &raw mut fire_context,
                );

                /*
                 * We can ignore the value of fire_context.hasRowSecurity
                 * since we only reach this code in cases where hasRowSecurity
                 * is already true.
                 */
                Assert!(hasRowSecurity);

                activeRIRs = list_delete_last(activeRIRs);
            }

            /*
             * Add the new security barrier quals to the start of the RTE's
             * list so that they get applied before any existing barrier quals
             * (which would have come from a security-barrier view, and should
             * get lower priority than RLS conditions on the table itself).
             */
            (*rte).securityQuals = list_concat(securityQuals, (*rte).securityQuals);

            (*parsetree).withCheckOptions =
                list_concat(withCheckOptions, (*parsetree).withCheckOptions);
        }

        /*
         * Make sure the query is marked correctly if row-level security
         * applies, or if the new quals had sublinks.
         */
        if hasRowSecurity {
            (*parsetree).hasRowSecurity = true;
        }
        if hasSubLinks {
            (*parsetree).hasSubLinks = true;
        }

        table_close(rel, NoLock as LOCKMODE);
    });

    parsetree
}

/*
 * Modify the given query by adding 'AND rule_qual IS NOT TRUE' to its
 * qualification.  This is used to generate suitable "else clauses" for
 * conditional INSTEAD rules.  (Unfortunately we must use "x IS NOT TRUE",
 * not just "NOT x" which the planner is much smarter about, else we will
 * do the wrong thing when the qual evaluates to NULL.)
 *
 * The rule_qual may contain references to OLD or NEW.  OLD references are
 * replaced by references to the specified rt_index (the relation that the
 * rule applies to).  NEW references are only possible for INSERT and UPDATE
 * queries on the relation itself, and so they should be replaced by copies
 * of the related entries in the query's own targetlist.
 */
unsafe fn CopyAndAddInvertedQual(
    parsetree: *mut Query,
    rule_qual: *mut Node,
    rt_index: c_int,
    event: CmdType,
) -> *mut Query {
    /* Don't scribble on the passed qual (it's in the relcache!) */
    let mut new_qual: *mut Node = copyObject(rule_qual);
    let mut context: acquireLocksOnSubLinks_context =
        acquireLocksOnSubLinks_context { for_execute: false }; /* uninitialized in the C */

    context.for_execute = true;

    /*
     * In case there are subqueries in the qual, acquire necessary locks and
     * fix any deleted JOIN RTE entries.  (This is somewhat redundant with
     * rewriteRuleAction, but not entirely ... consider restructuring so that
     * we only need to process the qual this way once.)
     */
    let _ = acquireLocksOnSubLinks(new_qual, &raw mut context);

    /* Fix references to OLD */
    ChangeVarNodes(new_qual, PRS2_OLD_VARNO as c_int, rt_index, 0);
    /* Fix references to NEW */
    if event == CMD_INSERT || event == CMD_UPDATE {
        let rte: *mut RangeTblEntry = rt_fetch(rt_index, (*parsetree).rtable);
        let rel: Relation;
        let mut gen_cols: *mut List;

        /*
         * As in rewriteRuleAction, build entries for generated columns so
         * that new.gen_col in the rule qualification can be rewritten
         * correctly.
         */
        rel = relation_open((*rte).relid, NoLock as LOCKMODE);
        gen_cols = get_generated_columns(rel, PRS2_NEW_VARNO as c_int, true);
        relation_close(rel, NoLock as LOCKMODE);

        /*
         * The generated column expressions refer to new.attribute, so they
         * must be rewritten before they can be used as replacements.
         */
        gen_cols = ReplaceVarsFromTargetList(
            gen_cols as *mut Node,
            PRS2_NEW_VARNO as c_int,
            0,
            rte,
            (*parsetree).targetList,
            (*parsetree).resultRelation,
            if event == CMD_UPDATE {
                REPLACEVARS_CHANGE_VARNO
            } else {
                REPLACEVARS_SUBSTITUTE_NULL
            },
            rt_index,
            &raw mut (*parsetree).hasSubLinks,
        ) as *mut List;

        new_qual = ReplaceVarsFromTargetList(
            new_qual,
            PRS2_NEW_VARNO as c_int,
            0,
            rte,
            list_concat(gen_cols, (*parsetree).targetList),
            (*parsetree).resultRelation,
            if event == CMD_UPDATE {
                REPLACEVARS_CHANGE_VARNO
            } else {
                REPLACEVARS_SUBSTITUTE_NULL
            },
            rt_index,
            &raw mut (*parsetree).hasSubLinks,
        );
    }
    /* And attach the fixed qual */
    AddInvertedQual(parsetree, new_qual);

    parsetree
}

/*
 *	fireRules -
 *	   Iterate through rule locks applying rules.
 *
 * Input arguments:
 *	parsetree - original query
 *	rt_index - RT index of result relation in original query
 *	event - type of rule event
 *	locks - list of rules to fire
 * Output arguments:
 *	*instead_flag - set true if any unqualified INSTEAD rule is found
 *					(must be initialized to false)
 *	*returning_flag - set true if we rewrite RETURNING clause in any rule
 *					(must be initialized to false)
 *	*qual_product - filled with modified original query if any qualified
 *					INSTEAD rule is found (must be initialized to NULL)
 * Return value:
 *	list of rule actions adjusted for use with this query
 *
 * Qualified INSTEAD rules generate their action with the qualification
 * condition added.  They also generate a modified version of the original
 * query with the negated qualification added, so that it will run only for
 * rows that the qualified action doesn't act on.  (If there are multiple
 * qualified INSTEAD rules, we AND all the negated quals onto a single
 * modified original query.)  We won't execute the original, unmodified
 * query if we find either qualified or unqualified INSTEAD rules.  If
 * we find both, the modified original query is discarded too.
 */
unsafe fn fireRules(
    parsetree: *mut Query,
    rt_index: c_int,
    event: CmdType,
    locks: *mut List,
    instead_flag: *mut bool,
    returning_flag: *mut bool,
    qual_product: *mut *mut Query,
) -> *mut List {
    let mut results: *mut List = NIL;
    let mut l: *mut ListCell;

    foreach!(l, locks, {
        let rule_lock: *mut RewriteRule = *lfirst(l) as *mut RewriteRule;
        let event_qual: *mut Node = (*rule_lock).qual;
        let actions: *mut List = (*rule_lock).actions;
        let qsrc: QuerySource;
        let mut r: *mut ListCell;

        /* Determine correct QuerySource value for actions */
        if (*rule_lock).isInstead {
            if !event_qual.is_null() {
                qsrc = QSRC_QUAL_INSTEAD_RULE;
            } else {
                qsrc = QSRC_INSTEAD_RULE;
                *instead_flag = true; /* report unqualified INSTEAD */
            }
        } else {
            qsrc = QSRC_NON_INSTEAD_RULE;
        }

        if qsrc == QSRC_QUAL_INSTEAD_RULE {
            /*
             * If there are INSTEAD rules with qualifications, the original
             * query is still performed. But all the negated rule
             * qualifications of the INSTEAD rules are added so it does its
             * actions only in cases where the rule quals of all INSTEAD rules
             * are false. Think of it as the default action in a case. We save
             * this in *qual_product so RewriteQuery() can add it to the query
             * list after we mangled it up enough.
             *
             * If we have already found an unqualified INSTEAD rule, then
             * *qual_product won't be used, so don't bother building it.
             */
            if !*instead_flag {
                if (*qual_product).is_null() {
                    *qual_product = copyObject(parsetree);
                }
                *qual_product = CopyAndAddInvertedQual(*qual_product, event_qual, rt_index, event);
            }
        }

        /* Now process the rule's actions and add them to the result list */
        foreach!(r, actions, {
            let mut rule_action: *mut Query = *lfirst(r) as *mut Query;

            if (*rule_action).commandType == CMD_NOTHING {
                continue;
            }

            rule_action = rewriteRuleAction(
                parsetree,
                rule_action,
                event_qual,
                rt_index,
                event,
                returning_flag,
            );

            (*rule_action).querySource = qsrc;
            (*rule_action).canSetTag = false; /* might change later */

            results = lappend(results, rule_action as *mut c_void);
        });
    });

    results
}

/*
 * get_view_query - get the Query from a view's _RETURN rule.
 *
 * Caller should have verified that the relation is a view, and therefore
 * we should find an ON SELECT action.
 *
 * Note that the pointer returned is into the relcache and therefore must
 * be treated as read-only to the caller and not modified or scribbled on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_view_query(view: Relation) -> *mut Query {
    pg_func!(get_view_query);
    let mut i: c_int;

    Assert!((*(*view).rd_rel).relkind == RELKIND_VIEW as c_char);

    i = 0;
    while i < (*(*view).rd_rules).numLocks {
        let rule: *mut RewriteRule = *(*(*view).rd_rules).rules.offset(i as isize);

        if (*rule).event == CMD_SELECT {
            /* A _RETURN rule should have only one action */
            if list_length((*rule).actions) != 1 {
                elog!(ERROR, "invalid _RETURN rule action specification");
            }

            return *linitial((*rule).actions) as *mut Query;
        }
        i += 1;
    }

    elog!(ERROR, "failed to find _RETURN rule for view");
    /* the C's "return NULL; keep compiler quiet" is unreachable: elog!(ERROR) is of type ! */
}

/*
 * view_has_instead_trigger - does view have an INSTEAD OF trigger for event?
 *
 * If it does, we don't want to treat it as auto-updatable.  This test can't
 * be folded into view_query_is_auto_updatable because it's not an error
 * condition.
 *
 * For MERGE, this will return true if there is an INSTEAD OF trigger for
 * every action in mergeActionList, and false if there are any actions that
 * lack an INSTEAD OF trigger.  If there are no data-modifying MERGE actions
 * (only DO NOTHING actions), true is returned so that the view is treated
 * as trigger-updatable, rather than erroring out if it's not auto-updatable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn view_has_instead_trigger(
    view: Relation,
    event: CmdType,
    mergeActionList: *mut List,
) -> bool {
    pg_func!(view_has_instead_trigger);
    let trigDesc: *mut TriggerDesc = (*view).trigdesc;

    match event {
        CMD_INSERT => {
            if !trigDesc.is_null() && (*trigDesc).trig_insert_instead_row {
                return true;
            }
        }
        CMD_UPDATE => {
            if !trigDesc.is_null() && (*trigDesc).trig_update_instead_row {
                return true;
            }
        }
        CMD_DELETE => {
            if !trigDesc.is_null() && (*trigDesc).trig_delete_instead_row {
                return true;
            }
        }
        CMD_MERGE => {
            foreach_node!(
                MergeAction,
                T_MergeAction,
                action,
                action__state,
                mergeActionList,
                {
                    match (*action).commandType {
                        CMD_INSERT => {
                            if trigDesc.is_null() || !(*trigDesc).trig_insert_instead_row {
                                return false;
                            }
                        }
                        CMD_UPDATE => {
                            if trigDesc.is_null() || !(*trigDesc).trig_update_instead_row {
                                return false;
                            }
                        }
                        CMD_DELETE => {
                            if trigDesc.is_null() || !(*trigDesc).trig_delete_instead_row {
                                return false;
                            }
                        }
                        CMD_NOTHING => { /* No trigger required */ }
                        _ => {
                            elog!(
                                ERROR,
                                "unrecognized commandType: %d",
                                (*action).commandType as c_int
                            );
                        }
                    }
                }
            );
            return true; /* no actions without an INSTEAD OF trigger */
        }
        _ => {
            elog!(ERROR, "unrecognized CmdType: %d", event as c_int);
        }
    }
    false
}

/*
 * view_col_is_auto_updatable - test whether the specified column of a view
 * is auto-updatable. Returns NULL (if the column can be updated) or a message
 * string giving the reason that it cannot be.
 *
 * The returned string has not been translated; if it is shown as an error
 * message, the caller should apply _() to translate it.
 *
 * Note that the checks performed here are local to this view. We do not check
 * whether the referenced column of the underlying base relation is updatable.
 */
unsafe fn view_col_is_auto_updatable(
    rtr: *mut RangeTblRef,
    tle: *mut TargetEntry,
) -> *const c_char {
    let var: *mut Var = (*tle).expr as *mut Var;

    /*
     * For now, the only updatable columns we support are those that are Vars
     * referring to user columns of the underlying base relation.
     *
     * The view targetlist may contain resjunk columns (e.g., a view defined
     * like "SELECT * FROM t ORDER BY a+b" is auto-updatable) but such columns
     * are not auto-updatable, and in fact should never appear in the outer
     * query's targetlist.
     */
    if (*tle).resjunk {
        return c"Junk view columns are not updatable.".as_ptr(); /* gettext_noop */
    }

    if !IsA(var, T_Var) || (*var).varno != (*rtr).rtindex || (*var).varlevelsup != 0 {
        return c"View columns that are not columns of their base relation are not updatable."
            .as_ptr(); /* gettext_noop */
    }

    if (*var).varattno < 0 {
        return c"View columns that refer to system columns are not updatable.".as_ptr(); /* gettext_noop */
    }

    if (*var).varattno == 0 {
        return c"View columns that return whole-row references are not updatable.".as_ptr(); /* gettext_noop */
    }

    core::ptr::null() /* the view column is updatable */
}

/*
 * view_query_is_auto_updatable - test whether the specified view definition
 * represents an auto-updatable view. Returns NULL (if the view can be updated)
 * or a message string giving the reason that it cannot be.
 *
 * The returned string has not been translated; if it is shown as an error
 * message, the caller should apply _() to translate it.
 *
 * If check_cols is true, the view is required to have at least one updatable
 * column (necessary for INSERT/UPDATE). Otherwise the view's columns are not
 * checked for updatability. See also view_cols_are_auto_updatable.
 *
 * Note that the checks performed here are only based on the view definition.
 * We do not check whether any base relations referred to by the view are
 * updatable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn view_query_is_auto_updatable(
    viewquery: *mut Query,
    check_cols: bool,
) -> *const c_char {
    let rtr: *mut RangeTblRef;
    let base_rte: *mut RangeTblEntry;

    /*----------
     * Check if the view is simply updatable.  According to SQL-92 this means:
     *	- No DISTINCT clause.
     *	- Each TLE is a column reference, and each column appears at most once.
     *	- FROM contains exactly one base relation.
     *	- No GROUP BY or HAVING clauses.
     *	- No set operations (UNION, INTERSECT or EXCEPT).
     *	- No sub-queries in the WHERE clause that reference the target table.
     *
     * We ignore that last restriction since it would be complex to enforce
     * and there isn't any actual benefit to disallowing sub-queries.  (The
     * semantic issues that the standard is presumably concerned about don't
     * arise in Postgres, since any such sub-query will not see any updates
     * executed by the outer query anyway, thanks to MVCC snapshotting.)
     *
     * We also relax the second restriction by supporting part of SQL:1999
     * feature T111, which allows for a mix of updatable and non-updatable
     * columns, provided that an INSERT or UPDATE doesn't attempt to assign to
     * a non-updatable column.
     *
     * In addition we impose these constraints, involving features that are
     * not part of SQL-92:
     *	- No CTEs (WITH clauses).
     *	- No OFFSET or LIMIT clauses (this matches a SQL:2008 restriction).
     *	- No system columns (including whole-row references) in the tlist.
     *	- No window functions in the tlist.
     *	- No set-returning functions in the tlist.
     *
     * Note that we do these checks without recursively expanding the view.
     * If the base relation is a view, we'll recursively deal with it later.
     *----------
     */
    if (*viewquery).distinctClause != NIL {
        return c"Views containing DISTINCT are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    if (*viewquery).groupClause != NIL || !(*viewquery).groupingSets.is_null() {
        return c"Views containing GROUP BY are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    if !(*viewquery).havingQual.is_null() {
        return c"Views containing HAVING are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    if !(*viewquery).setOperations.is_null() {
        return c"Views containing UNION, INTERSECT, or EXCEPT are not automatically updatable."
            .as_ptr(); /* gettext_noop */
    }

    if (*viewquery).cteList != NIL {
        return c"Views containing WITH are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    if !(*viewquery).limitOffset.is_null() || !(*viewquery).limitCount.is_null() {
        return c"Views containing LIMIT or OFFSET are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    /*
     * We must not allow window functions or set returning functions in the
     * targetlist. Otherwise we might end up inserting them into the quals of
     * the main query. We must also check for aggregates in the targetlist in
     * case they appear without a GROUP BY.
     *
     * These restrictions ensure that each row of the view corresponds to a
     * unique row in the underlying base relation.
     */
    if (*viewquery).hasAggs {
        return c"Views that return aggregate functions are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    if (*viewquery).hasWindowFuncs {
        return c"Views that return window functions are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    if (*viewquery).hasTargetSRFs {
        return c"Views that return set-returning functions are not automatically updatable."
            .as_ptr(); /* gettext_noop */
    }

    /*
     * The view query should select from a single base relation, which must be
     * a table or another view.
     */
    if list_length((*(*viewquery).jointree).fromlist) != 1 {
        return c"Views that do not select from a single table or view are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    rtr = *linitial((*(*viewquery).jointree).fromlist) as *mut RangeTblRef;
    if !IsA(rtr, T_RangeTblRef) {
        return c"Views that do not select from a single table or view are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    base_rte = rt_fetch((*rtr).rtindex, (*viewquery).rtable);
    if (*base_rte).rtekind != RTE_RELATION
        || ((*base_rte).relkind != RELKIND_RELATION as c_char
            && (*base_rte).relkind != RELKIND_FOREIGN_TABLE as c_char
            && (*base_rte).relkind != RELKIND_VIEW as c_char
            && (*base_rte).relkind != RELKIND_PARTITIONED_TABLE as c_char)
    {
        return c"Views that do not select from a single table or view are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    if !(*base_rte).tablesample.is_null() {
        return c"Views containing TABLESAMPLE are not automatically updatable.".as_ptr(); /* gettext_noop */
    }

    /*
     * Check that the view has at least one updatable column. This is required
     * for INSERT/UPDATE but not for DELETE.
     */
    if check_cols {
        let mut cell: *mut ListCell;
        let mut found: bool;

        found = false;
        foreach!(cell, (*viewquery).targetList, {
            let tle: *mut TargetEntry = *lfirst(cell) as *mut TargetEntry;

            if view_col_is_auto_updatable(rtr, tle).is_null() {
                found = true;
                break;
            }
        });

        if !found {
            return c"Views that have no updatable columns are not automatically updatable."
                .as_ptr(); /* gettext_noop */
        }
    }

    core::ptr::null() /* the view is updatable */
}

/*
 * view_cols_are_auto_updatable - test whether all of the required columns of
 * an auto-updatable view are actually updatable. Returns NULL (if all the
 * required columns can be updated) or a message string giving the reason that
 * they cannot be.
 *
 * The returned string has not been translated; if it is shown as an error
 * message, the caller should apply _() to translate it.
 *
 * This should be used for INSERT/UPDATE to ensure that we don't attempt to
 * assign to any non-updatable columns.
 *
 * Additionally it may be used to retrieve the set of updatable columns in the
 * view, or if one or more of the required columns is not updatable, the name
 * of the first offending non-updatable column.
 *
 * The caller must have already verified that this is an auto-updatable view
 * using view_query_is_auto_updatable.
 *
 * Note that the checks performed here are only based on the view definition.
 * We do not check whether the referenced columns of the base relation are
 * updatable.
 */
unsafe fn view_cols_are_auto_updatable(
    viewquery: *mut Query,
    required_cols: *mut Bitmapset,
    updatable_cols: *mut *mut Bitmapset,
    non_updatable_col: *mut *mut c_char,
) -> *const c_char {
    let rtr: *mut RangeTblRef;
    let mut col: AttrNumber;
    let mut cell: *mut ListCell;

    /*
     * The caller should have verified that this view is auto-updatable and so
     * there should be a single base relation.
     */
    Assert!(list_length((*(*viewquery).jointree).fromlist) == 1);
    rtr = linitial_node::<RangeTblRef>(T_RangeTblRef, (*(*viewquery).jointree).fromlist);

    /* Initialize the optional return values */
    if !updatable_cols.is_null() {
        *updatable_cols = null_mut();
    }
    if !non_updatable_col.is_null() {
        *non_updatable_col = null_mut();
    }

    /* Test each view column for updatability */
    col = -FirstLowInvalidHeapAttributeNumber as AttrNumber;
    foreach!(cell, (*viewquery).targetList, {
        let tle: *mut TargetEntry = *lfirst(cell) as *mut TargetEntry;
        let col_update_detail: *const c_char;

        col += 1;
        col_update_detail = view_col_is_auto_updatable(rtr, tle);

        if col_update_detail.is_null() {
            /* The column is updatable */
            if !updatable_cols.is_null() {
                *updatable_cols = bms_add_member(*updatable_cols, col as c_int);
            }
        } else if bms_is_member(col as c_int, required_cols) {
            /* The required column is not updatable */
            if !non_updatable_col.is_null() {
                *non_updatable_col = (*tle).resname;
            }
            return col_update_detail;
        }
    });

    core::ptr::null() /* all the required view columns are updatable */
}

/*
 * relation_is_updatable - determine which update events the specified
 * relation supports.
 *
 * Note that views may contain a mix of updatable and non-updatable columns.
 * For a view to support INSERT/UPDATE it must have at least one updatable
 * column, but there is no such restriction for DELETE. If include_cols is
 * non-NULL, then only the specified columns are considered when testing for
 * updatability.
 *
 * Unlike the preceding functions, this does recurse to look at a view's
 * base relations, so it needs to detect recursion.  To do that, we pass
 * a list of currently-considered outer relations.  External callers need
 * only pass NIL.
 *
 * This is used for the information_schema views, which have separate concepts
 * of "updatable" and "trigger updatable".  A relation is "updatable" if it
 * can be updated without the need for triggers (either because it has a
 * suitable RULE, or because it is simple enough to be automatically updated).
 * A relation is "trigger updatable" if it has a suitable INSTEAD OF trigger.
 * The SQL standard regards this as not necessarily updatable, presumably
 * because there is no way of knowing what the trigger will actually do.
 * The information_schema views therefore call this function with
 * include_triggers = false.  However, other callers might only care whether
 * data-modifying SQL will work, so they can pass include_triggers = true
 * to have trigger updatability included in the result.
 *
 * The return value is a bitmask of rule event numbers indicating which of
 * the INSERT, UPDATE and DELETE operations are supported.  (We do it this way
 * so that we can test for UPDATE plus DELETE support in a single call.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn relation_is_updatable(
    reloid: Oid,
    mut outer_reloids: *mut List,
    include_triggers: bool,
    mut include_cols: *mut Bitmapset,
) -> c_int {
    let mut events: c_int = 0;
    let rel: Relation;
    let rulelocks: *mut RuleLock;

    /* #define ALL_EVENTS ((1 << CMD_INSERT) | (1 << CMD_UPDATE) | (1 << CMD_DELETE)) */
    const ALL_EVENTS: c_int = (1 << CMD_INSERT) | (1 << CMD_UPDATE) | (1 << CMD_DELETE);

    /* Since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    rel = try_relation_open(reloid, AccessShareLock as LOCKMODE);

    /*
     * If the relation doesn't exist, return zero rather than throwing an
     * error.  This is helpful since scanning an information_schema view under
     * MVCC rules can result in referencing rels that have actually been
     * deleted already.
     */
    if rel.is_null() {
        return 0;
    }

    /* If we detect a recursive view, report that it is not updatable */
    if list_member_oid(outer_reloids, RelationGetRelid(rel)) {
        relation_close(rel, AccessShareLock as LOCKMODE);
        return 0;
    }

    /* If the relation is a table, it is always updatable */
    if (*(*rel).rd_rel).relkind == RELKIND_RELATION as c_char
        || (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
    {
        relation_close(rel, AccessShareLock as LOCKMODE);
        return ALL_EVENTS;
    }

    /* Look for unconditional DO INSTEAD rules, and note supported events */
    rulelocks = (*rel).rd_rules;
    if !rulelocks.is_null() {
        let mut i: c_int;

        i = 0;
        while i < (*rulelocks).numLocks {
            if (**(*rulelocks).rules.offset(i as isize)).isInstead
                && (**(*rulelocks).rules.offset(i as isize)).qual.is_null()
            {
                events |= (1 << (**(*rulelocks).rules.offset(i as isize)).event) & ALL_EVENTS;
            }
            i += 1;
        }

        /* If we have rules for all events, we're done */
        if events == ALL_EVENTS {
            relation_close(rel, AccessShareLock as LOCKMODE);
            return events;
        }
    }

    /* Similarly look for INSTEAD OF triggers, if they are to be included */
    if include_triggers {
        let trigDesc: *mut TriggerDesc = (*rel).trigdesc;

        if !trigDesc.is_null() {
            if (*trigDesc).trig_insert_instead_row {
                events |= 1 << CMD_INSERT;
            }
            if (*trigDesc).trig_update_instead_row {
                events |= 1 << CMD_UPDATE;
            }
            if (*trigDesc).trig_delete_instead_row {
                events |= 1 << CMD_DELETE;
            }

            /* If we have triggers for all events, we're done */
            if events == ALL_EVENTS {
                relation_close(rel, AccessShareLock as LOCKMODE);
                return events;
            }
        }
    }

    /* If this is a foreign table, check which update events it supports */
    if (*(*rel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        let fdwroutine: *mut FdwRoutine = GetFdwRoutineForRelation(rel, false);

        if (*fdwroutine).IsForeignRelUpdatable.is_some() {
            events |= (*fdwroutine).IsForeignRelUpdatable.unwrap_unchecked()(rel);
        } else {
            /* Assume presence of executor functions is sufficient */
            if (*fdwroutine).ExecForeignInsert.is_some() {
                events |= 1 << CMD_INSERT;
            }
            if (*fdwroutine).ExecForeignUpdate.is_some() {
                events |= 1 << CMD_UPDATE;
            }
            if (*fdwroutine).ExecForeignDelete.is_some() {
                events |= 1 << CMD_DELETE;
            }
        }

        relation_close(rel, AccessShareLock as LOCKMODE);
        return events;
    }

    /* Check if this is an automatically updatable view */
    if (*(*rel).rd_rel).relkind == RELKIND_VIEW as c_char {
        let viewquery: *mut Query = get_view_query(rel);

        if view_query_is_auto_updatable(viewquery, false).is_null() {
            let mut updatable_cols: *mut Bitmapset = null_mut(); /* uninitialized in the C */
            let mut auto_events: c_int;
            let rtr: *mut RangeTblRef;
            let base_rte: *mut RangeTblEntry;
            let baseoid: Oid;

            /*
             * Determine which of the view's columns are updatable. If there
             * are none within the set of columns we are looking at, then the
             * view doesn't support INSERT/UPDATE, but it may still support
             * DELETE.
             */
            view_cols_are_auto_updatable(
                viewquery,
                null_mut(),
                &raw mut updatable_cols,
                null_mut(),
            );

            if !include_cols.is_null() {
                updatable_cols = bms_int_members(updatable_cols, include_cols);
            }

            if bms_is_empty(updatable_cols) {
                auto_events = 1 << CMD_DELETE; /* May support DELETE */
            } else {
                auto_events = ALL_EVENTS; /* May support all events */
            }

            /*
             * The base relation must also support these update commands.
             * Tables are always updatable, but for any other kind of base
             * relation we must do a recursive check limited to the columns
             * referenced by the locally updatable columns in this view.
             */
            rtr = *linitial((*(*viewquery).jointree).fromlist) as *mut RangeTblRef;
            base_rte = rt_fetch((*rtr).rtindex, (*viewquery).rtable);
            Assert!((*base_rte).rtekind == RTE_RELATION);

            if (*base_rte).relkind != RELKIND_RELATION as c_char
                && (*base_rte).relkind != RELKIND_PARTITIONED_TABLE as c_char
            {
                baseoid = (*base_rte).relid;
                outer_reloids = lappend_oid(outer_reloids, RelationGetRelid(rel));
                include_cols = adjust_view_column_set(updatable_cols, (*viewquery).targetList);
                auto_events &=
                    relation_is_updatable(baseoid, outer_reloids, include_triggers, include_cols);
                #[allow(unused_assignments)] /* the C pops outer_reloids and never reads it again */
                {
                    outer_reloids = list_delete_last(outer_reloids);
                }
            }
            events |= auto_events;
        }
    }

    /* If we reach here, the relation may support some update commands */
    relation_close(rel, AccessShareLock as LOCKMODE);
    events
}

/*
 * adjust_view_column_set - map a set of column numbers according to targetlist
 *
 * This is used with simply-updatable views to map column-permissions sets for
 * the view columns onto the matching columns in the underlying base relation.
 * Relevant entries in the targetlist must be plain Vars of the underlying
 * relation (as per the checks above in view_query_is_auto_updatable).
 */
unsafe fn adjust_view_column_set(cols: *mut Bitmapset, targetlist: *mut List) -> *mut Bitmapset {
    pg_func!(adjust_view_column_set);
    let mut result: *mut Bitmapset = null_mut();
    let mut col: c_int;

    col = -1;
    loop {
        col = bms_next_member(cols, col);
        if col < 0 {
            break;
        }
        /* bit numbers are offset by FirstLowInvalidHeapAttributeNumber */
        let attno: AttrNumber = (col + FirstLowInvalidHeapAttributeNumber) as AttrNumber;

        if attno as c_int == InvalidAttrNumber {
            /*
             * There's a whole-row reference to the view.  For permissions
             * purposes, treat it as a reference to each column available from
             * the view.  (We should *not* convert this to a whole-row
             * reference to the base relation, since the view may not touch
             * all columns of the base relation.)
             */
            let mut lc: *mut ListCell;

            foreach!(lc, targetlist, {
                let tle: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, lc);
                let var: *mut Var;

                if (*tle).resjunk {
                    continue;
                }
                var = castNode::<Var, Expr>(T_Var, (*tle).expr);
                result = bms_add_member(
                    result,
                    (*var).varattno as c_int - FirstLowInvalidHeapAttributeNumber,
                );
            });
        } else {
            /*
             * Views do not have system columns, so we do not expect to see
             * any other system attnos here.  If we do find one, the error
             * case will apply.
             */
            let tle: *mut TargetEntry = get_tle_by_resno(targetlist, attno);

            if !tle.is_null() && !(*tle).resjunk && IsA((*tle).expr, T_Var) {
                let var: *mut Var = (*tle).expr as *mut Var;

                result = bms_add_member(
                    result,
                    (*var).varattno as c_int - FirstLowInvalidHeapAttributeNumber,
                );
            } else {
                elog!(
                    ERROR,
                    "attribute number %d not found in view targetlist",
                    attno as c_int
                );
            }
        }
    }

    result
}

/*
 * error_view_not_updatable -
 *	  Report an error due to an attempt to update a non-updatable view.
 *
 * Generally this is expected to be called from the rewriter, with suitable
 * error detail explaining why the view is not updatable.  Note, however, that
 * the executor also performs a just-in-case check that the target view is
 * updatable.  That check is expected to never fail, but if it does, it will
 * call this function with NULL error detail --- see CheckValidResultRel().
 *
 * Note: for MERGE, at least one of the actions in mergeActionList is expected
 * to lack a suitable INSTEAD OF trigger --- see view_has_instead_trigger().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn error_view_not_updatable(
    view: Relation,
    command: CmdType,
    mergeActionList: *mut List,
    detail: *const c_char,
) {
    pg_func!(error_view_not_updatable);
    let trigDesc: *mut TriggerDesc = (*view).trigdesc;

    match command {
        CMD_INSERT => {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot insert into view \"%s\"",
                    RelationGetRelationName(view)
                ),
                if !detail.is_null() {
                    errdetail_internal!("%s", gettext(detail))
                } else {
                    0
                },
                errhint!(
                    "To enable inserting into the view, provide an INSTEAD OF INSERT trigger or an unconditional ON INSERT DO INSTEAD rule."
                )
            );
        }
        CMD_UPDATE => {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("cannot update view \"%s\"", RelationGetRelationName(view)),
                if !detail.is_null() {
                    errdetail_internal!("%s", gettext(detail))
                } else {
                    0
                },
                errhint!(
                    "To enable updating the view, provide an INSTEAD OF UPDATE trigger or an unconditional ON UPDATE DO INSTEAD rule."
                )
            );
        }
        CMD_DELETE => {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot delete from view \"%s\"",
                    RelationGetRelationName(view)
                ),
                if !detail.is_null() {
                    errdetail_internal!("%s", gettext(detail))
                } else {
                    0
                },
                errhint!(
                    "To enable deleting from the view, provide an INSTEAD OF DELETE trigger or an unconditional ON DELETE DO INSTEAD rule."
                )
            );
        }
        CMD_MERGE => {
            /*
             * Note that the error hints here differ from above, since MERGE
             * doesn't support rules.
             */
            foreach_node!(
                MergeAction,
                T_MergeAction,
                action,
                action__state,
                mergeActionList,
                {
                    match (*action).commandType {
                        CMD_INSERT => {
                            if trigDesc.is_null() || !(*trigDesc).trig_insert_instead_row {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                    errmsg!(
                                        "cannot insert into view \"%s\"",
                                        RelationGetRelationName(view)
                                    ),
                                    if !detail.is_null() {
                                        errdetail_internal!("%s", gettext(detail))
                                    } else {
                                        0
                                    },
                                    errhint!(
                                        "To enable inserting into the view using MERGE, provide an INSTEAD OF INSERT trigger."
                                    )
                                );
                            }
                        }
                        CMD_UPDATE => {
                            if trigDesc.is_null() || !(*trigDesc).trig_update_instead_row {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                    errmsg!(
                                        "cannot update view \"%s\"",
                                        RelationGetRelationName(view)
                                    ),
                                    if !detail.is_null() {
                                        errdetail_internal!("%s", gettext(detail))
                                    } else {
                                        0
                                    },
                                    errhint!(
                                        "To enable updating the view using MERGE, provide an INSTEAD OF UPDATE trigger."
                                    )
                                );
                            }
                        }
                        CMD_DELETE => {
                            if trigDesc.is_null() || !(*trigDesc).trig_delete_instead_row {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                    errmsg!(
                                        "cannot delete from view \"%s\"",
                                        RelationGetRelationName(view)
                                    ),
                                    if !detail.is_null() {
                                        errdetail_internal!("%s", gettext(detail))
                                    } else {
                                        0
                                    },
                                    errhint!(
                                        "To enable deleting from the view using MERGE, provide an INSTEAD OF DELETE trigger."
                                    )
                                );
                            }
                        }
                        CMD_NOTHING => {}
                        _ => {
                            elog!(
                                ERROR,
                                "unrecognized commandType: %d",
                                (*action).commandType as c_int
                            );
                        }
                    }
                }
            );
        }
        _ => {
            elog!(ERROR, "unrecognized CmdType: %d", command as c_int);
        }
    }
}

/*
 * rewriteTargetView -
 *	  Attempt to rewrite a query where the target relation is a view, so that
 *	  the view's base relation becomes the target relation.
 *
 * Note that the base relation here may itself be a view, which may or may not
 * have INSTEAD OF triggers or rules to handle the update.  That is handled by
 * the recursion in RewriteQuery.
 */
unsafe fn rewriteTargetView(mut parsetree: *mut Query, view: Relation) -> *mut Query {
    pg_func!(rewriteTargetView);
    let viewquery: *mut Query;
    let mut insert_or_update: bool;
    let mut auto_update_detail: *const c_char;
    let rtr: *mut RangeTblRef;
    let base_rt_index: c_int;
    let new_rt_index: c_int;
    let base_rte: *mut RangeTblEntry;
    let view_rte: *mut RangeTblEntry;
    let mut new_rte: *mut RangeTblEntry;
    let base_perminfo: *mut RTEPermissionInfo;
    let view_perminfo: *mut RTEPermissionInfo;
    let new_perminfo: *mut RTEPermissionInfo;
    let base_rel: Relation;
    let view_targetlist: *mut List;
    let mut lc: *mut ListCell;

    /*
     * Get the Query from the view's ON SELECT rule.  We're going to munge the
     * Query to change the view's base relation into the target relation,
     * along with various other changes along the way, so we need to make a
     * copy of it (get_view_query() returns a pointer into the relcache, so we
     * have to treat it as read-only).
     */
    viewquery = copyObject(get_view_query(view));

    /* Locate RTE and perminfo describing the view in the outer query */
    view_rte = rt_fetch((*parsetree).resultRelation, (*parsetree).rtable);
    view_perminfo = getRTEPermissionInfo((*parsetree).rteperminfos, view_rte);

    /*
     * Are we doing INSERT/UPDATE, or MERGE containing INSERT/UPDATE?  If so,
     * various additional checks on the view columns need to be applied, and
     * any view CHECK OPTIONs need to be enforced.
     */
    insert_or_update =
        (*parsetree).commandType == CMD_INSERT || (*parsetree).commandType == CMD_UPDATE;

    if (*parsetree).commandType == CMD_MERGE {
        foreach_node!(
            MergeAction,
            T_MergeAction,
            action,
            action__state,
            (*parsetree).mergeActionList,
            {
                if (*action).commandType == CMD_INSERT || (*action).commandType == CMD_UPDATE {
                    insert_or_update = true;
                    break;
                }
            }
        );
    }

    /* Check if the expansion of non-system views are restricted */
    if unlikely(
        ((&raw const restrict_nonsystem_relation_kind).read() & RESTRICT_RELKIND_VIEW as c_int)
            != 0
            && RelationGetRelid(view) >= FirstNormalObjectId as Oid,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "access to non-system view \"%s\" is restricted",
                RelationGetRelationName(view)
            )
        );
    }

    /*
     * The view must be updatable, else fail.
     *
     * If we are doing INSERT/UPDATE (or MERGE containing INSERT/UPDATE), we
     * also check that there is at least one updatable column.
     */
    auto_update_detail = view_query_is_auto_updatable(viewquery, insert_or_update);

    if !auto_update_detail.is_null() {
        error_view_not_updatable(
            view,
            (*parsetree).commandType,
            (*parsetree).mergeActionList,
            auto_update_detail,
        );
    }

    /*
     * For INSERT/UPDATE (or MERGE containing INSERT/UPDATE) the modified
     * columns must all be updatable.
     */
    if insert_or_update {
        let mut modified_cols: *mut Bitmapset;
        let mut non_updatable_col: *mut c_char = null_mut(); /* uninitialized in the C */

        /*
         * Compute the set of modified columns as those listed in the result
         * RTE's insertedCols and/or updatedCols sets plus those that are
         * targets of the query's targetlist(s).  We must consider the query's
         * targetlist because rewriteTargetListIU may have added additional
         * targetlist entries for view defaults, and these must also be
         * updatable.  But rewriteTargetListIU can also remove entries if they
         * are DEFAULT markers and the column's default is NULL, so
         * considering only the targetlist would also be wrong.
         */
        modified_cols = bms_union((*view_perminfo).insertedCols, (*view_perminfo).updatedCols);

        foreach!(lc, (*parsetree).targetList, {
            let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

            if !(*tle).resjunk {
                modified_cols = bms_add_member(
                    modified_cols,
                    (*tle).resno as c_int - FirstLowInvalidHeapAttributeNumber,
                );
            }
        });

        if !(*parsetree).onConflict.is_null() {
            foreach!(lc, (*(*parsetree).onConflict).onConflictSet, {
                let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

                if !(*tle).resjunk {
                    modified_cols = bms_add_member(
                        modified_cols,
                        (*tle).resno as c_int - FirstLowInvalidHeapAttributeNumber,
                    );
                }
            });
        }

        foreach_node!(
            MergeAction,
            T_MergeAction,
            action,
            action__state,
            (*parsetree).mergeActionList,
            {
                if (*action).commandType == CMD_INSERT || (*action).commandType == CMD_UPDATE {
                    foreach_node!(
                        TargetEntry,
                        T_TargetEntry,
                        tle,
                        tle__state,
                        (*action).targetList,
                        {
                            if !(*tle).resjunk {
                                modified_cols = bms_add_member(
                                    modified_cols,
                                    (*tle).resno as c_int - FirstLowInvalidHeapAttributeNumber,
                                );
                            }
                        }
                    );
                }
            }
        );

        auto_update_detail = view_cols_are_auto_updatable(
            viewquery,
            modified_cols,
            null_mut(),
            &raw mut non_updatable_col,
        );
        if !auto_update_detail.is_null() {
            /*
             * This is a different error, caused by an attempt to update a
             * non-updatable column in an otherwise updatable view.
             */
            match (*parsetree).commandType {
                CMD_INSERT => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot insert into column \"%s\" of view \"%s\"",
                            non_updatable_col,
                            RelationGetRelationName(view)
                        ),
                        errdetail_internal!("%s", gettext(auto_update_detail))
                    );
                }
                CMD_UPDATE => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot update column \"%s\" of view \"%s\"",
                            non_updatable_col,
                            RelationGetRelationName(view)
                        ),
                        errdetail_internal!("%s", gettext(auto_update_detail))
                    );
                }
                CMD_MERGE => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot merge into column \"%s\" of view \"%s\"",
                            non_updatable_col,
                            RelationGetRelationName(view)
                        ),
                        errdetail_internal!("%s", gettext(auto_update_detail))
                    );
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized CmdType: %d",
                        (*parsetree).commandType as c_int
                    );
                }
            }
        }
    }

    /*
     * For MERGE, there must not be any INSTEAD OF triggers on an otherwise
     * updatable view.  The caller already checked that there isn't a full set
     * of INSTEAD OF triggers, so this is to guard against having a partial
     * set (mixing auto-update and trigger-update actions in a single command
     * isn't supported).
     */
    if (*parsetree).commandType == CMD_MERGE {
        foreach_node!(
            MergeAction,
            T_MergeAction,
            action,
            action__state,
            (*parsetree).mergeActionList,
            {
                if (*action).commandType != CMD_NOTHING
                    && view_has_instead_trigger(view, (*action).commandType, NIL)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot merge into view \"%s\"",
                            RelationGetRelationName(view)
                        ),
                        errdetail!(
                            "MERGE is not supported for views with INSTEAD OF triggers for some actions but not all."
                        ),
                        errhint!(
                            "To enable merging into the view, either provide a full set of INSTEAD OF triggers or drop the existing INSTEAD OF triggers."
                        )
                    );
                }
            }
        );
    }

    /*
     * If we get here, view_query_is_auto_updatable() has verified that the
     * view contains a single base relation.
     */
    Assert!(list_length((*(*viewquery).jointree).fromlist) == 1);
    rtr = linitial_node::<RangeTblRef>(T_RangeTblRef, (*(*viewquery).jointree).fromlist);

    base_rt_index = (*rtr).rtindex;
    base_rte = rt_fetch(base_rt_index, (*viewquery).rtable);
    Assert!((*base_rte).rtekind == RTE_RELATION);
    base_perminfo = getRTEPermissionInfo((*viewquery).rteperminfos, base_rte);

    /*
     * Up to now, the base relation hasn't been touched at all in our query.
     * We need to acquire lock on it before we try to do anything with it.
     * (The subsequent recursive call of RewriteQuery will suppose that we
     * already have the right lock!)  Since it will become the query target
     * relation, RowExclusiveLock is always the right thing.
     */
    base_rel = relation_open((*base_rte).relid, RowExclusiveLock as LOCKMODE);

    /*
     * While we have the relation open, update the RTE's relkind, just in case
     * it changed since this view was made (cf. AcquireRewriteLocks).
     */
    (*base_rte).relkind = (*(*base_rel).rd_rel).relkind;

    /*
     * If the view query contains any sublink subqueries then we need to also
     * acquire locks on any relations they refer to.  We know that there won't
     * be any subqueries in the range table or CTEs, so we can skip those, as
     * in AcquireRewriteLocks.
     */
    if (*viewquery).hasSubLinks {
        let mut context: acquireLocksOnSubLinks_context =
            acquireLocksOnSubLinks_context { for_execute: false }; /* uninitialized in the C */

        context.for_execute = true;
        query_tree_walker(
            viewquery,
            acquireLocksOnSubLinks,
            &raw mut context,
            QTW_IGNORE_RC_SUBQUERIES as c_int,
        );
    }

    /*
     * Create a new target RTE describing the base relation, and add it to the
     * outer query's rangetable.  (What's happening in the next few steps is
     * very much like what the planner would do to "pull up" the view into the
     * outer query.  Perhaps someday we should refactor things enough so that
     * we can share code with the planner.)
     *
     * Be sure to set rellockmode to the correct thing for the target table.
     * Since we copied the whole viewquery above, we can just scribble on
     * base_rte instead of copying it.
     */
    new_rte = base_rte;
    (*new_rte).rellockmode = RowExclusiveLock as c_int;

    (*parsetree).rtable = lappend((*parsetree).rtable, new_rte as *mut c_void);
    new_rt_index = list_length((*parsetree).rtable);

    /*
     * INSERTs never inherit.  For UPDATE/DELETE/MERGE, we use the view
     * query's inheritance flag for the base relation.
     */
    if (*parsetree).commandType == CMD_INSERT {
        (*new_rte).inh = false;
    }

    /*
     * Adjust the view's targetlist Vars to reference the new target RTE, ie
     * make their varnos be new_rt_index instead of base_rt_index.  There can
     * be no Vars for other rels in the tlist, so this is sufficient to pull
     * up the tlist expressions for use in the outer query.  The tlist will
     * provide the replacement expressions used by ReplaceVarsFromTargetList
     * below.
     */
    view_targetlist = (*viewquery).targetList;

    ChangeVarNodes(view_targetlist as *mut Node, base_rt_index, new_rt_index, 0);

    /*
     * If the view has "security_invoker" set, mark the new target relation
     * for the permissions checks that we want to enforce against the query
     * caller. Otherwise we want to enforce them against the view owner.
     *
     * At the relation level, require the same INSERT/UPDATE/DELETE
     * permissions that the query caller needs against the view.  We drop the
     * ACL_SELECT bit that is presumably in new_perminfo->requiredPerms
     * initially.
     *
     * Note: the original view's RTEPermissionInfo remains in the query's
     * rteperminfos so that the executor still performs appropriate
     * permissions checks for the query caller's use of the view.
     *
     * Disregard the perminfo in viewquery->rteperminfos that the base_rte
     * would currently be pointing at, because we'd like it to point now to a
     * new one that will be filled below.  Must set perminfoindex to 0 to not
     * trip over the Assert in addRTEPermissionInfo().
     */
    (*new_rte).perminfoindex = 0;
    new_perminfo = addRTEPermissionInfo(&raw mut (*parsetree).rteperminfos, new_rte);
    if RelationHasSecurityInvoker(view) {
        (*new_perminfo).checkAsUser = InvalidOid;
    } else {
        (*new_perminfo).checkAsUser = (*(*view).rd_rel).relowner;
    }
    (*new_perminfo).requiredPerms = (*view_perminfo).requiredPerms;

    /*
     * Now for the per-column permissions bits.
     *
     * Initially, new_perminfo (base_perminfo) contains selectedCols
     * permission check bits for all base-rel columns referenced by the view,
     * but since the view is a SELECT query its insertedCols/updatedCols is
     * empty.  We set insertedCols and updatedCols to include all the columns
     * the outer query is trying to modify, adjusting the column numbers as
     * needed.  But we leave selectedCols as-is, so the view owner must have
     * read permission for all columns used in the view definition, even if
     * some of them are not read by the outer query.  We could try to limit
     * selectedCols to only columns used in the transformed query, but that
     * does not correspond to what happens in ordinary SELECT usage of a view:
     * all referenced columns must have read permission, even if optimization
     * finds that some of them can be discarded during query transformation.
     * The flattening we're doing here is an optional optimization, too.  (If
     * you are unpersuaded and want to change this, note that applying
     * adjust_view_column_set to view_perminfo->selectedCols is clearly *not*
     * the right answer, since that neglects base-rel columns used in the
     * view's WHERE quals.)
     *
     * This step needs the modified view targetlist, so we have to do things
     * in this order.
     */
    Assert!(
        bms_is_empty((*new_perminfo).insertedCols) && bms_is_empty((*new_perminfo).updatedCols)
    );

    (*new_perminfo).selectedCols = (*base_perminfo).selectedCols;

    (*new_perminfo).insertedCols =
        adjust_view_column_set((*view_perminfo).insertedCols, view_targetlist);

    (*new_perminfo).updatedCols =
        adjust_view_column_set((*view_perminfo).updatedCols, view_targetlist);

    /*
     * Move any security barrier quals from the view RTE onto the new target
     * RTE.  Any such quals should now apply to the new target RTE and will
     * not reference the original view RTE in the rewritten query.
     */
    (*new_rte).securityQuals = (*view_rte).securityQuals;
    (*view_rte).securityQuals = NIL;

    /*
     * Now update all Vars in the outer query that reference the view to
     * reference the appropriate column of the base relation instead.
     */
    parsetree = ReplaceVarsFromTargetList(
        parsetree as *mut Node,
        (*parsetree).resultRelation,
        0,
        view_rte,
        view_targetlist,
        new_rt_index,
        REPLACEVARS_REPORT_ERROR,
        0,
        null_mut(),
    ) as *mut Query;

    /*
     * Update all other RTI references in the query that point to the view
     * (for example, parsetree->resultRelation itself) to point to the new
     * base relation instead.  Vars will not be affected since none of them
     * reference parsetree->resultRelation any longer.
     */
    ChangeVarNodes(
        parsetree as *mut Node,
        (*parsetree).resultRelation,
        new_rt_index,
        0,
    );
    Assert!((*parsetree).resultRelation == new_rt_index);

    /*
     * For INSERT/UPDATE we must also update resnos in the targetlist to refer
     * to columns of the base relation, since those indicate the target
     * columns to be affected.  Similarly, for MERGE we must update the resnos
     * in the merge action targetlists of any INSERT/UPDATE actions.
     *
     * Note that this destroys the resno ordering of the targetlists, but that
     * will be fixed when we recurse through RewriteQuery, which will invoke
     * rewriteTargetListIU again on the updated targetlists.
     */
    if (*parsetree).commandType != CMD_DELETE {
        foreach!(lc, (*parsetree).targetList, {
            let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;
            let view_tle: *mut TargetEntry;

            if (*tle).resjunk {
                continue;
            }

            view_tle = get_tle_by_resno(view_targetlist, (*tle).resno);
            if !view_tle.is_null() && !(*view_tle).resjunk && IsA((*view_tle).expr, T_Var) {
                (*tle).resno = (*((*view_tle).expr as *mut Var)).varattno;
            } else {
                elog!(
                    ERROR,
                    "attribute number %d not found in view targetlist",
                    (*tle).resno as c_int
                );
            }
        });

        foreach_node!(
            MergeAction,
            T_MergeAction,
            action,
            action__state,
            (*parsetree).mergeActionList,
            {
                if (*action).commandType == CMD_INSERT || (*action).commandType == CMD_UPDATE {
                    foreach_node!(
                        TargetEntry,
                        T_TargetEntry,
                        tle,
                        tle__state,
                        (*action).targetList,
                        {
                            let view_tle: *mut TargetEntry;

                            if (*tle).resjunk {
                                continue;
                            }

                            view_tle = get_tle_by_resno(view_targetlist, (*tle).resno);
                            if !view_tle.is_null()
                                && !(*view_tle).resjunk
                                && IsA((*view_tle).expr, T_Var)
                            {
                                (*tle).resno = (*((*view_tle).expr as *mut Var)).varattno;
                            } else {
                                elog!(
                                    ERROR,
                                    "attribute number %d not found in view targetlist",
                                    (*tle).resno as c_int
                                );
                            }
                        }
                    );
                }
            }
        );
    }

    /*
     * For INSERT .. ON CONFLICT .. DO SELECT/UPDATE, we must also update
     * assorted stuff in the onConflict data structure.
     */
    if !(*parsetree).onConflict.is_null()
        && ((*(*parsetree).onConflict).action == ONCONFLICT_UPDATE
            || (*(*parsetree).onConflict).action == ONCONFLICT_SELECT)
    {
        let old_exclRelIndex: Index;
        let new_exclRelIndex: Index;
        let new_exclNSItem: *mut ParseNamespaceItem;
        let new_exclRte: *mut RangeTblEntry;
        let tmp_tlist: *mut List;

        /*
         * For ON CONFLICT DO UPDATE, update the resnos in the auxiliary
         * UPDATE targetlist to refer to columns of the base relation.
         */
        foreach!(lc, (*(*parsetree).onConflict).onConflictSet, {
            let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;
            let view_tle: *mut TargetEntry;

            if (*tle).resjunk {
                continue;
            }

            view_tle = get_tle_by_resno(view_targetlist, (*tle).resno);
            if !view_tle.is_null() && !(*view_tle).resjunk && IsA((*view_tle).expr, T_Var) {
                (*tle).resno = (*((*view_tle).expr as *mut Var)).varattno;
            } else {
                elog!(
                    ERROR,
                    "attribute number %d not found in view targetlist",
                    (*tle).resno as c_int
                );
            }
        });

        /*
         * Create a new RTE for the EXCLUDED pseudo-relation, using the
         * query's new base rel (which may well have a different column list
         * from the view, hence we need a new column alias list).  This should
         * match transformOnConflictClause.  In particular, note that the
         * relkind is set to composite to signal that we're not dealing with
         * an actual relation.
         */
        old_exclRelIndex = (*(*parsetree).onConflict).exclRelIndex as Index;

        new_exclNSItem = addRangeTableEntryForRelation(
            make_parsestate(null_mut()),
            base_rel,
            RowExclusiveLock as LOCKMODE,
            makeAlias(c"excluded".as_ptr(), NIL),
            false,
            false,
        );
        new_exclRte = (*new_exclNSItem).p_rte;
        (*new_exclRte).relkind = RELKIND_COMPOSITE_TYPE as c_char;
        /* Ignore the RTEPermissionInfo that would've been added. */
        (*new_exclRte).perminfoindex = 0;

        (*parsetree).rtable = lappend((*parsetree).rtable, new_exclRte as *mut c_void);
        /* new_exclRelIndex = parsetree->onConflict->exclRelIndex = list_length(...) */
        (*(*parsetree).onConflict).exclRelIndex = list_length((*parsetree).rtable);
        new_exclRelIndex = (*(*parsetree).onConflict).exclRelIndex as Index;

        /*
         * Replace the targetlist for the EXCLUDED pseudo-relation with a new
         * one, representing the columns from the new base relation.
         */
        (*(*parsetree).onConflict).exclRelTlist =
            BuildOnConflictExcludedTargetlist(base_rel, new_exclRelIndex);

        /*
         * Update all Vars in the ON CONFLICT clause that refer to the old
         * EXCLUDED pseudo-relation.  We want to use the column mappings
         * defined in the view targetlist, but we need the outputs to refer to
         * the new EXCLUDED pseudo-relation rather than the new target RTE.
         * Also notice that "EXCLUDED.*" will be expanded using the view's
         * rowtype, which seems correct.
         */
        tmp_tlist = copyObject(view_targetlist);

        ChangeVarNodes(
            tmp_tlist as *mut Node,
            new_rt_index,
            new_exclRelIndex as c_int,
            0,
        );

        (*parsetree).onConflict = ReplaceVarsFromTargetList(
            (*parsetree).onConflict as *mut Node,
            old_exclRelIndex as c_int,
            0,
            view_rte,
            tmp_tlist,
            new_rt_index,
            REPLACEVARS_REPORT_ERROR,
            0,
            &raw mut (*parsetree).hasSubLinks,
        ) as *mut OnConflictExpr;
    }

    /*
     * For UPDATE/DELETE/MERGE, pull up any WHERE quals from the view.  We
     * know that any Vars in the quals must reference the one base relation,
     * so we need only adjust their varnos to reference the new target (just
     * the same as we did with the view targetlist).
     *
     * If it's a security-barrier view, its WHERE quals must be applied before
     * quals from the outer query, so we attach them to the RTE as security
     * barrier quals rather than adding them to the main WHERE clause.
     *
     * For INSERT, the view's quals can be ignored in the main query.
     */
    if (*parsetree).commandType != CMD_INSERT && !(*(*viewquery).jointree).quals.is_null() {
        let mut viewqual: *mut Node = (*(*viewquery).jointree).quals;

        /*
         * Even though we copied viewquery already at the top of this
         * function, we must duplicate the viewqual again here, because we may
         * need to use the quals again below for a WithCheckOption clause.
         */
        viewqual = copyObject(viewqual);

        ChangeVarNodes(viewqual, base_rt_index, new_rt_index, 0);

        if RelationIsSecurityView(view) {
            /*
             * The view's quals go in front of existing barrier quals: those
             * would have come from an outer level of security-barrier view,
             * and so must get evaluated later.
             *
             * Note: the parsetree has been mutated, so the new_rte pointer is
             * stale and needs to be re-computed.
             */
            new_rte = rt_fetch(new_rt_index, (*parsetree).rtable);
            (*new_rte).securityQuals = lcons(viewqual as *mut c_void, (*new_rte).securityQuals);

            /*
             * Do not set parsetree->hasRowSecurity, because these aren't RLS
             * conditions (they aren't affected by enabling/disabling RLS).
             */

            /*
             * Make sure that the query is marked correctly if the added qual
             * has sublinks.
             */
            if !(*parsetree).hasSubLinks {
                (*parsetree).hasSubLinks = checkExprHasSubLink(viewqual);
            }
        } else {
            AddQual(parsetree, viewqual);
        }
    }

    /*
     * For INSERT/UPDATE (or MERGE containing INSERT/UPDATE), if the view has
     * the WITH CHECK OPTION, or any parent view specified WITH CASCADED CHECK
     * OPTION, add the quals from the view to the query's withCheckOptions
     * list.  For INSERT ... ON CONFLICT DO SELECT/UPDATE, add them to the
     * list as a check on the existing row as well, whether or not the view
     * has a check option.  (Using a WithCheckOption for a view that has none
     * is a bit unorthodox, but it's a good fit for ON CONFLICT.  Unlike with
     * a plain UPDATE, we need to throw an error when there's a conflicting
     * row that doesn't belong in the target view.)
     */
    if insert_or_update {
        let mut has_wco: bool = RelationHasCheckOption(view);
        let mut cascaded: bool = RelationHasCascadedCheckOption(view);
        let do_conflict_check: bool = !(*parsetree).onConflict.is_null()
            && ((*(*parsetree).onConflict).action == ONCONFLICT_UPDATE
                || (*(*parsetree).onConflict).action == ONCONFLICT_SELECT);

        /*
         * If the parent view has a cascaded check option, treat this view as
         * if it also had a cascaded check option.
         *
         * New WithCheckOptions are added to the start of the list, so if
         * there is a cascaded check option, it will be the first item in the
         * list.
         */
        if (*parsetree).withCheckOptions != NIL {
            let parent_wco: *mut WithCheckOption =
                *linitial((*parsetree).withCheckOptions) as *mut WithCheckOption;

            if (*parent_wco).cascaded {
                has_wco = true;
                cascaded = true;
            }
        }

        /*
         * New WithCheckOptions are added to the start of the list, so that
         * checks on inner views are run before checks on outer views, as
         * required by the SQL standard.  When there is an ON CONFLICT check,
         * it is prepended first, so that any real check option ends up at the
         * head of the list, where the parent-cascade check above expects it.
         *
         * Nothing is added when this view has no quals, except for a CASCADED
         * check option, which is needed even then, since there may be quals
         * on child views.
         */
        if (has_wco || do_conflict_check) && (cascaded || !(*(*viewquery).jointree).quals.is_null())
        {
            if !(*(*viewquery).jointree).quals.is_null() {
                ChangeVarNodes(
                    (*(*viewquery).jointree).quals,
                    base_rt_index,
                    new_rt_index,
                    0,
                );

                /*
                 * For INSERT, make sure that the query is marked correctly if
                 * the added qual has sublinks.  This can be skipped for
                 * UPDATE/MERGE, since the same qual will have already been
                 * added above, and the check will already have been done.
                 */
                if !(*parsetree).hasSubLinks && (*parsetree).commandType == CMD_INSERT {
                    (*parsetree).hasSubLinks = checkExprHasSubLink((*(*viewquery).jointree).quals);
                }
            }

            /*
             * For INSERT ... ON CONFLICT DO SELECT/UPDATE, the conflict
             * action acts on an existing row, which must be visible through
             * the view
             */
            if do_conflict_check && !(*(*viewquery).jointree).quals.is_null() {
                let wco: *mut WithCheckOption = makeNode::<WithCheckOption>(T_WithCheckOption);

                (*wco).kind = WCO_VIEW_CONFLICT_CHECK;
                (*wco).relname = pstrdup(RelationGetRelationName(view));
                (*wco).polname = null_mut();
                /* Copy; WCO_VIEW_CHECK entry below owns the original quals */
                (*wco).qual = copyObject((*(*viewquery).jointree).quals);
                (*wco).cascaded = false;

                (*parsetree).withCheckOptions =
                    lcons(wco as *mut c_void, (*parsetree).withCheckOptions);
            }

            if has_wco {
                let wco: *mut WithCheckOption = makeNode::<WithCheckOption>(T_WithCheckOption);

                (*wco).kind = WCO_VIEW_CHECK;
                (*wco).relname = pstrdup(RelationGetRelationName(view));
                (*wco).polname = null_mut();
                (*wco).qual = (*(*viewquery).jointree).quals;
                (*wco).cascaded = cascaded;

                (*parsetree).withCheckOptions =
                    lcons(wco as *mut c_void, (*parsetree).withCheckOptions);
            }
        }
    }

    table_close(base_rel, NoLock as LOCKMODE);

    parsetree
}

/*
 * RewriteQuery -
 *	  rewrites the query and apply the rules again on the queries rewritten
 *
 * rewrite_events is a list of open query-rewrite actions, so we can detect
 * infinite recursion.
 *
 * orig_rt_length is the length of the originating query's rtable, for product
 * queries created by fireRules(), and 0 otherwise.  This is used to skip any
 * already-processed VALUES RTEs from the original query.
 *
 * num_ctes_processed is the number of CTEs at the end of the query's cteList
 * that have already been rewritten, and must not be rewritten again.
 */
unsafe fn RewriteQuery(
    mut parsetree: *mut Query,
    mut rewrite_events: *mut List,
    orig_rt_length: c_int,
    mut num_ctes_processed: c_int,
) -> *mut List {
    pg_func!(RewriteQuery);
    let event: CmdType = (*parsetree).commandType;
    let mut instead: bool = false;
    let mut returning: bool = false;
    let mut updatableview: bool = false;
    let mut qual_product: *mut Query = null_mut();
    let mut rewritten: *mut List = NIL;
    let mut lc1: *mut ListCell;

    /*
     * First, recursively process any insert/update/delete/merge statements in
     * WITH clauses.  (We have to do this first because the WITH clauses may
     * get copied into rule actions below.)
     *
     * Any new WITH clauses from rule actions are processed when we recurse
     * into product queries below.  However, when recursing, we must take care
     * to avoid rewriting a CTE query more than once (because expanding
     * generated columns in the targetlist more than once would fail).  Since
     * new CTEs from product queries are added to the start of the list (see
     * rewriteRuleAction), we just skip the last num_ctes_processed items.
     */
    foreach!(lc1, (*parsetree).cteList, lc1__state, {
        let cte: *mut CommonTableExpr = lfirst_node::<CommonTableExpr>(T_CommonTableExpr, lc1);
        let mut ctequery: *mut Query = castNode::<Query, Node>(T_Query, (*cte).ctequery);
        let i: c_int = foreach_current_index!(lc1__state);
        let newstuff: *mut List;

        /* Skip already-processed CTEs at the end of the list */
        if i >= list_length((*parsetree).cteList) - num_ctes_processed {
            break;
        }

        if (*ctequery).commandType == CMD_SELECT {
            continue;
        }

        newstuff = RewriteQuery(ctequery, rewrite_events, 0, 0);

        /*
         * Currently we can only handle unconditional, single-statement DO
         * INSTEAD rules correctly; we have to get exactly one non-utility
         * Query out of the rewrite operation to stuff back into the CTE node.
         */
        if list_length(newstuff) == 1 {
            /* Must check it's not a utility command */
            ctequery = linitial_node::<Query>(T_Query, newstuff);
            if !((*ctequery).commandType == CMD_SELECT
                || (*ctequery).commandType == CMD_UPDATE
                || (*ctequery).commandType == CMD_INSERT
                || (*ctequery).commandType == CMD_DELETE
                || (*ctequery).commandType == CMD_MERGE)
            {
                /*
                 * Currently it could only be NOTIFY; this error message will
                 * need work if we ever allow other utility commands in rules.
                 */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "DO INSTEAD NOTIFY rules are not supported for data-modifying statements in WITH"
                    )
                );
            }
            /* WITH queries should never be canSetTag */
            Assert!(!(*ctequery).canSetTag);
            /* Push the single Query back into the CTE node */
            (*cte).ctequery = ctequery as *mut Node;
        } else if newstuff == NIL {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "DO INSTEAD NOTHING rules are not supported for data-modifying statements in WITH"
                )
            );
        } else {
            let mut lc2: *mut ListCell;

            /* examine queries to determine which error message to issue */
            foreach!(lc2, newstuff, {
                let q: *mut Query = *lfirst(lc2) as *mut Query;

                if (*q).querySource == QSRC_QUAL_INSTEAD_RULE {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "conditional DO INSTEAD rules are not supported for data-modifying statements in WITH"
                        )
                    );
                }
                if (*q).querySource == QSRC_NON_INSTEAD_RULE {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "DO ALSO rules are not supported for data-modifying statements in WITH"
                        )
                    );
                }
            });

            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "multi-statement DO INSTEAD rules are not supported for data-modifying statements in WITH"
                )
            );
        }
    });
    num_ctes_processed = list_length((*parsetree).cteList);

    /*
     * If the statement is an insert, update, delete, or merge, adjust its
     * targetlist as needed, and then fire INSERT/UPDATE/DELETE rules on it.
     *
     * SELECT rules are handled later when we have all the queries that should
     * get executed.  Also, utilities aren't rewritten at all (do we still
     * need that check?)
     */
    if event != CMD_SELECT && event != CMD_UTILITY {
        let result_relation: c_int;
        let rt_entry: *mut RangeTblEntry;
        let rt_entry_relation: Relation;
        let locks: *mut List;
        let product_orig_rt_length: c_int;
        let mut product_queries: *mut List;
        let mut hasUpdate: bool = false;
        let mut values_rte_index: c_int = 0;
        let mut defaults_remaining: bool = false;

        result_relation = (*parsetree).resultRelation;
        Assert!(result_relation != 0);
        rt_entry = rt_fetch(result_relation, (*parsetree).rtable);
        Assert!((*rt_entry).rtekind == RTE_RELATION);

        /*
         * We can use NoLock here since either the parser or
         * AcquireRewriteLocks should have locked the rel already.
         */
        rt_entry_relation = relation_open((*rt_entry).relid, NoLock as LOCKMODE);

        /*
         * Rewrite the targetlist as needed for the command type.
         */
        if event == CMD_INSERT {
            let mut lc2: *mut ListCell;
            let mut values_rte: *mut RangeTblEntry = null_mut();

            /*
             * Test if it's a multi-row INSERT ... VALUES (...), (...), ... by
             * looking for a VALUES RTE in the fromlist.  For product queries,
             * we must ignore any already-processed VALUES RTEs from the
             * original query.  These appear at the start of the rangetable.
             */
            foreach!(lc2, (*(*parsetree).jointree).fromlist, {
                let rtr: *mut RangeTblRef = *lfirst(lc2) as *mut RangeTblRef;

                if IsA(rtr, T_RangeTblRef) && (*rtr).rtindex > orig_rt_length {
                    let rte: *mut RangeTblEntry = rt_fetch((*rtr).rtindex, (*parsetree).rtable);

                    if (*rte).rtekind == RTE_VALUES {
                        /* should not find more than one VALUES RTE */
                        if !values_rte.is_null() {
                            elog!(ERROR, "more than one VALUES RTE found");
                        }

                        values_rte = rte;
                        values_rte_index = (*rtr).rtindex;
                    }
                }
            });

            if !values_rte.is_null() {
                let mut unused_values_attrnos: *mut Bitmapset = null_mut();

                /* Process the main targetlist ... */
                (*parsetree).targetList = rewriteTargetListIU(
                    (*parsetree).targetList,
                    (*parsetree).commandType,
                    (*parsetree).override_,
                    rt_entry_relation,
                    values_rte,
                    values_rte_index,
                    &raw mut unused_values_attrnos,
                );
                /* ... and the VALUES expression lists */
                if !rewriteValuesRTE(
                    parsetree,
                    values_rte,
                    values_rte_index,
                    rt_entry_relation,
                    unused_values_attrnos,
                ) {
                    defaults_remaining = true;
                }
            } else {
                /* Process just the main targetlist */
                (*parsetree).targetList = rewriteTargetListIU(
                    (*parsetree).targetList,
                    (*parsetree).commandType,
                    (*parsetree).override_,
                    rt_entry_relation,
                    null_mut(),
                    0,
                    null_mut(),
                );
            }

            if !(*parsetree).onConflict.is_null()
                && (*(*parsetree).onConflict).action == ONCONFLICT_UPDATE
            {
                (*(*parsetree).onConflict).onConflictSet = rewriteTargetListIU(
                    (*(*parsetree).onConflict).onConflictSet,
                    CMD_UPDATE,
                    (*parsetree).override_,
                    rt_entry_relation,
                    null_mut(),
                    0,
                    null_mut(),
                );
            }
        } else if event == CMD_UPDATE {
            Assert!((*parsetree).override_ == OVERRIDING_NOT_SET);
            (*parsetree).targetList = rewriteTargetListIU(
                (*parsetree).targetList,
                (*parsetree).commandType,
                (*parsetree).override_,
                rt_entry_relation,
                null_mut(),
                0,
                null_mut(),
            );
        } else if event == CMD_MERGE {
            Assert!((*parsetree).override_ == OVERRIDING_NOT_SET);

            /*
             * Rewrite each action targetlist separately
             */
            foreach!(lc1, (*parsetree).mergeActionList, {
                let action: *mut MergeAction = *lfirst(lc1) as *mut MergeAction;

                match (*action).commandType {
                    CMD_NOTHING | CMD_DELETE => { /* Nothing to do here */ }
                    CMD_UPDATE | CMD_INSERT => {
                        /*
                         * MERGE actions do not permit multi-row INSERTs, so
                         * there is no VALUES RTE to deal with here.
                         */
                        (*action).targetList = rewriteTargetListIU(
                            (*action).targetList,
                            (*action).commandType,
                            (*action).override_,
                            rt_entry_relation,
                            null_mut(),
                            0,
                            null_mut(),
                        );
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized commandType: %d",
                            (*action).commandType as c_int
                        );
                    }
                }
            });
        } else if event == CMD_DELETE {
            /* Nothing to do here */
        } else {
            elog!(ERROR, "unrecognized commandType: %d", event as c_int);
        }

        /*
         * Collect and apply the appropriate rules.
         */
        locks = matchLocks(
            event,
            rt_entry_relation,
            result_relation,
            parsetree,
            &raw mut hasUpdate,
        );

        product_orig_rt_length = list_length((*parsetree).rtable);
        product_queries = fireRules(
            parsetree,
            result_relation,
            event,
            locks,
            &raw mut instead,
            &raw mut returning,
            &raw mut qual_product,
        );

        /*
         * If we have a VALUES RTE with any remaining untouched DEFAULT items,
         * and we got any product queries, finalize the VALUES RTE for each
         * product query (replacing the remaining DEFAULT items with NULLs).
         * We don't do this for the original query, because we know that it
         * must be an auto-insert on a view, and so should use the base
         * relation's defaults for any remaining DEFAULT items.
         */
        if defaults_remaining && product_queries != NIL {
            let mut n: *mut ListCell;

            /*
             * Each product query has its own copy of the VALUES RTE at the
             * same index in the rangetable, so we must finalize each one.
             *
             * Note that if the product query is an INSERT ... SELECT, then
             * the VALUES RTE will be at the same index in the SELECT part of
             * the product query rather than the top-level product query
             * itself.
             */
            foreach!(n, product_queries, {
                let mut pt: *mut Query = *lfirst(n) as *mut Query;
                let values_rte: *mut RangeTblEntry;

                if (*pt).commandType == CMD_INSERT
                    && !(*pt).jointree.is_null()
                    && IsA((*pt).jointree, T_FromExpr)
                    && list_length((*(*pt).jointree).fromlist) == 1
                {
                    let jtnode: *mut Node = *linitial((*(*pt).jointree).fromlist) as *mut Node;

                    if IsA(jtnode, T_RangeTblRef) {
                        let rtindex: c_int = (*(jtnode as *mut RangeTblRef)).rtindex;
                        let src_rte: *mut RangeTblEntry = rt_fetch(rtindex, (*pt).rtable);

                        if (*src_rte).rtekind == RTE_SUBQUERY
                            && !(*src_rte).subquery.is_null()
                            && IsA((*src_rte).subquery, T_Query)
                            && (*(*src_rte).subquery).commandType == CMD_SELECT
                        {
                            pt = (*src_rte).subquery;
                        }
                    }
                }

                values_rte = rt_fetch(values_rte_index, (*pt).rtable);
                if (*values_rte).rtekind != RTE_VALUES {
                    elog!(ERROR, "failed to find VALUES RTE in product query");
                }

                rewriteValuesRTEToNulls(pt, values_rte);
            });
        }

        /*
         * If there was no unqualified INSTEAD rule, and the target relation
         * is a view without any INSTEAD OF triggers, see if the view can be
         * automatically updated.  If so, we perform the necessary query
         * transformation here and add the resulting query to the
         * product_queries list, so that it gets recursively rewritten if
         * necessary.  For MERGE, the view must be automatically updatable if
         * any of the merge actions lack a corresponding INSTEAD OF trigger.
         *
         * If the view cannot be automatically updated, we throw an error here
         * which is OK since the query would fail at runtime anyway.  Throwing
         * the error here is preferable to the executor check since we have
         * more detailed information available about why the view isn't
         * updatable.
         */
        if !instead
            && (*(*rt_entry_relation).rd_rel).relkind == RELKIND_VIEW as c_char
            && !view_has_instead_trigger(rt_entry_relation, event, (*parsetree).mergeActionList)
        {
            /*
             * If there were any qualified INSTEAD rules, don't allow the view
             * to be automatically updated (an unqualified INSTEAD rule or
             * INSTEAD OF trigger is required).
             */
            if !qual_product.is_null() {
                error_view_not_updatable(
                    rt_entry_relation,
                    (*parsetree).commandType,
                    (*parsetree).mergeActionList,
                    c"Views with conditional DO INSTEAD rules are not automatically updatable."
                        .as_ptr(), /* gettext_noop */
                );
            }

            /*
             * Attempt to rewrite the query to automatically update the view.
             * This throws an error if the view can't be automatically
             * updated.
             */
            parsetree = rewriteTargetView(parsetree, rt_entry_relation);

            /*
             * At this point product_queries contains any DO ALSO rule
             * actions. Add the rewritten query before or after those.  This
             * must match the handling the original query would have gotten
             * below, if we allowed it to be included again.
             */
            if (*parsetree).commandType == CMD_INSERT {
                product_queries = lcons(parsetree as *mut c_void, product_queries);
            } else {
                product_queries = lappend(product_queries, parsetree as *mut c_void);
            }

            /*
             * Set the "instead" flag, as if there had been an unqualified
             * INSTEAD, to prevent the original query from being included a
             * second time below.  The transformation will have rewritten any
             * RETURNING list, so we can also set "returning" to forestall
             * throwing an error below.
             */
            instead = true;
            returning = true;
            updatableview = true;
        }

        /*
         * If we got any product queries, recursively rewrite them --- but
         * first check for recursion!
         */
        if product_queries != NIL {
            let mut n: *mut ListCell;
            let mut rev: *mut rewrite_event;

            foreach!(n, rewrite_events, {
                rev = *lfirst(n) as *mut rewrite_event;
                if (*rev).relation == RelationGetRelid(rt_entry_relation) && (*rev).event == event {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!(
                            "infinite recursion detected in rules for relation \"%s\"",
                            RelationGetRelationName(rt_entry_relation)
                        )
                    );
                }
            });

            rev = palloc_object::<rewrite_event>();
            (*rev).relation = RelationGetRelid(rt_entry_relation);
            (*rev).event = event;
            rewrite_events = lappend(rewrite_events, rev as *mut c_void);

            foreach!(n, product_queries, {
                let pt: *mut Query = *lfirst(n) as *mut Query;
                let newstuff: *mut List;

                /*
                 * For an updatable view, pt might be the rewritten version of
                 * the original query, in which case we pass on orig_rt_length
                 * to finish processing any VALUES RTE it contained.
                 *
                 * Otherwise, we have a product query created by fireRules().
                 * Any VALUES RTEs from the original query have been fully
                 * processed, and must be skipped when we recurse.
                 */
                newstuff = RewriteQuery(
                    pt,
                    rewrite_events,
                    if pt == parsetree {
                        orig_rt_length
                    } else {
                        product_orig_rt_length
                    },
                    num_ctes_processed,
                );
                rewritten = list_concat(rewritten, newstuff);
            });

            #[allow(unused_assignments)] /* the C pops rewrite_events and never reads it again */
            {
                rewrite_events = list_delete_last(rewrite_events);
            }
        }

        /*
         * If there is an INSTEAD, and the original query has a RETURNING, we
         * have to have found a RETURNING in the rule(s), else fail. (Because
         * DefineQueryRewrite only allows RETURNING in unconditional INSTEAD
         * rules, there's no need to worry whether the substituted RETURNING
         * will actually be executed --- it must be.)
         */
        if (instead || !qual_product.is_null())
            && !(*parsetree).returningList.is_null()
            && !returning
        {
            match event {
                CMD_INSERT => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot perform INSERT RETURNING on relation \"%s\"",
                            RelationGetRelationName(rt_entry_relation)
                        ),
                        errhint!(
                            "You need an unconditional ON INSERT DO INSTEAD rule with a RETURNING clause."
                        )
                    );
                }
                CMD_UPDATE => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot perform UPDATE RETURNING on relation \"%s\"",
                            RelationGetRelationName(rt_entry_relation)
                        ),
                        errhint!(
                            "You need an unconditional ON UPDATE DO INSTEAD rule with a RETURNING clause."
                        )
                    );
                }
                CMD_DELETE => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot perform DELETE RETURNING on relation \"%s\"",
                            RelationGetRelationName(rt_entry_relation)
                        ),
                        errhint!(
                            "You need an unconditional ON DELETE DO INSTEAD rule with a RETURNING clause."
                        )
                    );
                }
                _ => {
                    elog!(ERROR, "unrecognized commandType: %d", event as c_int);
                }
            }
        }

        /*
         * Updatable views are supported by ON CONFLICT, so don't prevent that
         * case from proceeding
         */
        if !(*parsetree).onConflict.is_null()
            && (product_queries != NIL || hasUpdate)
            && !updatableview
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "INSERT with ON CONFLICT clause cannot be used with table that has INSERT or UPDATE rules"
                )
            );
        }

        table_close(rt_entry_relation, NoLock as LOCKMODE);
    }

    /*
     * For INSERTs, the original query is done first; for UPDATE/DELETE, it is
     * done last.  This is needed because update and delete rule actions might
     * not do anything if they are invoked after the update or delete is
     * performed. The command counter increment between the query executions
     * makes the deleted (and maybe the updated) tuples disappear so the scans
     * for them in the rule actions cannot find them.
     *
     * If we found any unqualified INSTEAD, the original query is not done at
     * all, in any form.  Otherwise, we add the modified form if qualified
     * INSTEADs were found, else the unmodified form.
     */
    if !instead {
        if (*parsetree).commandType == CMD_INSERT {
            if !qual_product.is_null() {
                rewritten = lcons(qual_product as *mut c_void, rewritten);
            } else {
                rewritten = lcons(parsetree as *mut c_void, rewritten);
            }
        } else {
            if !qual_product.is_null() {
                rewritten = lappend(rewritten, qual_product as *mut c_void);
            } else {
                rewritten = lappend(rewritten, parsetree as *mut c_void);
            }
        }
    }

    /*
     * If the original query has a CTE list, and we generated more than one
     * non-utility result query, we have to fail because we'll have copied the
     * CTE list into each result query.  That would break the expectation of
     * single evaluation of CTEs.  This could possibly be fixed by
     * restructuring so that a CTE list can be shared across multiple Query
     * and PlannableStatement nodes.
     */
    if (*parsetree).cteList != NIL {
        let mut qcount: c_int = 0;

        foreach!(lc1, rewritten, {
            let q: *mut Query = *lfirst(lc1) as *mut Query;

            if (*q).commandType != CMD_UTILITY {
                qcount += 1;
            }
        });
        if qcount > 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "WITH cannot be used in a query that is rewritten by rules into multiple queries"
                )
            );
        }
    }

    rewritten
}

/*
 * Get a table's generated columns
 *
 * If include_stored is true, both stored and virtual generated columns are
 * returned.  Otherwise, only virtual generated columns are returned.
 *
 * Returns a list of TargetEntry, one for each generated column, containing
 * the attribute numbers and generation expressions.
 */
unsafe fn get_generated_columns(rel: Relation, rt_index: c_int, include_stored: bool) -> *mut List {
    let mut gen_cols: *mut List = NIL;
    let tupdesc: TupleDesc;

    tupdesc = RelationGetDescr(rel);
    if !(*tupdesc).constr.is_null()
        && ((*(*tupdesc).constr).has_generated_virtual
            || (include_stored && (*(*tupdesc).constr).has_generated_stored))
    {
        let mut i: c_int = 0;
        while i < (*tupdesc).natts {
            let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

            if (*attr).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char
                || (include_stored && (*attr).attgenerated == ATTRIBUTE_GENERATED_STORED as c_char)
            {
                let defexpr: *mut Node;
                let te: *mut TargetEntry;

                defexpr = build_generation_expression(rel, i + 1);
                ChangeVarNodes(defexpr, 1, rt_index, 0);

                te = makeTargetEntry(
                    defexpr as *mut Expr,
                    (i + 1) as AttrNumber,
                    null_mut(),
                    false,
                );
                gen_cols = lappend(gen_cols, te as *mut c_void);
            }
            i += 1;
        }
    }

    gen_cols
}

/*
 * Expand virtual generated columns in an expression
 *
 * This is for expressions that are not part of a query, such as default
 * expressions or index predicates.  The rt_index is usually 1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn expand_generated_columns_in_expr(
    mut node: *mut Node,
    rel: Relation,
    rt_index: c_int,
) -> *mut Node {
    let tupdesc: TupleDesc = RelationGetDescr(rel);

    if !(*tupdesc).constr.is_null() && (*(*tupdesc).constr).has_generated_virtual {
        let rte: *mut RangeTblEntry;
        let vcols: *mut List;

        rte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
        /* eref needs to be set, but the actual name doesn't matter */
        (*rte).eref = makeAlias(RelationGetRelationName(rel), NIL);
        (*rte).rtekind = RTE_RELATION;
        (*rte).relid = RelationGetRelid(rel);

        vcols = get_generated_columns(rel, rt_index, false);

        if !vcols.is_null() {
            /*
             * Passing NULL for outer_hasSubLinks is safe because generation
             * expressions cannot contain SubLinks, so the replacement cannot
             * introduce any.
             */
            node = ReplaceVarsFromTargetList(
                node,
                rt_index,
                0,
                rte,
                vcols,
                0,
                REPLACEVARS_CHANGE_VARNO,
                rt_index,
                null_mut(),
            );
        }
    }

    node
}

/*
 * Build the generation expression for a generated column.
 *
 * Error out if there is no generation expression found for the given column.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_generation_expression(rel: Relation, attrno: c_int) -> *mut Node {
    pg_func!(build_generation_expression);
    let rd_att: TupleDesc = RelationGetDescr(rel);
    let att_tup: Form_pg_attribute = TupleDescAttr(rd_att, attrno - 1);
    let mut defexpr: *mut Node;
    let attcollid: Oid;

    Assert!(
        !(*rd_att).constr.is_null()
            && ((*(*rd_att).constr).has_generated_virtual
                || (*(*rd_att).constr).has_generated_stored)
    );
    Assert!(
        (*att_tup).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char
            || (*att_tup).attgenerated == ATTRIBUTE_GENERATED_STORED as c_char
    );

    defexpr = build_column_default(rel, attrno);
    if defexpr.is_null() {
        elog!(
            ERROR,
            "no generation expression found for column number %d of table \"%s\"",
            attrno,
            RelationGetRelationName(rel)
        );
    }

    /*
     * If the column definition has a collation and it is different from the
     * collation of the generation expression, put a COLLATE clause around the
     * expression.
     */
    attcollid = (*att_tup).attcollation;
    if attcollid != 0 && attcollid != exprCollation(defexpr) {
        let ce: *mut CollateExpr = makeNode::<CollateExpr>(T_CollateExpr);

        (*ce).arg = defexpr as *mut Expr;
        (*ce).collOid = attcollid;
        (*ce).location = -1;

        defexpr = ce as *mut Node;
    }

    defexpr
}

/*
 * QueryRewrite -
 *	  Primary entry point to the query rewriter.
 *	  Rewrite one query via query rewrite system, possibly returning 0
 *	  or many queries.
 *
 * NOTE: the parsetree must either have come straight from the parser,
 * or have been scanned by AcquireRewriteLocks to acquire suitable locks.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QueryRewrite(parsetree: *mut Query) -> *mut List {
    let input_query_id: int64 = (*parsetree).queryId;
    let querylist: *mut List;
    let mut results: *mut List;
    let mut l: *mut ListCell;
    let origCmdType: CmdType;
    let mut foundOriginalQuery: bool;
    let mut lastInstead: *mut Query;

    /*
     * This function is only applied to top-level original queries
     */
    Assert!((*parsetree).querySource == QSRC_ORIGINAL);
    Assert!((*parsetree).canSetTag);

    /*
     * Step 1
     *
     * Apply all non-SELECT rules possibly getting 0 or many queries
     */
    querylist = RewriteQuery(parsetree, NIL, 0, 0);

    /*
     * Step 2
     *
     * Apply all the RIR rules on each query
     *
     * This is also a handy place to mark each query with the original queryId
     */
    results = NIL;
    foreach!(l, querylist, {
        let mut query: *mut Query = *lfirst(l) as *mut Query;

        query = fireRIRrules(query, NIL);

        (*query).queryId = input_query_id;

        results = lappend(results, query as *mut c_void);
    });

    /*
     * Step 3
     *
     * Determine which, if any, of the resulting queries is supposed to set
     * the command-result tag; and update the canSetTag fields accordingly.
     *
     * If the original query is still in the list, it sets the command tag.
     * Otherwise, the last INSTEAD query of the same kind as the original is
     * allowed to set the tag.  (Note these rules can leave us with no query
     * setting the tag.  The tcop code has to cope with this by setting up a
     * default tag based on the original un-rewritten query.)
     *
     * The Asserts verify that at most one query in the result list is marked
     * canSetTag.  If we aren't checking asserts, we can fall out of the loop
     * as soon as we find the original query.
     */
    origCmdType = (*parsetree).commandType;
    foundOriginalQuery = false;
    lastInstead = null_mut();

    foreach!(l, results, {
        let query: *mut Query = *lfirst(l) as *mut Query;

        if (*query).querySource == QSRC_ORIGINAL {
            Assert!((*query).canSetTag);
            Assert!(!foundOriginalQuery);
            foundOriginalQuery = true;
            /* #ifndef USE_ASSERT_CHECKING */
            if !ASSERT_CHECKING {
                break;
            }
        } else {
            Assert!(!(*query).canSetTag);
            if (*query).commandType == origCmdType
                && ((*query).querySource == QSRC_INSTEAD_RULE
                    || (*query).querySource == QSRC_QUAL_INSTEAD_RULE)
            {
                lastInstead = query;
            }
        }
    });

    if !foundOriginalQuery && !lastInstead.is_null() {
        (*lastInstead).canSetTag = true;
    }

    results
}
