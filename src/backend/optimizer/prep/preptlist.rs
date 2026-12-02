/*-------------------------------------------------------------------------
 *
 * preptlist.rs
 *	  Routines to preprocess the parse tree target list
 *
 * For an INSERT, the targetlist must contain an entry for each attribute of
 * the target relation in the correct order.
 *
 * For an UPDATE, the targetlist just contains the expressions for the new
 * column values.
 *
 * For UPDATE and DELETE queries, the targetlist must also contain "junk"
 * tlist entries needed to allow the executor to identify the rows to be
 * updated or deleted; for example, the ctid of a heap row.  (The planner
 * adds these; they're not in what we receive from the parser/rewriter.)
 *
 * For all query types, there can be additional junk tlist entries, such as
 * sort keys, Vars needed for a RETURNING list, and row ID information needed
 * for SELECT FOR UPDATE locking and/or EvalPlanQual checking.
 *
 * The query rewrite phase also does preprocessing of the targetlist (see
 * rewriteTargetListIU).  The division of labor between here and there is
 * partially historical, but it's not entirely arbitrary.  The stuff done
 * here is closely connected to physical access to tables, whereas the
 * rewriter's work is more concerned with SQL semantics.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/prep/preptlist.rs
 *
 * Ported from preptlist.c.
 *
 * Port notes.
 *
 * The C's forward declaration of expand_insert_targetlist has no
 * counterpart.  Resnos are AttrNumber (int16); where the C assigns an int
 * to one, the port writes the truncating conversion, and the C's
 * `nextresno++` on an AttrNumber is a wrapping add.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(preprocess_targetlist(_));
pg_check_decl!(extract_update_targetlist_colnos(_));
pg_check_decl!(get_plan_rowmark(_, _));

/*
 * preprocess_targetlist
 *	  Driver for preprocessing the parse tree targetlist.
 *
 * The preprocessed targetlist is returned in root->processed_tlist.
 * Also, if this is an UPDATE, we return a list of target column numbers
 * in root->update_colnos.  (Resnos in processed_tlist will be consecutive,
 * so do not look at that to find out which columns are targets!)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn preprocess_targetlist(root: *mut PlannerInfo) {
    pg_func!(preprocess_targetlist);
    let parse: *mut Query = (*root).parse;
    let result_relation: c_int = (*parse).resultRelation;
    let range_table: *mut List = (*parse).rtable;
    let command_type: CmdType = (*parse).commandType;
    let mut target_rte: *mut RangeTblEntry = null_mut();
    let mut target_relation: Relation = null_mut();
    let mut tlist: *mut List;
    let mut lc: *mut ListCell;

    /*
     * If there is a result relation, open it so we can look for missing
     * columns and so on.  We assume that previous code already acquired at
     * least AccessShareLock on the relation, so we need no lock here.
     */
    if result_relation != 0 {
        target_rte = rt_fetch(result_relation, range_table);

        /*
         * Sanity check: it'd better be a real relation not, say, a subquery.
         * Else parser or rewriter messed up.
         */
        if (*target_rte).rtekind != RTE_RELATION {
            elog!(ERROR, "result relation must be a regular relation");
        }

        target_relation = table_open((*target_rte).relid, NoLock as LOCKMODE);
    } else {
        Assert!(command_type == CMD_SELECT);
    }

    /*
     * In an INSERT, the executor expects the targetlist to match the exact
     * order of the target table's attributes, including entries for
     * attributes not mentioned in the source query.
     *
     * In an UPDATE, we don't rearrange the tlist order, but we need to make a
     * separate list of the target attribute numbers, in tlist order, and then
     * renumber the processed_tlist entries to be consecutive.
     */
    tlist = (*parse).targetList;
    if command_type == CMD_INSERT {
        tlist = expand_insert_targetlist(root, tlist, target_relation);
    } else if command_type == CMD_UPDATE {
        (*root).update_colnos = extract_update_targetlist_colnos(tlist);
    }

    /*
     * For non-inherited UPDATE/DELETE/MERGE, register any junk column(s)
     * needed to allow the executor to identify the rows to be updated or
     * deleted.  In the inheritance case, we do nothing now, leaving this to
     * be dealt with when expand_inherited_rtentry() makes the leaf target
     * relations.  (But there might not be any leaf target relations, in which
     * case we must do this in distribute_row_identity_vars().)
     */
    if (command_type == CMD_UPDATE || command_type == CMD_DELETE || command_type == CMD_MERGE)
        && !(*target_rte).inh
    {
        /* row-identity logic expects to add stuff to processed_tlist */
        (*root).processed_tlist = tlist;
        add_row_identity_columns(root, result_relation as Index, target_rte, target_relation);
        tlist = (*root).processed_tlist;
    }

    /*
     * For MERGE we also need to handle the target list for each INSERT and
     * UPDATE action separately.  In addition, we examine the qual of each
     * action and add any Vars there (other than those of the target rel) to
     * the subplan targetlist.
     */
    if command_type == CMD_MERGE {
        let mut l: *mut ListCell;
        let mut vars: *mut List;

        /*
         * For MERGE, handle targetlist of each MergeAction separately. Give
         * the same treatment to MergeAction->targetList as we would have
         * given to a regular INSERT.  For UPDATE, collect the column numbers
         * being modified.
         */
        foreach!(l, (*parse).mergeActionList, {
            let action: *mut MergeAction = *lfirst(l) as *mut MergeAction;
            let mut l2: *mut ListCell;

            if (*action).commandType == CMD_INSERT {
                (*action).targetList =
                    expand_insert_targetlist(root, (*action).targetList, target_relation);
            } else if (*action).commandType == CMD_UPDATE {
                (*action).updateColnos = extract_update_targetlist_colnos((*action).targetList);
            }

            /*
             * Add resjunk entries for any Vars and PlaceHolderVars used in
             * each action's targetlist and WHEN condition that belong to
             * relations other than the target.  We don't expect to see any
             * aggregates or window functions here.
             */
            vars = pull_var_clause(
                list_concat_copy((*action).qual as *mut List, (*action).targetList) as *mut Node,
                PVC_INCLUDE_PLACEHOLDERS as c_int,
            );
            foreach!(l2, vars, {
                let var: *mut Var = *lfirst(l2) as *mut Var;
                let tle: *mut TargetEntry;

                if IsA(var, T_Var) && (*var).varno == result_relation {
                    continue; /* don't need it */
                }

                if !tlist_member(var as *mut Expr, tlist).is_null() {
                    continue; /* already got it */
                }

                tle = makeTargetEntry(
                    var as *mut Expr,
                    (list_length(tlist) + 1) as AttrNumber,
                    null_mut(),
                    true,
                );
                tlist = lappend(tlist, tle as *mut c_void);
            });
            list_free(vars);
        });

        /*
         * Add resjunk entries for any Vars and PlaceHolderVars used in the
         * join condition that belong to relations other than the target.  We
         * don't expect to see any aggregates or window functions here.
         */
        vars = pull_var_clause(
            (*parse).mergeJoinCondition,
            PVC_INCLUDE_PLACEHOLDERS as c_int,
        );
        foreach!(l, vars, {
            let var: *mut Var = *lfirst(l) as *mut Var;
            let tle: *mut TargetEntry;

            if IsA(var, T_Var) && (*var).varno == result_relation {
                continue; /* don't need it */
            }

            if !tlist_member(var as *mut Expr, tlist).is_null() {
                continue; /* already got it */
            }

            tle = makeTargetEntry(
                var as *mut Expr,
                (list_length(tlist) + 1) as AttrNumber,
                null_mut(),
                true,
            );
            tlist = lappend(tlist, tle as *mut c_void);
        });
    }

    /*
     * Add necessary junk columns for rowmarked rels.  These values are needed
     * for locking of rels selected FOR UPDATE/SHARE, and to do EvalPlanQual
     * rechecking.  See comments for PlanRowMark in plannodes.h.  If you
     * change this stanza, see also expand_inherited_rtentry(), which has to
     * be able to add on junk columns equivalent to these.
     *
     * (Someday it might be useful to fold these resjunk columns into the
     * row-identity-column management used for UPDATE/DELETE.  Today is not
     * that day, however.  One notable issue is that it seems important that
     * the whole-row Vars made here use the real table rowtype, not RECORD, so
     * that conversion to/from child relations' rowtypes will happen.  Also,
     * since these entries don't potentially bloat with more and more child
     * relations, there's not really much need for column sharing.)
     */
    foreach!(lc, (*root).rowMarks, {
        let rc: *mut PlanRowMark = *lfirst(lc) as *mut PlanRowMark;
        let mut var: *mut Var;
        let mut resname: [c_char; 32] = [0; 32]; /* uninitialized in the C */
        let mut tle: *mut TargetEntry;

        /* child rels use the same junk attrs as their parents */
        if (*rc).rti != (*rc).prti {
            continue;
        }

        if ((*rc).allMarkTypes & !(1 << ROW_MARK_COPY as c_int)) != 0 {
            /* Need to fetch TID */
            var = makeVar(
                (*rc).rti as c_int,
                SelfItemPointerAttributeNumber as AttrNumber,
                TIDOID as Oid,
                -1,
                InvalidOid,
                0,
            );
            snprintf!(
                resname.as_mut_ptr(),
                size_of::<[c_char; 32]>(),
                "ctid%u",
                (*rc).rowmarkId
            );
            tle = makeTargetEntry(
                var as *mut Expr,
                (list_length(tlist) + 1) as AttrNumber,
                pstrdup(resname.as_ptr()),
                true,
            );
            tlist = lappend(tlist, tle as *mut c_void);
        }
        if ((*rc).allMarkTypes & (1 << ROW_MARK_COPY as c_int)) != 0 {
            /* Need the whole row as a junk var */
            var = makeWholeRowVar(
                rt_fetch((*rc).rti as c_int, range_table),
                (*rc).rti as c_int,
                0,
                false,
            );
            snprintf!(
                resname.as_mut_ptr(),
                size_of::<[c_char; 32]>(),
                "wholerow%u",
                (*rc).rowmarkId
            );
            tle = makeTargetEntry(
                var as *mut Expr,
                (list_length(tlist) + 1) as AttrNumber,
                pstrdup(resname.as_ptr()),
                true,
            );
            tlist = lappend(tlist, tle as *mut c_void);
        }

        /* If parent of inheritance tree, always fetch the tableoid too. */
        if (*rc).isParent {
            var = makeVar(
                (*rc).rti as c_int,
                TableOidAttributeNumber as AttrNumber,
                OIDOID as Oid,
                -1,
                InvalidOid,
                0,
            );
            snprintf!(
                resname.as_mut_ptr(),
                size_of::<[c_char; 32]>(),
                "tableoid%u",
                (*rc).rowmarkId
            );
            tle = makeTargetEntry(
                var as *mut Expr,
                (list_length(tlist) + 1) as AttrNumber,
                pstrdup(resname.as_ptr()),
                true,
            );
            tlist = lappend(tlist, tle as *mut c_void);
        }
    });

    /*
     * If the query has a RETURNING list, add resjunk entries for any Vars
     * used in RETURNING that belong to other relations.  We need to do this
     * to make these Vars available for the RETURNING calculation.  Vars that
     * belong to the result rel don't need to be added, because they will be
     * made to refer to the actual heap tuple.
     */
    if !(*parse).returningList.is_null() && list_length((*parse).rtable) > 1 {
        let vars: *mut List;
        let mut l: *mut ListCell;

        vars = pull_var_clause(
            (*parse).returningList as *mut Node,
            (PVC_RECURSE_AGGREGATES | PVC_RECURSE_WINDOWFUNCS | PVC_INCLUDE_PLACEHOLDERS) as c_int,
        );
        foreach!(l, vars, {
            let var: *mut Var = *lfirst(l) as *mut Var;
            let tle: *mut TargetEntry;

            if IsA(var, T_Var) && (*var).varno == result_relation {
                continue; /* don't need it */
            }

            if !tlist_member(var as *mut Expr, tlist).is_null() {
                continue; /* already got it */
            }

            tle = makeTargetEntry(
                var as *mut Expr,
                (list_length(tlist) + 1) as AttrNumber,
                null_mut(),
                true,
            );

            tlist = lappend(tlist, tle as *mut c_void);
        });
        list_free(vars);
    }

    (*root).processed_tlist = tlist;

    if !target_relation.is_null() {
        table_close(target_relation, NoLock as LOCKMODE);
    }
}

/*
 * extract_update_targetlist_colnos
 * 		Extract a list of the target-table column numbers that
 * 		an UPDATE's targetlist wants to assign to, then renumber.
 *
 * The convention in the parser and rewriter is that the resnos in an
 * UPDATE's non-resjunk TLE entries are the target column numbers
 * to assign to.  Here, we extract that info into a separate list, and
 * then convert the tlist to the sequential-numbering convention that's
 * used by all other query types.
 *
 * This is also applied to the tlist associated with INSERT ... ON CONFLICT
 * ... UPDATE, although not till much later in planning.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extract_update_targetlist_colnos(tlist: *mut List) -> *mut List {
    let mut update_colnos: *mut List = NIL;
    let mut nextresno: AttrNumber = 1;
    let mut lc: *mut ListCell;

    foreach!(lc, tlist, {
        let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;

        if !(*tle).resjunk {
            update_colnos = lappend_int(update_colnos, (*tle).resno as c_int);
        }
        (*tle).resno = nextresno;
        nextresno = nextresno.wrapping_add(1);
    });
    update_colnos
}

/*****************************************************************************
 *
 *		TARGETLIST EXPANSION
 *
 *****************************************************************************/

/*
 * expand_insert_targetlist
 *	  Given a target list as generated by the parser and a result relation,
 *	  add targetlist entries for any missing attributes, and ensure the
 *	  non-junk attributes appear in proper field order.
 *
 * Once upon a time we also did more or less this with UPDATE targetlists,
 * but now this code is only applied to INSERT targetlists.
 */
unsafe fn expand_insert_targetlist(
    root: *mut PlannerInfo,
    tlist: *mut List,
    rel: Relation,
) -> *mut List {
    pg_func!(expand_insert_targetlist);
    let mut new_tlist: *mut List = NIL;
    let mut tlist_item: *mut ListCell;
    let mut attrno: c_int;
    let numattrs: c_int;

    tlist_item = list_head(tlist);

    /*
     * The rewriter should have already ensured that the TLEs are in correct
     * order; but we have to insert TLEs for any missing attributes.
     *
     * Scan the tuple description in the relation's relcache entry to make
     * sure we have all the user attributes in the right order.
     */
    numattrs = RelationGetNumberOfAttributes(rel) as c_int;

    attrno = 1;
    while attrno <= numattrs {
        let att_tup: Form_pg_attribute = TupleDescAttr((*rel).rd_att, attrno - 1);
        let mut new_tle: *mut TargetEntry = null_mut();

        if !tlist_item.is_null() {
            let old_tle: *mut TargetEntry = *lfirst(tlist_item) as *mut TargetEntry;

            if !(*old_tle).resjunk && (*old_tle).resno as c_int == attrno {
                new_tle = old_tle;
                tlist_item = lnext(tlist, tlist_item);
            }
        }

        if new_tle.is_null() {
            /*
             * Didn't find a matching tlist entry, so make one.
             *
             * INSERTs should insert NULL in this case.  (We assume the
             * rewriter would have inserted any available non-NULL default
             * value.)  Also, normally we must apply any domain constraints
             * that might exist --- this is to catch domain NOT NULL.
             *
             * When generating a NULL constant for a dropped column, we label
             * it INT4 (any other guaranteed-to-exist datatype would do as
             * well). We can't label it with the dropped column's datatype
             * since that might not exist anymore.  It does not really matter
             * what we claim the type is, since NULL is NULL --- its
             * representation is datatype-independent.  This could perhaps
             * confuse code comparing the finished plan to the target
             * relation, however.
             *
             * Another exception is that if the column is generated, the value
             * we produce here will be ignored, and we don't want to risk
             * throwing an error.  So in that case we *don't* want to apply
             * domain constraints, so we must produce a NULL of the base type.
             * Again, code comparing the finished plan to the target relation
             * must account for this.
             */
            let mut new_expr: *mut Node;

            if (*att_tup).attisdropped {
                /* Insert NULL for dropped column */
                new_expr = makeConst(
                    INT4OID as Oid,
                    -1,
                    InvalidOid,
                    size_of::<int32>() as c_int,
                    0 as Datum,
                    true, /* isnull */
                    true, /* byval */
                ) as *mut Node;
            } else if (*att_tup).attgenerated != 0 {
                /* Generated column, insert a NULL of the base type */
                let mut baseTypeId: Oid = (*att_tup).atttypid;
                let mut baseTypeMod: int32 = (*att_tup).atttypmod;

                baseTypeId = getBaseTypeAndTypmod(baseTypeId, &raw mut baseTypeMod);
                new_expr = makeConst(
                    baseTypeId,
                    baseTypeMod,
                    (*att_tup).attcollation,
                    (*att_tup).attlen as c_int,
                    0 as Datum,
                    true, /* isnull */
                    (*att_tup).attbyval,
                ) as *mut Node;
            } else {
                /* Normal column, insert a NULL of the column datatype */
                new_expr = coerce_null_to_domain(
                    (*att_tup).atttypid,
                    (*att_tup).atttypmod,
                    (*att_tup).attcollation,
                    (*att_tup).attlen as c_int,
                    (*att_tup).attbyval,
                );
                /* Must run expression preprocessing on any non-const nodes */
                if !IsA(new_expr, T_Const) {
                    new_expr = eval_const_expressions(root, new_expr);
                }
            }

            new_tle = makeTargetEntry(
                new_expr as *mut Expr,
                attrno as AttrNumber,
                pstrdup(NameStr(&raw const (*att_tup).attname)),
                false,
            );
        }

        new_tlist = lappend(new_tlist, new_tle as *mut c_void);
        attrno += 1;
    }

    /*
     * The remaining tlist entries should be resjunk; append them all to the
     * end of the new tlist, making sure they have resnos higher than the last
     * real attribute.  (Note: although the rewriter already did such
     * renumbering, we have to do it again here in case we added NULL entries
     * above.)
     */
    while !tlist_item.is_null() {
        let mut old_tle: *mut TargetEntry = *lfirst(tlist_item) as *mut TargetEntry;

        if !(*old_tle).resjunk {
            elog!(ERROR, "targetlist is not sorted correctly");
        }
        /* Get the resno right, but don't copy unnecessarily */
        if (*old_tle).resno as c_int != attrno {
            old_tle = flatCopyTargetEntry(old_tle);
            (*old_tle).resno = attrno as AttrNumber;
        }
        new_tlist = lappend(new_tlist, old_tle as *mut c_void);
        attrno += 1;
        tlist_item = lnext(tlist, tlist_item);
    }

    new_tlist
}

/*
 * Locate PlanRowMark for given RT index, or return NULL if none
 *
 * This probably ought to be elsewhere, but there's no very good place
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_plan_rowmark(rowmarks: *mut List, rtindex: Index) -> *mut PlanRowMark {
    let mut l: *mut ListCell;

    foreach!(l, rowmarks, {
        let rc: *mut PlanRowMark = *lfirst(l) as *mut PlanRowMark;

        if (*rc).rti == rtindex {
            return rc;
        }
    });
    null_mut()
}
