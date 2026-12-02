/*-------------------------------------------------------------------------
 *
 * appendinfo.rs
 *	  Routines for mapping between append parent(s) and children
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/appendinfo.rs
 *
 * Ported from appendinfo.c.
 *
 * Port notes.
 *
 * adjust_appendrel_attrs_mutator is passed to expression_tree_mutator
 * through a C function pointer, so it has the C ABI.
 *
 * A Var's varno is an int while AppendRelInfo's relids are Index (unsigned
 * int).  The C compares them in unsigned int and converts on assignment;
 * the port writes those conversions out.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(make_append_rel_info(_, _, _, _));
pg_check_decl!(adjust_appendrel_attrs(_, _, _, _));
pg_check_decl!(adjust_appendrel_attrs_multilevel(_, _, _, _));
pg_check_decl!(adjust_child_relids(_, _, _));
pg_check_decl!(adjust_child_relids_multilevel(_, _, _, _));
pg_check_decl!(adjust_inherited_attnums(_, _));
pg_check_decl!(adjust_inherited_attnums_multilevel(_, _, _, _));
pg_check_decl!(get_translated_update_targetlist(_, _, _, _));
pg_check_decl!(find_appinfos_by_relids(_, _, _));
pg_check_decl!(add_row_identity_var(_, _, _, _));
pg_check_decl!(add_row_identity_columns(_, _, _, _));
pg_check_decl!(distribute_row_identity_vars(_));

#[repr(C)]
struct adjust_appendrel_attrs_context {
    root: *mut PlannerInfo,
    nappinfos: c_int,
    appinfos: *mut *mut AppendRelInfo,
}

/* sizes and offsets of the context struct, as the C compiler lays it out */
const _: () = {
    assert!(size_of::<adjust_appendrel_attrs_context>() == 24);
    assert!(offset_of!(adjust_appendrel_attrs_context, root) == 0);
    assert!(offset_of!(adjust_appendrel_attrs_context, nappinfos) == 8);
    assert!(offset_of!(adjust_appendrel_attrs_context, appinfos) == 16);
};

/*
 * make_append_rel_info
 *	  Build an AppendRelInfo for the parent-child pair
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_append_rel_info(
    parentrel: Relation,
    childrel: Relation,
    parentRTindex: Index,
    childRTindex: Index,
) -> *mut AppendRelInfo {
    let appinfo: *mut AppendRelInfo = makeNode::<AppendRelInfo>(T_AppendRelInfo);

    (*appinfo).parent_relid = parentRTindex;
    (*appinfo).child_relid = childRTindex;
    (*appinfo).parent_reltype = (*(*parentrel).rd_rel).reltype;
    (*appinfo).child_reltype = (*(*childrel).rd_rel).reltype;
    make_inh_translation_list(parentrel, childrel, childRTindex, appinfo);
    (*appinfo).parent_reloid = RelationGetRelid(parentrel);

    appinfo
}

/*
 * make_inh_translation_list
 *	  Build the list of translations from parent Vars to child Vars for
 *	  an inheritance child, as well as a reverse-translation array.
 *
 * The reverse-translation array has an entry for each child relation
 * column, which is either the 1-based index of the corresponding parent
 * column, or 0 if there's no match (that happens for dropped child columns,
 * as well as child columns beyond those of the parent, which are allowed in
 * traditional inheritance though not partitioning).
 *
 * For paranoia's sake, we match type/collation as well as attribute name.
 */
unsafe fn make_inh_translation_list(
    oldrelation: Relation,
    newrelation: Relation,
    newvarno: Index,
    appinfo: *mut AppendRelInfo,
) {
    pg_func!(make_inh_translation_list);
    let mut vars: *mut List = NIL;
    let pcolnos: *mut AttrNumber;
    let old_tupdesc: TupleDesc = RelationGetDescr(oldrelation);
    let new_tupdesc: TupleDesc = RelationGetDescr(newrelation);
    let new_relid: Oid = RelationGetRelid(newrelation);
    let oldnatts: c_int = (*old_tupdesc).natts;
    let newnatts: c_int = (*new_tupdesc).natts;
    let mut old_attno: c_int;
    let mut new_attno: c_int = 0;

    /* Initialize reverse-translation array with all entries zero */
    (*appinfo).num_child_cols = newnatts;
    pcolnos = palloc0((newnatts as Size).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
    (*appinfo).parent_colnos = pcolnos;

    old_attno = 0;
    while old_attno < oldnatts {
        let mut att: Form_pg_attribute;
        let attname: *mut c_char;
        let atttypid: Oid;
        let atttypmod: int32;
        let attcollation: Oid;

        att = TupleDescAttr(old_tupdesc, old_attno);
        if (*att).attisdropped {
            /* Just put NULL into this list entry */
            vars = lappend(vars, null_mut());
            old_attno += 1;
            continue;
        }
        attname = NameStr(&raw const (*att).attname);
        atttypid = (*att).atttypid;
        atttypmod = (*att).atttypmod;
        attcollation = (*att).attcollation;

        /*
         * When we are generating the "translation list" for the parent table
         * of an inheritance set, no need to search for matches.
         */
        if oldrelation == newrelation {
            vars = lappend(
                vars,
                makeVar(
                    newvarno as c_int,
                    (old_attno + 1) as AttrNumber,
                    atttypid,
                    atttypmod,
                    attcollation,
                    0,
                ) as *mut c_void,
            );
            *pcolnos.offset(old_attno as isize) = (old_attno + 1) as AttrNumber;
            old_attno += 1;
            continue;
        }

        /*
         * Otherwise we have to search for the matching column by name.
         * There's no guarantee it'll have the same column position, because
         * of cases like ALTER TABLE ADD COLUMN and multiple inheritance.
         * However, in simple cases, the relative order of columns is mostly
         * the same in both relations, so try the column of newrelation that
         * follows immediately after the one that we just found, and if that
         * fails, let syscache handle it.
         */
        if new_attno >= newnatts
            || {
                att = TupleDescAttr(new_tupdesc, new_attno);
                (*att).attisdropped
            }
            || strcmp(attname, NameStr(&raw const (*att).attname)) != 0
        {
            let newtup: HeapTuple;

            newtup = SearchSysCacheAttName(new_relid, attname);
            if !HeapTupleIsValid(newtup) {
                elog!(
                    ERROR,
                    "could not find inherited attribute \"%s\" of relation \"%s\"",
                    attname,
                    RelationGetRelationName(newrelation)
                );
            }
            new_attno = (*(GETSTRUCT(newtup) as Form_pg_attribute)).attnum as c_int - 1;
            Assert!(new_attno >= 0 && new_attno < newnatts);
            ReleaseSysCache(newtup);

            att = TupleDescAttr(new_tupdesc, new_attno);
        }

        /* Found it, check type and collation match */
        if atttypid != (*att).atttypid || atttypmod != (*att).atttypmod {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                errmsg!(
                    "attribute \"%s\" of relation \"%s\" does not match parent's type",
                    attname,
                    RelationGetRelationName(newrelation)
                )
            );
        }
        if attcollation != (*att).attcollation {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_COLUMN_DEFINITION),
                errmsg!(
                    "attribute \"%s\" of relation \"%s\" does not match parent's collation",
                    attname,
                    RelationGetRelationName(newrelation)
                )
            );
        }

        vars = lappend(
            vars,
            makeVar(
                newvarno as c_int,
                (new_attno + 1) as AttrNumber,
                atttypid,
                atttypmod,
                attcollation,
                0,
            ) as *mut c_void,
        );
        *pcolnos.offset(new_attno as isize) = (old_attno + 1) as AttrNumber;
        new_attno += 1;
        old_attno += 1;
    }

    (*appinfo).translated_vars = vars;
}

/*
 * adjust_appendrel_attrs
 *	  Copy the specified query or expression and translate Vars referring to a
 *	  parent rel to refer to the corresponding child rel instead.  We also
 *	  update rtindexes appearing outside Vars, such as resultRelation and
 *	  jointree relids.
 *
 * Note: this is only applied after conversion of sublinks to subplans,
 * so we don't need to cope with recursion into sub-queries.
 *
 * Note: this is not hugely different from what pullup_replace_vars() does;
 * maybe we should try to fold the two routines together.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjust_appendrel_attrs(
    root: *mut PlannerInfo,
    node: *mut Node,
    nappinfos: c_int,
    appinfos: *mut *mut AppendRelInfo,
) -> *mut Node {
    /* uninitialized in the C */
    let mut context: adjust_appendrel_attrs_context = core::mem::zeroed();

    context.root = root;
    context.nappinfos = nappinfos;
    context.appinfos = appinfos;

    /* If there's nothing to adjust, don't call this function. */
    Assert!(nappinfos >= 1 && !appinfos.is_null());

    /* Should never be translating a Query tree. */
    Assert!(node.is_null() || !IsA(node, T_Query));

    adjust_appendrel_attrs_mutator(node, &raw mut context)
}

unsafe extern "C" fn adjust_appendrel_attrs_mutator(
    node: *mut Node,
    context: *mut adjust_appendrel_attrs_context,
) -> *mut Node {
    pg_func!(adjust_appendrel_attrs_mutator);
    let appinfos: *mut *mut AppendRelInfo = (*context).appinfos;
    let nappinfos: c_int = (*context).nappinfos;
    let mut cnt: c_int;

    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let mut var: *mut Var = copyObject(node) as *mut Var;
        let mut appinfo: *mut AppendRelInfo = null_mut();

        if (*var).varlevelsup != 0 {
            return var as *mut Node; /* no changes needed */
        }

        /*
         * You might think we need to adjust var->varnullingrels, but that
         * shouldn't need any changes.  It will contain outer-join relids,
         * while the transformation we are making affects only baserels.
         * Below, we just merge var->varnullingrels into the translated Var.
         * (We must merge not just copy: the child Var could have some
         * nullingrel bits set already, and we mustn't drop those.)
         *
         * If var->varnullingrels isn't empty, and the translation wouldn't be
         * a Var, we have to fail.  One could imagine wrapping the translated
         * expression in a PlaceHolderVar, but that won't work because this is
         * typically used after freezing placeholders.  Fortunately, the case
         * appears unreachable at the moment.  We can see nonempty
         * var->varnullingrels here, but only in cases involving partitionwise
         * joining, and in such cases the translations will always be Vars.
         * (Non-Var translations occur only for appendrels made by flattening
         * UNION ALL subqueries.)  Should we need to make this work in future,
         * a possible fix is to mandate that prepjointree.c create PHVs for
         * all non-Var outputs of such subqueries, and then we could look up
         * the pre-existing PHV here.  Or perhaps just wrap the translations
         * that way to begin with?
         *
         * If var->varreturningtype is not VAR_RETURNING_DEFAULT, then that
         * also needs to be copied to the translated Var.  That too would fail
         * if the translation wasn't a Var, but that should never happen since
         * a non-default var->varreturningtype is only used for Vars referring
         * to the result relation, which should never be a flattened UNION ALL
         * subquery.
         */

        cnt = 0;
        while cnt < nappinfos {
            if (*var).varno as Index == (**appinfos.offset(cnt as isize)).parent_relid {
                appinfo = *appinfos.offset(cnt as isize);
                break;
            }
            cnt += 1;
        }

        if !appinfo.is_null() {
            (*var).varno = (*appinfo).child_relid as c_int;
            /* it's now a generated Var, so drop any syntactic labeling */
            (*var).varnosyn = 0;
            (*var).varattnosyn = 0;
            if (*var).varattno > 0 {
                let newnode: *mut Node;

                if (*var).varattno as c_int > list_length((*appinfo).translated_vars) {
                    elog!(
                        ERROR,
                        "attribute %d of relation \"%s\" does not exist",
                        (*var).varattno as c_int,
                        get_rel_name((*appinfo).parent_reloid)
                    );
                }
                newnode = copyObject(list_nth(
                    (*appinfo).translated_vars,
                    (*var).varattno as c_int - 1,
                ) as *mut Node);
                if newnode.is_null() {
                    elog!(
                        ERROR,
                        "attribute %d of relation \"%s\" does not exist",
                        (*var).varattno as c_int,
                        get_rel_name((*appinfo).parent_reloid)
                    );
                }
                if IsA(newnode, T_Var) {
                    let newvar: *mut Var = newnode as *mut Var;

                    (*newvar).varreturningtype = (*var).varreturningtype;
                    (*newvar).varnullingrels =
                        bms_add_members((*newvar).varnullingrels, (*var).varnullingrels);
                } else {
                    if (*var).varreturningtype != VAR_RETURNING_DEFAULT {
                        elog!(ERROR, "failed to apply returningtype to a non-Var");
                    }
                    if !(*var).varnullingrels.is_null() {
                        elog!(ERROR, "failed to apply nullingrels to a non-Var");
                    }
                }
                return newnode;
            } else if (*var).varattno == 0 {
                /*
                 * Whole-row Var: if we are dealing with named rowtypes, we
                 * can use a whole-row Var for the child table plus a coercion
                 * step to convert the tuple layout to the parent's rowtype.
                 * Otherwise we have to generate a RowExpr.
                 */
                if OidIsValid((*appinfo).child_reltype) {
                    Assert!((*var).vartype == (*appinfo).parent_reltype);
                    if (*appinfo).parent_reltype != (*appinfo).child_reltype {
                        let r: *mut ConvertRowtypeExpr =
                            makeNode::<ConvertRowtypeExpr>(T_ConvertRowtypeExpr);

                        (*r).arg = var as *mut Expr;
                        (*r).resulttype = (*appinfo).parent_reltype;
                        (*r).convertformat = COERCE_IMPLICIT_CAST;
                        (*r).location = -1;
                        /* Make sure the Var node has the right type ID, too */
                        (*var).vartype = (*appinfo).child_reltype;
                        return r as *mut Node;
                    }
                } else {
                    /*
                     * Build a RowExpr containing the translated variables.
                     *
                     * In practice var->vartype will always be RECORDOID here,
                     * so we need to come up with some suitable column names.
                     * We use the parent RTE's column names.
                     *
                     * Note: we can't get here for inheritance cases, so there
                     * is no need to worry that translated_vars might contain
                     * some dummy NULLs.
                     */
                    let rowexpr: *mut RowExpr;
                    let fields: *mut List;
                    let rte: *mut RangeTblEntry;

                    /*
                     * rt_fetch's (rangetable_index)-1 is computed in unsigned
                     * int and converted to int; converting first and
                     * subtracting with wrapping, as the twin does, gives the
                     * same int.
                     */
                    rte = rt_fetch(
                        (*appinfo).parent_relid as c_int,
                        (*(*(*context).root).parse).rtable,
                    );
                    fields = copyObject((*appinfo).translated_vars);
                    rowexpr = makeNode::<RowExpr>(T_RowExpr);
                    (*rowexpr).args = fields;
                    (*rowexpr).row_typeid = (*var).vartype;
                    (*rowexpr).row_format = COERCE_IMPLICIT_CAST;
                    (*rowexpr).colnames = copyObject((*(*rte).eref).colnames);
                    (*rowexpr).location = -1;

                    if (*var).varreturningtype != VAR_RETURNING_DEFAULT {
                        elog!(ERROR, "failed to apply returningtype to a non-Var");
                    }
                    if !(*var).varnullingrels.is_null() {
                        elog!(ERROR, "failed to apply nullingrels to a non-Var");
                    }

                    return rowexpr as *mut Node;
                }
            }
            /* system attributes don't need any other translation */
        } else if (*var).varno == ROWID_VAR {
            /*
             * If it's a ROWID_VAR placeholder, see if we've reached a leaf
             * target rel, for which we can translate the Var to a specific
             * instantiation.  We should never be asked to translate to a set
             * of relids containing more than one leaf target rel, so the
             * answer will be unique.  If we're still considering non-leaf
             * inheritance levels, return the ROWID_VAR Var as-is.
             */
            let leaf_result_relids: Relids = (*(*context).root).leaf_result_relids;
            let mut leaf_relid: Index = 0;

            cnt = 0;
            while cnt < nappinfos {
                if bms_is_member(
                    (**appinfos.offset(cnt as isize)).child_relid as c_int,
                    leaf_result_relids,
                ) {
                    if leaf_relid != 0 {
                        elog!(ERROR, "cannot translate to multiple leaf relids");
                    }
                    leaf_relid = (**appinfos.offset(cnt as isize)).child_relid;
                }
                cnt += 1;
            }

            if leaf_relid != 0 {
                let ridinfo: *mut RowIdentityVarInfo = list_nth(
                    (*(*context).root).row_identity_vars,
                    (*var).varattno as c_int - 1,
                ) as *mut RowIdentityVarInfo;

                if bms_is_member(leaf_relid as c_int, (*ridinfo).rowidrels) {
                    /* Substitute the Var given in the RowIdentityVarInfo */
                    var = copyObject((*ridinfo).rowidvar);
                    /* ... but use the correct relid */
                    (*var).varno = leaf_relid as c_int;
                    /* identity vars shouldn't have nulling rels */
                    Assert!((*var).varnullingrels.is_null());
                    /* varnosyn in the RowIdentityVarInfo is probably wrong */
                    (*var).varnosyn = 0;
                    (*var).varattnosyn = 0;
                } else {
                    /*
                     * This leaf rel can't return the desired value, so
                     * substitute a NULL of the correct type.
                     */
                    return makeNullConst((*var).vartype, (*var).vartypmod, (*var).varcollid)
                        as *mut Node;
                }
            }
        }
        return var as *mut Node;
    }
    if IsA(node, T_CurrentOfExpr) {
        let cexpr: *mut CurrentOfExpr = copyObject(node) as *mut CurrentOfExpr;

        cnt = 0;
        while cnt < nappinfos {
            let appinfo: *mut AppendRelInfo = *appinfos.offset(cnt as isize);

            if (*cexpr).cvarno == (*appinfo).parent_relid {
                (*cexpr).cvarno = (*appinfo).child_relid;
                break;
            }
            cnt += 1;
        }
        return cexpr as *mut Node;
    }
    if IsA(node, T_PlaceHolderVar) {
        /* Copy the PlaceHolderVar node with correct mutation of subnodes */
        let phv: *mut PlaceHolderVar;

        phv = expression_tree_mutator(node, adjust_appendrel_attrs_mutator, context)
            as *mut PlaceHolderVar;
        /* now fix PlaceHolderVar's relid sets */
        if (*phv).phlevelsup == 0 {
            (*phv).phrels = adjust_child_relids((*phv).phrels, nappinfos, appinfos);
            /* as above, we needn't touch phnullingrels */
        }
        return phv as *mut Node;
    }
    /* Shouldn't need to handle planner auxiliary nodes here */
    Assert!(!IsA(node, T_SpecialJoinInfo));
    Assert!(!IsA(node, T_AppendRelInfo));
    Assert!(!IsA(node, T_PlaceHolderInfo));
    Assert!(!IsA(node, T_MinMaxAggInfo));

    /*
     * We have to process RestrictInfo nodes specially.  (Note: although
     * set_append_rel_pathlist will hide RestrictInfos in the parent's
     * baserestrictinfo list from us, it doesn't hide those in joininfo.)
     */
    if IsA(node, T_RestrictInfo) {
        let oldinfo: *mut RestrictInfo = node as *mut RestrictInfo;
        let newinfo: *mut RestrictInfo = makeNode::<RestrictInfo>(T_RestrictInfo);

        /* Copy all flat-copiable fields, notably including rinfo_serial */
        memcpy(
            newinfo as *mut c_void,
            oldinfo as *const c_void,
            size_of::<RestrictInfo>(),
        );

        /* Recursively fix the clause itself */
        (*newinfo).clause =
            adjust_appendrel_attrs_mutator((*oldinfo).clause as *mut Node, context) as *mut Expr;

        /* and the modified version, if an OR clause */
        (*newinfo).orclause =
            adjust_appendrel_attrs_mutator((*oldinfo).orclause as *mut Node, context) as *mut Expr;

        /* adjust relid sets too */
        (*newinfo).clause_relids = adjust_child_relids(
            (*oldinfo).clause_relids,
            (*context).nappinfos,
            (*context).appinfos,
        );
        (*newinfo).required_relids = adjust_child_relids(
            (*oldinfo).required_relids,
            (*context).nappinfos,
            (*context).appinfos,
        );
        (*newinfo).outer_relids = adjust_child_relids(
            (*oldinfo).outer_relids,
            (*context).nappinfos,
            (*context).appinfos,
        );
        (*newinfo).left_relids = adjust_child_relids(
            (*oldinfo).left_relids,
            (*context).nappinfos,
            (*context).appinfos,
        );
        (*newinfo).right_relids = adjust_child_relids(
            (*oldinfo).right_relids,
            (*context).nappinfos,
            (*context).appinfos,
        );

        /*
         * Reset cached derivative fields, since these might need to have
         * different values when considering the child relation.  Note we
         * don't reset left_ec/right_ec: each child variable is implicitly
         * equivalent to its parent, so still a member of the same EC if any.
         */
        (*newinfo).eval_cost.startup = -1 as Cost;
        (*newinfo).norm_selec = -1 as Selectivity;
        (*newinfo).outer_selec = -1 as Selectivity;
        (*newinfo).left_em = null_mut();
        (*newinfo).right_em = null_mut();
        (*newinfo).scansel_cache = NIL;
        (*newinfo).left_bucketsize = -1 as Selectivity;
        (*newinfo).right_bucketsize = -1 as Selectivity;
        (*newinfo).left_mcvfreq = -1 as Selectivity;
        (*newinfo).right_mcvfreq = -1 as Selectivity;

        return newinfo as *mut Node;
    }

    /*
     * We have to process RelAggInfo nodes specially.
     */
    if IsA(node, T_RelAggInfo) {
        let oldinfo: *mut RelAggInfo = node as *mut RelAggInfo;
        let newinfo: *mut RelAggInfo = makeNode::<RelAggInfo>(T_RelAggInfo);

        (*newinfo).target = adjust_appendrel_attrs_mutator((*oldinfo).target as *mut Node, context)
            as *mut PathTarget;

        (*newinfo).agg_input =
            adjust_appendrel_attrs_mutator((*oldinfo).agg_input as *mut Node, context)
                as *mut PathTarget;

        (*newinfo).group_clauses = (*oldinfo).group_clauses;

        (*newinfo).group_exprs =
            adjust_appendrel_attrs_mutator((*oldinfo).group_exprs as *mut Node, context)
                as *mut List;

        return newinfo as *mut Node;
    }

    /*
     * We have to process PathTarget nodes specially.
     */
    if IsA(node, T_PathTarget) {
        let oldtarget: *mut PathTarget = node as *mut PathTarget;
        let newtarget: *mut PathTarget = makeNode::<PathTarget>(T_PathTarget);

        /* Copy all flat-copiable fields */
        memcpy(
            newtarget as *mut c_void,
            oldtarget as *const c_void,
            size_of::<PathTarget>(),
        );

        (*newtarget).exprs =
            adjust_appendrel_attrs_mutator((*oldtarget).exprs as *mut Node, context) as *mut List;

        if !(*oldtarget).sortgrouprefs.is_null() {
            let nbytes: Size =
                (list_length((*oldtarget).exprs) as Size).wrapping_mul(size_of::<Index>());

            (*newtarget).sortgrouprefs = palloc(nbytes) as *mut Index;
            memcpy(
                (*newtarget).sortgrouprefs as *mut c_void,
                (*oldtarget).sortgrouprefs as *const c_void,
                nbytes,
            );
        }

        return newtarget as *mut Node;
    }

    /*
     * NOTE: we do not need to recurse into sublinks, because they should
     * already have been converted to subplans before we see them.
     */
    Assert!(!IsA(node, T_SubLink));
    Assert!(!IsA(node, T_Query));
    /* We should never see these Query substructures, either. */
    Assert!(!IsA(node, T_RangeTblRef));
    Assert!(!IsA(node, T_JoinExpr));

    expression_tree_mutator(node, adjust_appendrel_attrs_mutator, context)
}

/*
 * adjust_appendrel_attrs_multilevel
 *	  Apply Var translations from an appendrel parent down to a child.
 *
 * Replace Vars in the "node" expression that reference "parentrel" with
 * the appropriate Vars for "childrel".  childrel can be more than one
 * inheritance level removed from parentrel.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjust_appendrel_attrs_multilevel(
    root: *mut PlannerInfo,
    mut node: *mut Node,
    childrel: *mut RelOptInfo,
    parentrel: *mut RelOptInfo,
) -> *mut Node {
    pg_func!(adjust_appendrel_attrs_multilevel);
    let appinfos: *mut *mut AppendRelInfo;
    let mut nappinfos: c_int = 0;

    /* Recurse if immediate parent is not the top parent. */
    if (*childrel).parent != parentrel {
        if !(*childrel).parent.is_null() {
            node = adjust_appendrel_attrs_multilevel(root, node, (*childrel).parent, parentrel);
        } else {
            elog!(ERROR, "childrel is not a child of parentrel");
        }
    }

    /* Now translate for this child. */
    appinfos = find_appinfos_by_relids(root, (*childrel).relids, &raw mut nappinfos);

    node = adjust_appendrel_attrs(root, node, nappinfos, appinfos);

    pfree(appinfos as *mut c_void);

    node
}

/*
 * Substitute child relids for parent relids in a Relid set.  The array of
 * appinfos specifies the substitutions to be performed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjust_child_relids(
    relids: Relids,
    nappinfos: c_int,
    appinfos: *mut *mut AppendRelInfo,
) -> Relids {
    let mut result: *mut Bitmapset = null_mut();
    let mut cnt: c_int;

    cnt = 0;
    while cnt < nappinfos {
        let appinfo: *mut AppendRelInfo = *appinfos.offset(cnt as isize);

        /* Remove parent, add child */
        if bms_is_member((*appinfo).parent_relid as c_int, relids) {
            /* Make a copy if we are changing the set. */
            if result.is_null() {
                result = bms_copy(relids);
            }

            result = bms_del_member(result, (*appinfo).parent_relid as c_int);
            result = bms_add_member(result, (*appinfo).child_relid as c_int);
        }
        cnt += 1;
    }

    /* If we made any changes, return the modified copy. */
    if !result.is_null() {
        return result;
    }

    /* Otherwise, return the original set without modification. */
    relids
}

/*
 * Substitute child's relids for parent's relids in a Relid set.
 * The childrel can be multiple inheritance levels below the parent.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjust_child_relids_multilevel(
    root: *mut PlannerInfo,
    mut relids: Relids,
    childrel: *mut RelOptInfo,
    parentrel: *mut RelOptInfo,
) -> Relids {
    pg_func!(adjust_child_relids_multilevel);
    let appinfos: *mut *mut AppendRelInfo;
    let mut nappinfos: c_int = 0;

    /*
     * If the given relids set doesn't contain any of the parent relids, it
     * will remain unchanged.
     */
    if !bms_overlap(relids, (*parentrel).relids) {
        return relids;
    }

    /* Recurse if immediate parent is not the top parent. */
    if (*childrel).parent != parentrel {
        if !(*childrel).parent.is_null() {
            relids = adjust_child_relids_multilevel(root, relids, (*childrel).parent, parentrel);
        } else {
            elog!(ERROR, "childrel is not a child of parentrel");
        }
    }

    /* Now translate for this child. */
    appinfos = find_appinfos_by_relids(root, (*childrel).relids, &raw mut nappinfos);

    relids = adjust_child_relids(relids, nappinfos, appinfos);

    pfree(appinfos as *mut c_void);

    relids
}

/*
 * adjust_inherited_attnums
 *	  Translate an integer list of attribute numbers from parent to child.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjust_inherited_attnums(
    attnums: *mut List,
    context: *mut AppendRelInfo,
) -> *mut List {
    pg_func!(adjust_inherited_attnums);
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;

    /* This should only happen for an inheritance case, not UNION ALL */
    Assert!(OidIsValid((*context).parent_reloid));

    /* Look up each attribute in the AppendRelInfo's translated_vars list */
    foreach!(lc, attnums, {
        let parentattno: AttrNumber = *lfirst_int(lc) as AttrNumber;
        let childvar: *mut Var;

        /* Look up the translation of this column: it must be a Var */
        if parentattno <= 0 || parentattno as c_int > list_length((*context).translated_vars) {
            elog!(
                ERROR,
                "attribute %d of relation \"%s\" does not exist",
                parentattno as c_int,
                get_rel_name((*context).parent_reloid)
            );
        }
        childvar = list_nth((*context).translated_vars, parentattno as c_int - 1) as *mut Var;
        if childvar.is_null() || !IsA(childvar, T_Var) {
            elog!(
                ERROR,
                "attribute %d of relation \"%s\" does not exist",
                parentattno as c_int,
                get_rel_name((*context).parent_reloid)
            );
        }

        result = lappend_int(result, (*childvar).varattno as c_int);
    });
    result
}

/*
 * adjust_inherited_attnums_multilevel
 *	  As above, but traverse multiple inheritance levels as needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjust_inherited_attnums_multilevel(
    root: *mut PlannerInfo,
    mut attnums: *mut List,
    child_relid: Index,
    top_parent_relid: Index,
) -> *mut List {
    pg_func!(adjust_inherited_attnums_multilevel);
    let appinfo: *mut AppendRelInfo = *(*root).append_rel_array.add(child_relid as usize);

    if appinfo.is_null() {
        /* the C passes the Index child_relid to %d */
        elog!(
            ERROR,
            "child rel %d not found in append_rel_array",
            child_relid as c_int
        );
    }

    /* Recurse if immediate parent is not the top parent. */
    if (*appinfo).parent_relid != top_parent_relid {
        attnums = adjust_inherited_attnums_multilevel(
            root,
            attnums,
            (*appinfo).parent_relid,
            top_parent_relid,
        );
    }

    /* Now translate for this child */
    adjust_inherited_attnums(attnums, appinfo)
}

/*
 * get_translated_update_targetlist
 *	  Get the processed_tlist of an UPDATE query, translated as needed to
 *	  match a child target relation.
 *
 * Optionally also return the list of target column numbers translated
 * to this target relation.  (The resnos in processed_tlist MUST NOT be
 * relied on for this purpose.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_translated_update_targetlist(
    root: *mut PlannerInfo,
    relid: Index,
    processed_tlist: *mut *mut List,
    update_colnos: *mut *mut List,
) {
    /* This is pretty meaningless for commands other than UPDATE. */
    Assert!((*(*root).parse).commandType == CMD_UPDATE);
    if relid == (*(*root).parse).resultRelation as Index {
        /*
         * Non-inheritance case, so it's easy.  The caller might be expecting
         * a tree it can scribble on, though, so copy.
         */
        *processed_tlist = copyObject((*root).processed_tlist);
        if !update_colnos.is_null() {
            *update_colnos = copyObject((*root).update_colnos);
        }
    } else {
        Assert!(bms_is_member(relid as c_int, (*root).all_result_relids));
        *processed_tlist = adjust_appendrel_attrs_multilevel(
            root,
            (*root).processed_tlist as *mut Node,
            find_base_rel(root, relid as c_int),
            find_base_rel(root, (*(*root).parse).resultRelation),
        ) as *mut List;
        if !update_colnos.is_null() {
            *update_colnos = adjust_inherited_attnums_multilevel(
                root,
                (*root).update_colnos,
                relid,
                (*(*root).parse).resultRelation as Index,
            );
        }
    }
}

/*
 * find_appinfos_by_relids
 * 		Find AppendRelInfo structures for base relations listed in relids.
 *
 * The relids argument is typically a join relation's relids, which can
 * include outer-join RT indexes in addition to baserels.  We silently
 * ignore the outer joins.
 *
 * The AppendRelInfos are returned in an array, which can be pfree'd by the
 * caller. *nappinfos is set to the number of entries in the array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_appinfos_by_relids(
    root: *mut PlannerInfo,
    relids: Relids,
    nappinfos: *mut c_int,
) -> *mut *mut AppendRelInfo {
    pg_func!(find_appinfos_by_relids);
    let appinfos: *mut *mut AppendRelInfo;
    let mut cnt: c_int = 0;
    let mut i: c_int;

    /* Allocate an array that's certainly big enough */
    appinfos = palloc_array::<*mut AppendRelInfo>(bms_num_members(relids) as Size);

    i = -1;
    loop {
        i = bms_next_member(relids, i);
        if i < 0 {
            break;
        }
        let appinfo: *mut AppendRelInfo = *(*root).append_rel_array.offset(i as isize);

        if appinfo.is_null() {
            /* Probably i is an OJ index, but let's check */
            if find_base_rel_ignore_join(root, i).is_null() {
                continue;
            }
            /* It's a base rel, but we lack an append_rel_array entry */
            elog!(ERROR, "child rel %d not found in append_rel_array", i);
        }

        *appinfos.offset(cnt as isize) = appinfo;
        cnt += 1;
    }
    *nappinfos = cnt;
    appinfos
}

/*****************************************************************************
 *
 *		ROW-IDENTITY VARIABLE MANAGEMENT
 *
 * This code lacks a good home, perhaps.  We choose to keep it here because
 * adjust_appendrel_attrs_mutator() is its principal co-conspirator.  That
 * function does most of what is needed to expand ROWID_VAR Vars into the
 * right things.
 *
 *****************************************************************************/

/*
 * add_row_identity_var
 *	  Register a row-identity column to be used in UPDATE/DELETE/MERGE.
 *
 * The Var must be equal(), aside from varno, to any other row-identity
 * column with the same rowid_name.  Thus, for example, "wholerow"
 * row identities had better use vartype == RECORDOID.
 *
 * rtindex is currently redundant with rowid_var->varno, but we specify
 * it as a separate parameter in case this is ever generalized to support
 * non-Var expressions.  (We could reasonably handle expressions over
 * Vars of the specified rtindex, but for now that seems unnecessary.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_row_identity_var(
    root: *mut PlannerInfo,
    orig_var: *mut Var,
    rtindex: Index,
    rowid_name: *const c_char,
) {
    pg_func!(add_row_identity_var);
    let tle: *mut TargetEntry;
    let rowid_var: *mut Var;
    let mut ridinfo: *mut RowIdentityVarInfo;
    let mut lc: *mut ListCell;

    /* For now, the argument must be just a Var of the given rtindex */
    Assert!(IsA(orig_var, T_Var));
    Assert!((*orig_var).varno as Index == rtindex);
    Assert!((*orig_var).varlevelsup == 0);
    Assert!((*orig_var).varnullingrels.is_null());

    /*
     * If we're doing non-inherited UPDATE/DELETE/MERGE, there's little need
     * for ROWID_VAR shenanigans.  Just shove the presented Var into the
     * processed_tlist, and we're done.
     */
    if rtindex == (*(*root).parse).resultRelation as Index {
        tle = makeTargetEntry(
            orig_var as *mut Expr,
            (list_length((*root).processed_tlist) + 1) as AttrNumber,
            pstrdup(rowid_name),
            true,
        );
        (*root).processed_tlist = lappend((*root).processed_tlist, tle as *mut c_void);
        return;
    }

    /*
     * Otherwise, rtindex should reference a leaf target relation that's being
     * added to the query during expand_inherited_rtentry().
     */
    Assert!(bms_is_member(rtindex as c_int, (*root).leaf_result_relids));
    Assert!(!(*(*root).append_rel_array.add(rtindex as usize)).is_null());

    /*
     * We have to find a matching RowIdentityVarInfo, or make one if there is
     * none.  To allow using equal() to match the vars, change the varno to
     * ROWID_VAR, leaving all else alone.
     */
    rowid_var = copyObject(orig_var);
    /* This could eventually become ChangeVarNodes() */
    (*rowid_var).varno = ROWID_VAR;

    /* Look for an existing row-id column of the same name */
    foreach!(lc, (*root).row_identity_vars, {
        ridinfo = *lfirst(lc) as *mut RowIdentityVarInfo;
        if strcmp(rowid_name, (*ridinfo).rowidname) != 0 {
            continue;
        }
        if equal(
            rowid_var as *const c_void,
            (*ridinfo).rowidvar as *const c_void,
        ) {
            /* Found a match; we need only record that rtindex needs it too */
            (*ridinfo).rowidrels = bms_add_member((*ridinfo).rowidrels, rtindex as c_int);
            return;
        } else {
            /* Ooops, can't handle this */
            elog!(
                ERROR,
                "conflicting uses of row-identity name \"%s\"",
                rowid_name
            );
        }
    });

    /* No request yet, so add a new RowIdentityVarInfo */
    ridinfo = makeNode::<RowIdentityVarInfo>(T_RowIdentityVarInfo);
    (*ridinfo).rowidvar = copyObject(rowid_var);
    /* for the moment, estimate width using just the datatype info */
    (*ridinfo).rowidwidth = get_typavgwidth(
        exprType(rowid_var as *mut Node),
        exprTypmod(rowid_var as *mut Node),
    );
    (*ridinfo).rowidname = pstrdup(rowid_name);
    (*ridinfo).rowidrels = bms_make_singleton(rtindex as c_int);

    (*root).row_identity_vars = lappend((*root).row_identity_vars, ridinfo as *mut c_void);

    /* Change rowid_var into a reference to this row_identity_vars entry */
    (*rowid_var).varattno = list_length((*root).row_identity_vars) as AttrNumber;

    /* Push the ROWID_VAR reference variable into processed_tlist */
    tle = makeTargetEntry(
        rowid_var as *mut Expr,
        (list_length((*root).processed_tlist) + 1) as AttrNumber,
        pstrdup(rowid_name),
        true,
    );
    (*root).processed_tlist = lappend((*root).processed_tlist, tle as *mut c_void);
}

/*
 * add_row_identity_columns
 *
 * This function adds the row identity columns needed by the core code.
 * FDWs might call add_row_identity_var() for themselves to add nonstandard
 * columns.  (Duplicate requests are fine.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_row_identity_columns(
    root: *mut PlannerInfo,
    rtindex: Index,
    target_rte: *mut RangeTblEntry,
    target_relation: Relation,
) {
    let commandType: CmdType = (*(*root).parse).commandType;
    let relkind: c_char = (*(*target_relation).rd_rel).relkind;
    let var: *mut Var;

    Assert!(commandType == CMD_UPDATE || commandType == CMD_DELETE || commandType == CMD_MERGE);

    if relkind == RELKIND_RELATION as c_char
        || relkind == RELKIND_MATVIEW as c_char
        || relkind == RELKIND_PARTITIONED_TABLE as c_char
    {
        /*
         * Emit CTID so that executor can find the row to merge, update or
         * delete.
         */
        var = makeVar(
            rtindex as c_int,
            SelfItemPointerAttributeNumber as AttrNumber,
            TIDOID as Oid,
            -1,
            InvalidOid,
            0,
        );
        add_row_identity_var(root, var, rtindex, c"ctid".as_ptr());
    } else if relkind == RELKIND_FOREIGN_TABLE as c_char {
        /*
         * Let the foreign table's FDW add whatever junk TLEs it wants.
         */
        let fdwroutine: *mut FdwRoutine;

        fdwroutine = GetFdwRoutineForRelation(target_relation, false);

        if (*fdwroutine).AddForeignUpdateTargets.is_some() {
            (*fdwroutine).AddForeignUpdateTargets.unwrap_unchecked()(
                root,
                rtindex,
                target_rte,
                target_relation,
            );
        }

        /*
         * For UPDATE, we need to make the FDW fetch unchanged columns by
         * asking it to fetch a whole-row Var.  That's because the top-level
         * targetlist only contains entries for changed columns, but
         * ExecUpdate will need to build the complete new tuple.  (Actually,
         * we only really need this in UPDATEs that are not pushed to the
         * remote side, but it's hard to tell if that will be the case at the
         * point when this function is called.)
         *
         * We will also need the whole row if there are any row triggers, so
         * that the executor will have the "old" row to pass to the trigger.
         * Alas, this misses system columns.
         */
        if commandType == CMD_UPDATE
            || (!(*target_relation).trigdesc.is_null()
                && ((*(*target_relation).trigdesc).trig_delete_after_row
                    || (*(*target_relation).trigdesc).trig_delete_before_row))
        {
            var = makeVar(
                rtindex as c_int,
                InvalidAttrNumber as AttrNumber,
                RECORDOID as Oid,
                -1,
                InvalidOid,
                0,
            );
            add_row_identity_var(root, var, rtindex, c"wholerow".as_ptr());
        }
    }
}

/*
 * distribute_row_identity_vars
 *
 * After we have finished identifying all the row identity columns
 * needed by an inherited UPDATE/DELETE/MERGE query, make sure that
 * these columns will be generated by all the target relations.
 *
 * This is more or less like what build_base_rel_tlists() does,
 * except that it would not understand what to do with ROWID_VAR Vars.
 * Since that function runs before inheritance relations are expanded,
 * it will never see any such Vars anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn distribute_row_identity_vars(root: *mut PlannerInfo) {
    let parse: *mut Query = (*root).parse;
    let result_relation: c_int = (*parse).resultRelation;
    let target_rte: *mut RangeTblEntry;
    let target_rel: *mut RelOptInfo;
    let mut lc: *mut ListCell;

    /*
     * There's nothing to do if this isn't an inherited UPDATE/DELETE/MERGE.
     */
    if (*parse).commandType != CMD_UPDATE
        && (*parse).commandType != CMD_DELETE
        && (*parse).commandType != CMD_MERGE
    {
        Assert!((*root).row_identity_vars == NIL);
        return;
    }
    target_rte = rt_fetch(result_relation, (*parse).rtable);
    if !(*target_rte).inh {
        Assert!((*root).row_identity_vars == NIL);
        return;
    }

    /*
     * Ordinarily, we expect that leaf result relation(s) will have added some
     * ROWID_VAR Vars to the query.  However, it's possible that constraint
     * exclusion suppressed every leaf relation.  The executor will get upset
     * if the plan has no row identity columns at all, even though it will
     * certainly process no rows.  Handle this edge case by re-opening the top
     * result relation and adding the row identity columns it would have used,
     * as preprocess_targetlist() would have done if it weren't marked "inh".
     * Then re-run build_base_rel_tlists() to ensure that the added columns
     * get propagated to the relation's reltarget.  (This is a bit ugly, but
     * it seems better to confine the ugliness and extra cycles to this
     * unusual corner case.)
     */
    if (*root).row_identity_vars == NIL {
        let target_relation: Relation;

        target_relation = table_open((*target_rte).relid, NoLock as LOCKMODE);
        add_row_identity_columns(root, result_relation as Index, target_rte, target_relation);
        table_close(target_relation, NoLock as LOCKMODE);
        build_base_rel_tlists(root, (*root).processed_tlist);
        /* There are no ROWID_VAR Vars in this case, so we're done. */
        return;
    }

    /*
     * Dig through the processed_tlist to find the ROWID_VAR reference Vars,
     * and forcibly copy them into the reltarget list of the topmost target
     * relation.  That's sufficient because they'll be copied to the
     * individual leaf target rels (with appropriate translation) later,
     * during appendrel expansion --- see set_append_rel_size().
     */
    target_rel = find_base_rel(root, result_relation);

    foreach!(lc, (*root).processed_tlist, {
        let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;
        let var: *mut Var = (*tle).expr as *mut Var;

        if !var.is_null() && IsA(var, T_Var) && (*var).varno == ROWID_VAR {
            (*(*target_rel).reltarget).exprs = lappend(
                (*(*target_rel).reltarget).exprs,
                copyObject(var) as *mut c_void,
            );
            /* reltarget cost and width will be computed later */
        }
    });
}
