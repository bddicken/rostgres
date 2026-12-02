/*-------------------------------------------------------------------------
 *
 * createplan.rs
 *	  Routines to create the desired plan for processing a query.
 *	  Planning is complete, we just need to convert the selected
 *	  Path into a Plan.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/plan/createplan.rs
 *
 * Ported from createplan.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, strcmp};
use pg_sys::*;

pg_check_decl!(create_plan(_, _));
pg_check_decl!(change_plan_targetlist(_, _, _));
pg_check_decl!(make_foreignscan(_, _, _, _, _, _, _, _));
pg_check_decl!(make_sort_from_sortclauses(_, _));
pg_check_decl!(materialize_finished_plan(_));
pg_check_decl!(make_agg(_, _, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(make_limit(_, _, _, _, _, _, _, _));
pg_check_decl!(is_projection_capable_path(_));
pg_check_decl!(is_projection_capable_plan(_));

/*
 * Flag bits that can appear in the flags argument of create_plan_recurse().
 * These can be OR-ed together.
 *
 * CP_EXACT_TLIST specifies that the generated plan node must return exactly
 * the tlist specified by the path's pathtarget (this overrides both
 * CP_SMALL_TLIST and CP_LABEL_TLIST, if those are set).  Otherwise, the
 * plan node is allowed to return just the Vars and PlaceHolderVars needed
 * to evaluate the pathtarget.
 *
 * CP_SMALL_TLIST specifies that a narrower tlist is preferred.  This is
 * passed down by parent nodes such as Sort and Hash, which will have to
 * store the returned tuples.
 *
 * CP_LABEL_TLIST specifies that the plan node must return columns matching
 * any sortgrouprefs specified in its pathtarget, with appropriate
 * ressortgroupref labels.  This is passed down by parent nodes such as Sort
 * and Group, which need these values to be available in their inputs.
 *
 * CP_IGNORE_TLIST specifies that the caller plans to replace the targetlist,
 * and therefore it doesn't matter a bit what target list gets generated.
 */
const CP_EXACT_TLIST: c_int = 0x0001; /* Plan must return specified tlist */
const CP_SMALL_TLIST: c_int = 0x0002; /* Prefer narrower tlists */
const CP_LABEL_TLIST: c_int = 0x0004; /* tlist must contain sortgrouprefs */
const CP_IGNORE_TLIST: c_int = 0x0008; /* caller will replace tlist */

/*
 * create_plan
 *	  Creates the access plan for a query by recursively processing the
 *	  desired tree of pathnodes, starting at the node 'best_path'.  For
 *	  every pathnode found, we create a corresponding plan node containing
 *	  appropriate id, target list, and qualification information.
 *
 *	  The tlists and quals in the plan tree are still in planner format,
 *	  ie, Vars still correspond to the parser's numbering.  This will be
 *	  fixed later by setrefs.c.
 *
 *	  best_path is the best access path
 *
 *	  Returns a Plan tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn create_plan(root: *mut PlannerInfo, best_path: *mut Path) -> *mut Plan {
    pg_func!(create_plan);
    let plan: *mut Plan;

    /* plan_params should not be in use in current query level */
    Assert!((*root).plan_params.is_null());

    /* Initialize this module's workspace in PlannerInfo */
    (*root).curOuterRels = null_mut();
    (*root).curOuterParams = NIL;

    /* Recursively process the path tree, demanding the correct tlist result */
    plan = create_plan_recurse(root, best_path, CP_EXACT_TLIST);

    /*
     * Make sure the topmost plan node's targetlist exposes the original
     * column names and other decorative info.  Targetlists generated within
     * the planner don't bother with that stuff, but we must have it on the
     * top-level tlist seen at execution time.  However, ModifyTable plan
     * nodes don't have a tlist matching the querytree targetlist.
     */
    if !IsA(plan, T_ModifyTable) {
        apply_tlist_labeling((*plan).targetlist, (*root).processed_tlist);
    }

    /*
     * Attach any initPlans created in this query level to the topmost plan
     * node.  (In principle the initplans could go in any plan node at or
     * above where they're referenced, but there seems no reason to put them
     * any lower than the topmost node for the query level.  Also, see
     * comments for SS_finalize_plan before you try to change this.)
     */
    SS_attach_initplans(root, plan);

    /* Check we successfully assigned all NestLoopParams to plan nodes */
    if !(*root).curOuterParams.is_null() {
        elog!(ERROR, "failed to assign all NestLoopParams to plan nodes");
    }

    /*
     * Reset plan_params to ensure param IDs used for nestloop params are not
     * re-used later
     */
    (*root).plan_params = NIL;

    plan
}

/*
 * create_plan_recurse
 *	  Recursive guts of create_plan().
 */
unsafe fn create_plan_recurse(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    flags: c_int,
) -> *mut Plan {
    pg_func!(create_plan_recurse);
    let plan: *mut Plan;

    /* Guard against stack overflow due to overly complex plans */
    check_stack_depth();

    match (*best_path).pathtype {
        T_SeqScan
        | T_SampleScan
        | T_IndexScan
        | T_IndexOnlyScan
        | T_BitmapHeapScan
        | T_TidScan
        | T_TidRangeScan
        | T_SubqueryScan
        | T_FunctionScan
        | T_TableFuncScan
        | T_ValuesScan
        | T_CteScan
        | T_WorkTableScan
        | T_NamedTuplestoreScan
        | T_ForeignScan
        | T_CustomScan => {
            plan = create_scan_plan(root, best_path, flags);
        }
        T_HashJoin | T_MergeJoin | T_NestLoop => {
            plan = create_join_plan(root, best_path as *mut JoinPath);
        }
        T_Append => {
            plan = create_append_plan(root, best_path as *mut AppendPath, flags);
        }
        T_MergeAppend => {
            plan = create_merge_append_plan(root, best_path as *mut MergeAppendPath, flags);
        }
        T_Result => {
            if IsA(best_path, T_ProjectionPath) {
                plan = create_projection_plan(root, best_path as *mut ProjectionPath, flags);
            } else if IsA(best_path, T_MinMaxAggPath) {
                plan = create_minmaxagg_plan(root, best_path as *mut MinMaxAggPath) as *mut Plan;
            } else if IsA(best_path, T_GroupResultPath) {
                plan =
                    create_group_result_plan(root, best_path as *mut GroupResultPath) as *mut Plan;
            } else {
                /* Simple RTE_RESULT base relation */
                Assert!(IsA(best_path, T_Path));
                plan = create_scan_plan(root, best_path, flags);
            }
        }
        T_ProjectSet => {
            plan = create_project_set_plan(root, best_path as *mut ProjectSetPath) as *mut Plan;
        }
        T_Material => {
            plan = create_material_plan(root, best_path as *mut MaterialPath, flags) as *mut Plan;
        }
        T_Memoize => {
            plan = create_memoize_plan(root, best_path as *mut MemoizePath, flags) as *mut Plan;
        }
        T_Unique => {
            plan = create_unique_plan(root, best_path as *mut UniquePath, flags) as *mut Plan;
        }
        T_Gather => {
            plan = create_gather_plan(root, best_path as *mut GatherPath) as *mut Plan;
        }
        T_Sort => {
            plan = create_sort_plan(root, best_path as *mut SortPath, flags) as *mut Plan;
        }
        T_IncrementalSort => {
            plan = create_incrementalsort_plan(root, best_path as *mut IncrementalSortPath, flags)
                as *mut Plan;
        }
        T_Group => {
            plan = create_group_plan(root, best_path as *mut GroupPath) as *mut Plan;
        }
        T_Agg => {
            if IsA(best_path, T_GroupingSetsPath) {
                plan = create_groupingsets_plan(root, best_path as *mut GroupingSetsPath);
            } else {
                Assert!(IsA(best_path, T_AggPath));
                plan = create_agg_plan(root, best_path as *mut AggPath) as *mut Plan;
            }
        }
        T_WindowAgg => {
            plan = create_windowagg_plan(root, best_path as *mut WindowAggPath) as *mut Plan;
        }
        T_SetOp => {
            plan = create_setop_plan(root, best_path as *mut SetOpPath, flags) as *mut Plan;
        }
        T_RecursiveUnion => {
            plan =
                create_recursiveunion_plan(root, best_path as *mut RecursiveUnionPath) as *mut Plan;
        }
        T_LockRows => {
            plan = create_lockrows_plan(root, best_path as *mut LockRowsPath, flags) as *mut Plan;
        }
        T_ModifyTable => {
            plan = create_modifytable_plan(root, best_path as *mut ModifyTablePath) as *mut Plan;
        }
        T_Limit => {
            plan = create_limit_plan(root, best_path as *mut LimitPath, flags) as *mut Plan;
        }
        T_GatherMerge => {
            plan = create_gather_merge_plan(root, best_path as *mut GatherMergePath) as *mut Plan;
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized node type: %d",
                (*best_path).pathtype as c_int
            );
            #[allow(unreachable_code)]
            {
                plan = null_mut(); /* keep compiler quiet */
            }
        }
    }

    plan
}

/*
 * create_scan_plan
 *	 Create a scan plan for the parent relation of 'best_path'.
 */
unsafe fn create_scan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    mut flags: c_int,
) -> *mut Plan {
    pg_func!(create_scan_plan);
    let rel: *mut RelOptInfo = (*best_path).parent;
    let mut scan_clauses: *mut List;
    let gating_clauses: *mut List;
    let mut tlist: *mut List;
    let mut plan: *mut Plan;

    /*
     * Extract the relevant restriction clauses from the parent relation. The
     * executor must apply all these restrictions during the scan, except for
     * pseudoconstants which we'll take care of below.
     *
     * If this is a plain indexscan or index-only scan, we need not consider
     * restriction clauses that are implied by the index's predicate, so use
     * indrestrictinfo not baserestrictinfo.  Note that we can't do that for
     * bitmap indexscans, since there's not necessarily a single index
     * involved; but it doesn't matter since create_bitmap_scan_plan() will be
     * able to get rid of such clauses anyway via predicate proof.
     */
    match (*best_path).pathtype {
        T_IndexScan | T_IndexOnlyScan => {
            scan_clauses =
                (*(*castNode::<IndexPath, Path>(T_IndexPath, best_path)).indexinfo).indrestrictinfo;
        }
        _ => {
            scan_clauses = (*rel).baserestrictinfo;
        }
    }

    /*
     * If this is a parameterized scan, we also need to enforce all the join
     * clauses available from the outer relation(s).
     *
     * For paranoia's sake, don't modify the stored baserestrictinfo list.
     */
    if !(*best_path).param_info.is_null() {
        scan_clauses = list_concat_copy(scan_clauses, (*(*best_path).param_info).ppi_clauses);
    }

    /*
     * Detect whether we have any pseudoconstant quals to deal with.  Then, if
     * we'll need a gating Result node, it will be able to project, so there
     * are no requirements on the child's tlist.
     *
     * If this replaces a join, it must be a foreign scan or a custom scan,
     * and the FDW or the custom scan provider would have stored in the best
     * path the list of RestrictInfo nodes to apply to the join; check against
     * that list in that case.
     */
    if IS_JOIN_REL(rel) {
        let join_clauses: *mut List;

        Assert!((*best_path).pathtype == T_ForeignScan || (*best_path).pathtype == T_CustomScan);
        if (*best_path).pathtype == T_ForeignScan {
            join_clauses = (*(best_path as *mut ForeignPath)).fdw_restrictinfo;
        } else {
            join_clauses = (*(best_path as *mut CustomPath)).custom_restrictinfo;
        }

        gating_clauses = get_gating_quals(root, join_clauses);
    } else {
        gating_clauses = get_gating_quals(root, scan_clauses);
    }
    if !gating_clauses.is_null() {
        flags = 0;
    }

    /*
     * For table scans, rather than using the relation targetlist (which is
     * only those Vars actually needed by the query), we prefer to generate a
     * tlist containing all Vars in order.  This will allow the executor to
     * optimize away projection of the table tuples, if possible.
     *
     * But if the caller is going to ignore our tlist anyway, then don't
     * bother generating one at all.  We use an exact equality test here, so
     * that this only applies when CP_IGNORE_TLIST is the only flag set.
     */
    if flags == CP_IGNORE_TLIST {
        tlist = null_mut();
    } else if use_physical_tlist(root, best_path, flags) {
        if (*best_path).pathtype == T_IndexOnlyScan {
            /* For index-only scan, the preferred tlist is the index's */
            tlist = copyObject::<List>((*(*(best_path as *mut IndexPath)).indexinfo).indextlist);

            /*
             * Transfer sortgroupref data to the replacement tlist, if
             * requested (use_physical_tlist checked that this will work).
             */
            if (flags & CP_LABEL_TLIST) != 0 {
                apply_pathtarget_labeling_to_tlist(tlist, (*best_path).pathtarget);
            }
        } else {
            tlist = build_physical_tlist(root, rel);
            if tlist.is_null() {
                /* Failed because of dropped cols, so use regular method */
                tlist = build_path_tlist(root, best_path);
            } else {
                /* As above, transfer sortgroupref data to replacement tlist */
                if (flags & CP_LABEL_TLIST) != 0 {
                    apply_pathtarget_labeling_to_tlist(tlist, (*best_path).pathtarget);
                }
            }
        }
    } else {
        tlist = build_path_tlist(root, best_path);
    }

    match (*best_path).pathtype {
        T_SeqScan => {
            plan = create_seqscan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_SampleScan => {
            plan = create_samplescan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_IndexScan => {
            plan = create_indexscan_plan(
                root,
                best_path as *mut IndexPath,
                tlist,
                scan_clauses,
                false,
            ) as *mut Plan;
        }

        T_IndexOnlyScan => {
            plan =
                create_indexscan_plan(root, best_path as *mut IndexPath, tlist, scan_clauses, true)
                    as *mut Plan;
        }

        T_BitmapHeapScan => {
            plan = create_bitmap_scan_plan(
                root,
                best_path as *mut BitmapHeapPath,
                tlist,
                scan_clauses,
            ) as *mut Plan;
        }

        T_TidScan => {
            plan = create_tidscan_plan(root, best_path as *mut TidPath, tlist, scan_clauses)
                as *mut Plan;
        }

        T_TidRangeScan => {
            plan =
                create_tidrangescan_plan(root, best_path as *mut TidRangePath, tlist, scan_clauses)
                    as *mut Plan;
        }

        T_SubqueryScan => {
            plan = create_subqueryscan_plan(
                root,
                best_path as *mut SubqueryScanPath,
                tlist,
                scan_clauses,
            ) as *mut Plan;
        }

        T_FunctionScan => {
            plan = create_functionscan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_TableFuncScan => {
            plan = create_tablefuncscan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_ValuesScan => {
            plan = create_valuesscan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_CteScan => {
            plan = create_ctescan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_NamedTuplestoreScan => {
            plan =
                create_namedtuplestorescan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_Result => {
            plan = create_resultscan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_WorkTableScan => {
            plan = create_worktablescan_plan(root, best_path, tlist, scan_clauses) as *mut Plan;
        }

        T_ForeignScan => {
            plan = create_foreignscan_plan(root, best_path as *mut ForeignPath, tlist, scan_clauses)
                as *mut Plan;
        }

        T_CustomScan => {
            plan = create_customscan_plan(root, best_path as *mut CustomPath, tlist, scan_clauses)
                as *mut Plan;
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized node type: %d",
                (*best_path).pathtype as c_int
            );
            #[allow(unreachable_code)]
            {
                plan = null_mut(); /* keep compiler quiet */
            }
        }
    }

    /*
     * If there are any pseudoconstant clauses attached to this node, insert a
     * gating Result node that evaluates the pseudoconstants as one-time
     * quals.
     */
    if !gating_clauses.is_null() {
        plan = create_gating_plan(root, best_path, plan, gating_clauses);
    }

    plan
}

/*
 * Build a target list (ie, a list of TargetEntry) for the Path's output.
 *
 * This is almost just make_tlist_from_pathtarget(), but we also have to
 * deal with replacing nestloop params.
 */
unsafe fn build_path_tlist(root: *mut PlannerInfo, path: *mut Path) -> *mut List {
    let mut tlist: *mut List = NIL;
    let sortgrouprefs: *mut Index = (*(*path).pathtarget).sortgrouprefs;
    let mut resno: c_int = 1;
    let mut v: *mut ListCell;

    foreach!(v, (*(*path).pathtarget).exprs, {
        let mut node: *mut Node = *lfirst(v) as *mut Node;
        let tle: *mut TargetEntry;

        /*
         * If it's a parameterized path, there might be lateral references in
         * the tlist, which need to be replaced with Params.  There's no need
         * to remake the TargetEntry nodes, so apply this to each list item
         * separately.
         */
        if !(*path).param_info.is_null() {
            node = replace_nestloop_params(root, node);
        }

        tle = makeTargetEntry(node as *mut Expr, resno as AttrNumber, null_mut(), false);
        if !sortgrouprefs.is_null() {
            (*tle).ressortgroupref = *sortgrouprefs.offset((resno - 1) as isize);
        }

        tlist = lappend(tlist, tle as *mut c_void);
        resno += 1;
    });
    tlist
}

/*
 * use_physical_tlist
 *		Decide whether to use a tlist matching relation structure,
 *		rather than only those Vars actually referenced.
 */
unsafe fn use_physical_tlist(root: *mut PlannerInfo, path: *mut Path, flags: c_int) -> bool {
    let rel: *mut RelOptInfo = (*path).parent;
    let mut i: c_int;
    let mut lc: *mut ListCell;

    /*
     * Forget it if either exact tlist or small tlist is demanded.
     */
    if (flags & (CP_EXACT_TLIST | CP_SMALL_TLIST)) != 0 {
        return false;
    }

    /*
     * We can do this for real relation scans, subquery scans, function scans,
     * tablefunc scans, values scans, and CTE scans (but not for, eg, joins).
     */
    if (*rel).rtekind != RTE_RELATION
        && (*rel).rtekind != RTE_SUBQUERY
        && (*rel).rtekind != RTE_FUNCTION
        && (*rel).rtekind != RTE_TABLEFUNC
        && (*rel).rtekind != RTE_VALUES
        && (*rel).rtekind != RTE_CTE
    {
        return false;
    }

    /*
     * Can't do it with inheritance cases either (mainly because Append
     * doesn't project; this test may be unnecessary now that
     * create_append_plan instructs its children to return an exact tlist).
     */
    if (*rel).reloptkind != RELOPT_BASEREL {
        return false;
    }

    /*
     * Also, don't do it to a CustomPath; the premise that we're extracting
     * columns from a simple physical tuple is unlikely to hold for those.
     * (When it does make sense, the custom path creator can set up the path's
     * pathtarget that way.)
     */
    if IsA(path, T_CustomPath) {
        return false;
    }

    /*
     * If a bitmap scan's tlist is empty, keep it as-is.  This may allow the
     * executor to skip heap page fetches, and in any case, the benefit of
     * using a physical tlist instead would be minimal.
     */
    if IsA(path, T_BitmapHeapPath) && (*(*path).pathtarget).exprs.is_null() {
        return false;
    }

    /*
     * Can't do it if any system columns or whole-row Vars are requested.
     * (This could possibly be fixed but would take some fragile assumptions
     * in setrefs.c, I think.)
     */
    i = (*rel).min_attr as c_int;
    while i <= 0 {
        if !bms_is_empty(
            *(*rel)
                .attr_needed
                .offset((i - (*rel).min_attr as c_int) as isize),
        ) {
            return false;
        }
        i += 1;
    }

    /*
     * Can't do it if the rel is required to emit any placeholder expressions,
     * either.
     */
    foreach!(lc, (*root).placeholder_list, {
        let phinfo: *mut PlaceHolderInfo = *lfirst(lc) as *mut PlaceHolderInfo;

        if bms_nonempty_difference((*phinfo).ph_needed, (*rel).relids)
            && bms_is_subset((*phinfo).ph_eval_at, (*rel).relids)
        {
            return false;
        }
    });

    /*
     * For an index-only scan, the "physical tlist" is the index's indextlist.
     * We can only return that without a projection if all the index's columns
     * are returnable.
     */
    if (*path).pathtype == T_IndexOnlyScan {
        let indexinfo: *mut IndexOptInfo = (*(path as *mut IndexPath)).indexinfo;

        i = 0;
        while i < (*indexinfo).ncolumns {
            if !*(*indexinfo).canreturn.offset(i as isize) {
                return false;
            }
            i += 1;
        }
    }

    /*
     * Also, can't do it if CP_LABEL_TLIST is specified and path is requested
     * to emit any sort/group columns that are not simple Vars.  (If they are
     * simple Vars, they should appear in the physical tlist, and
     * apply_pathtarget_labeling_to_tlist will take care of getting them
     * labeled again.)	We also have to check that no two sort/group columns
     * are the same Var, else that element of the physical tlist would need
     * conflicting ressortgroupref labels.
     */
    if (flags & CP_LABEL_TLIST) != 0 && !(*(*path).pathtarget).sortgrouprefs.is_null() {
        let mut sortgroupatts: *mut Bitmapset = null_mut();

        i = 0;
        foreach!(lc, (*(*path).pathtarget).exprs, {
            let expr: *mut Expr = *lfirst(lc) as *mut Expr;

            if *(*(*path).pathtarget).sortgrouprefs.offset(i as isize) != 0 {
                if !expr.is_null() && IsA(expr, T_Var) {
                    let mut attno: c_int = (*(expr as *mut Var)).varattno as c_int;

                    attno -= FirstLowInvalidHeapAttributeNumber;
                    if bms_is_member(attno, sortgroupatts) {
                        return false;
                    }
                    sortgroupatts = bms_add_member(sortgroupatts, attno);
                } else {
                    return false;
                }
            }
            i += 1;
        });
    }

    true
}

/*
 * get_gating_quals
 *	  See if there are pseudoconstant quals in a node's quals list
 *
 * If the node's quals list includes any pseudoconstant quals,
 * return just those quals.
 */
unsafe fn get_gating_quals(root: *mut PlannerInfo, mut quals: *mut List) -> *mut List {
    /* No need to look if we know there are no pseudoconstants */
    if !(*root).hasPseudoConstantQuals {
        return NIL;
    }

    /* Sort into desirable execution order while still in RestrictInfo form */
    quals = order_qual_clauses(root, quals);

    /* Pull out any pseudoconstant quals from the RestrictInfo list */
    extract_actual_clauses(quals, true)
}

/*
 * create_gating_plan
 *	  Deal with pseudoconstant qual clauses
 *
 * Add a gating Result node atop the already-built plan.
 */
unsafe fn create_gating_plan(
    root: *mut PlannerInfo,
    path: *mut Path,
    plan: *mut Plan,
    gating_quals: *mut List,
) -> *mut Plan {
    let gplan: *mut Result;

    Assert!(!gating_quals.is_null());

    /*
     * Since we need a Result node anyway, always return the path's requested
     * tlist; that's never a wrong choice, even if the parent node didn't ask
     * for CP_EXACT_TLIST.
     */
    gplan = make_gating_result(
        build_path_tlist(root, path),
        gating_quals as *mut Node,
        plan,
    );

    /*
     * See if we can reduce down stacked Result nodes to a single node.  This
     * is only possible when the nested Result has no subplan and no gating
     * qual.  If we do remove the nested Result, we maintain the relids and
     * result_type for EXPLAIN.
     */
    if IsA(plan, T_Result) {
        let rplan: *mut Result = plan as *mut Result;

        if (*rplan).plan.lefttree.is_null() && (*rplan).resconstantqual.is_null() {
            (*gplan).plan.lefttree = null_mut();
            (*gplan).relids = (*rplan).relids;
            (*gplan).result_type = (*rplan).result_type;
        }
    }

    /*
     * Notice that we don't change cost or size estimates when doing gating.
     * The costs of qual eval were already included in the subplan's cost.
     * Leaving the size alone amounts to assuming that the gating qual will
     * succeed, which is the conservative estimate for planning upper queries.
     * We certainly don't want to assume the output size is zero (unless the
     * gating qual is actually constant FALSE, and that case is dealt with in
     * clausesel.c).  Interpolating between the two cases is silly, because it
     * doesn't reflect what will really happen at runtime, and besides which
     * in most cases we have only a very bad idea of the probability of the
     * gating qual being true.
     */
    copy_plan_costsize(&raw mut (*gplan).plan, plan);

    /* Gating quals could be unsafe, so better use the Path's safety flag */
    (*gplan).plan.parallel_safe = (*path).parallel_safe;

    &raw mut (*gplan).plan
}

/*
 * create_join_plan
 *	  Create a join plan for 'best_path' and (recursively) plans for its
 *	  inner and outer paths.
 */
unsafe fn create_join_plan(root: *mut PlannerInfo, best_path: *mut JoinPath) -> *mut Plan {
    pg_func!(create_join_plan);
    let mut plan: *mut Plan;
    let gating_clauses: *mut List;

    match (*best_path).path.pathtype {
        T_MergeJoin => {
            plan = create_mergejoin_plan(root, best_path as *mut MergePath) as *mut Plan;
        }
        T_HashJoin => {
            plan = create_hashjoin_plan(root, best_path as *mut HashPath) as *mut Plan;
        }
        T_NestLoop => {
            plan = create_nestloop_plan(root, best_path as *mut NestPath) as *mut Plan;
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized node type: %d",
                (*best_path).path.pathtype as c_int
            );
            #[allow(unreachable_code)]
            {
                plan = null_mut(); /* keep compiler quiet */
            }
        }
    }

    /*
     * If there are any pseudoconstant clauses attached to this node, insert a
     * gating Result node that evaluates the pseudoconstants as one-time
     * quals.
     */
    gating_clauses = get_gating_quals(root, (*best_path).joinrestrictinfo);
    if !gating_clauses.is_null() {
        plan = create_gating_plan(root, best_path as *mut Path, plan, gating_clauses);
    }

    /*
     * #ifdef NOT_USED
     *
     *	/*
     *	 * * Expensive function pullups may have pulled local predicates * into
     *	 * this path node.  Put them in the qpqual of the plan node. * JMH,
     *	 * 6/15/92
     *	 */
     *	if (get_loc_restrictinfo(best_path) != NIL)
     *		set_qpqual((Plan) plan,
     *				   list_concat(get_qpqual((Plan) plan),
     *							   get_actual_clauses(get_loc_restrictinfo(best_path))));
     * #endif
     */

    plan
}

/*
 * mark_async_capable_plan
 *		Check whether the Plan node created from a Path node is async-capable,
 *		and if so, mark the Plan node as such and return true, otherwise
 *		return false.
 */
unsafe fn mark_async_capable_plan(plan: *mut Plan, path: *mut Path) -> bool {
    /* The C's "break" leaves the switch for the marking below it. */
    'switch: {
        match nodeTag(path) {
            T_SubqueryScanPath => {
                let scan_plan: *mut SubqueryScan = plan as *mut SubqueryScan;

                /*
                 * If the generated plan node includes a gating Result node,
                 * we can't execute it asynchronously.
                 */
                if IsA(plan, T_Result) {
                    return false;
                }

                /*
                 * If a SubqueryScan node atop of an async-capable plan node
                 * is deletable, consider it as async-capable.
                 */
                if trivial_subqueryscan(scan_plan)
                    && mark_async_capable_plan(
                        (*scan_plan).subplan,
                        (*(path as *mut SubqueryScanPath)).subpath,
                    )
                {
                    break 'switch;
                }
                return false;
            }
            T_ForeignPath => {
                let fdwroutine: *mut FdwRoutine = (*(*path).parent).fdwroutine;

                /*
                 * If the generated plan node includes a gating Result node,
                 * we can't execute it asynchronously.
                 */
                if IsA(plan, T_Result) {
                    return false;
                }

                Assert!(!fdwroutine.is_null());
                if (*fdwroutine).IsForeignPathAsyncCapable.is_some()
                    && (*fdwroutine).IsForeignPathAsyncCapable.unwrap_unchecked()(
                        path as *mut ForeignPath,
                    )
                {
                    break 'switch;
                }
                return false;
            }
            T_ProjectionPath => {
                /*
                 * If the generated plan node includes a Result node for the
                 * projection, we can't execute it asynchronously.
                 */
                if IsA(plan, T_Result) {
                    return false;
                }

                /*
                 * create_projection_plan() would have pulled up the subplan, so
                 * check the capability using the subpath.
                 */
                if mark_async_capable_plan(plan, (*(path as *mut ProjectionPath)).subpath) {
                    return true;
                }
                return false;
            }
            _ => {
                return false;
            }
        }
    }

    (*plan).async_capable = true;

    true
}

/*
 * create_append_plan
 *	  Create an Append plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 *
 *	  Returns a Plan node.
 */
unsafe fn create_append_plan(
    root: *mut PlannerInfo,
    best_path: *mut AppendPath,
    flags: c_int,
) -> *mut Plan {
    pg_func!(create_append_plan);
    let plan: *mut Append;
    let mut tlist: *mut List = build_path_tlist(root, &raw mut (*best_path).path);
    let orig_tlist_length: c_int = list_length(tlist);
    let mut tlist_was_changed: bool = false;
    let pathkeys: *mut List = (*best_path).path.pathkeys;
    let mut subplans: *mut List = NIL;
    let mut subpaths: *mut ListCell;
    let mut nasyncplans: c_int = 0;
    let rel: *mut RelOptInfo = (*best_path).path.parent;
    let mut nodenumsortkeys: c_int = 0;
    let mut nodeSortColIdx: *mut AttrNumber = null_mut();
    let mut nodeSortOperators: *mut Oid = null_mut();
    let mut nodeCollations: *mut Oid = null_mut();
    let mut nodeNullsFirst: *mut bool = null_mut();
    let consider_async: bool;

    /*
     * The subpaths list could be empty, if every child was proven empty by
     * constraint exclusion.  In that case generate a dummy plan that returns
     * no rows.
     *
     * Note that an AppendPath with no members is also generated in certain
     * cases where there was no appending construct at all, but we know the
     * relation is empty (see set_dummy_rel_pathlist and mark_dummy_rel).
     */
    if (*best_path).subpaths.is_null() {
        /* Generate a Result plan with constant-FALSE gating qual */
        let plan: *mut Plan;

        plan = make_one_row_result(
            tlist,
            list_make1(makeBoolConst(false, false)) as *mut Node,
            (*best_path).path.parent,
        ) as *mut Plan;

        copy_generic_path_info(plan, best_path as *mut Path);

        return plan;
    }

    /*
     * Otherwise build an Append plan.  Note that if there's just one child,
     * the Append is pretty useless; but we wait till setrefs.c to get rid of
     * it.  Doing so here doesn't work because the varno of the child scan
     * plan won't match the parent-rel Vars it'll be asked to emit.
     *
     * We don't have the actual creation of the Append node split out into a
     * separate make_xxx function.  This is because we want to run
     * prepare_sort_from_pathkeys on it before we do so on the individual
     * child plans, to make cross-checking the sort info easier.
     */
    plan = makeNode::<Append>(T_Append);
    (*plan).plan.targetlist = tlist;
    (*plan).plan.qual = NIL;
    (*plan).plan.lefttree = null_mut();
    (*plan).plan.righttree = null_mut();
    (*plan).apprelids = (*rel).relids;
    (*plan).child_append_relid_sets = (*best_path).child_append_relid_sets;

    if !pathkeys.is_null() {
        /*
         * Compute sort column info, and adjust the Append's tlist as needed.
         * Because we pass adjust_tlist_in_place = true, we may ignore the
         * function result; it must be the same plan node.  However, we then
         * need to detect whether any tlist entries were added.
         */
        prepare_sort_from_pathkeys(
            root,
            plan as *mut Plan,
            pathkeys,
            (*(*best_path).path.parent).relids,
            core::ptr::null(),
            true,
            &raw mut nodenumsortkeys,
            &raw mut nodeSortColIdx,
            &raw mut nodeSortOperators,
            &raw mut nodeCollations,
            &raw mut nodeNullsFirst,
        );
        tlist_was_changed = orig_tlist_length != list_length((*plan).plan.targetlist);
    }

    /* If appropriate, consider async append */
    consider_async = enable_async_append
        && pathkeys.is_null()
        && !(*best_path).path.parallel_safe
        && list_length((*best_path).subpaths) > 1;

    /* Build the plan for each child */
    foreach!(subpaths, (*best_path).subpaths, {
        let subpath: *mut Path = *lfirst(subpaths) as *mut Path;
        let mut subplan: *mut Plan;

        /* Must insist that all children return the same tlist */
        subplan = create_plan_recurse(root, subpath, CP_EXACT_TLIST);

        /*
         * For ordered Appends, we must insert a Sort node if subplan isn't
         * sufficiently ordered.
         */
        if !pathkeys.is_null() {
            /* uninitialized in the C */
            let mut numsortkeys: c_int = 0;
            let mut sortColIdx: *mut AttrNumber = null_mut();
            let mut sortOperators: *mut Oid = null_mut();
            let mut collations: *mut Oid = null_mut();
            let mut nullsFirst: *mut bool = null_mut();
            let mut presorted_keys: c_int = 0;

            /*
             * Compute sort column info, and adjust subplan's tlist as needed.
             * We must apply prepare_sort_from_pathkeys even to subplans that
             * don't need an explicit sort, to make sure they are returning
             * the same sort key columns the Append expects.
             */
            subplan = prepare_sort_from_pathkeys(
                root,
                subplan,
                pathkeys,
                (*(*subpath).parent).relids,
                nodeSortColIdx,
                false,
                &raw mut numsortkeys,
                &raw mut sortColIdx,
                &raw mut sortOperators,
                &raw mut collations,
                &raw mut nullsFirst,
            );

            /*
             * Check that we got the same sort key information.  We just
             * Assert that the sortops match, since those depend only on the
             * pathkeys; but it seems like a good idea to check the sort
             * column numbers explicitly, to ensure the tlists match up.
             */
            Assert!(numsortkeys == nodenumsortkeys);
            if memcmp(
                sortColIdx as *const c_void,
                nodeSortColIdx as *const c_void,
                numsortkeys as usize * size_of::<AttrNumber>(),
            ) != 0
            {
                elog!(ERROR, "Append child's targetlist doesn't match Append");
            }
            Assert!(
                memcmp(
                    sortOperators as *const c_void,
                    nodeSortOperators as *const c_void,
                    numsortkeys as usize * size_of::<Oid>(),
                ) == 0
            );
            Assert!(
                memcmp(
                    collations as *const c_void,
                    nodeCollations as *const c_void,
                    numsortkeys as usize * size_of::<Oid>(),
                ) == 0
            );
            Assert!(
                memcmp(
                    nullsFirst as *const c_void,
                    nodeNullsFirst as *const c_void,
                    numsortkeys as usize * size_of::<bool>(),
                ) == 0
            );

            /* Now, insert a Sort node if subplan isn't sufficiently ordered */
            if !pathkeys_count_contained_in(pathkeys, (*subpath).pathkeys, &raw mut presorted_keys)
            {
                let sort_plan: *mut Plan;

                /*
                 * We choose to use incremental sort if it is enabled and
                 * there are presorted keys; otherwise we use full sort.
                 */
                if enable_incremental_sort && presorted_keys > 0 {
                    sort_plan = make_incrementalsort(
                        subplan,
                        numsortkeys,
                        presorted_keys,
                        sortColIdx,
                        sortOperators,
                        collations,
                        nullsFirst,
                    ) as *mut Plan;

                    label_incrementalsort_with_costsize(
                        root,
                        sort_plan as *mut IncrementalSort,
                        pathkeys,
                        (*best_path).limit_tuples,
                    );
                } else {
                    sort_plan = make_sort(
                        subplan,
                        numsortkeys,
                        sortColIdx,
                        sortOperators,
                        collations,
                        nullsFirst,
                    ) as *mut Plan;

                    label_sort_with_costsize(
                        root,
                        sort_plan as *mut Sort,
                        (*best_path).limit_tuples,
                    );
                }

                subplan = sort_plan;
            }
        }

        /* If needed, check to see if subplan can be executed asynchronously */
        if consider_async && mark_async_capable_plan(subplan, subpath) {
            Assert!((*subplan).async_capable);
            nasyncplans += 1;
        }

        subplans = lappend(subplans, subplan as *mut c_void);
    });

    /* Set below if we find quals that we can use to run-time prune */
    (*plan).part_prune_index = -1;

    /*
     * If any quals exist, they may be useful to perform further partition
     * pruning during execution.  Gather information needed by the executor to
     * do partition pruning.
     */
    if enable_partition_pruning {
        let mut prunequal: *mut List;

        prunequal = extract_actual_clauses((*rel).baserestrictinfo, false);

        if !(*best_path).path.param_info.is_null() {
            let mut prmquals: *mut List = (*(*best_path).path.param_info).ppi_clauses;

            prmquals = extract_actual_clauses(prmquals, false);
            prmquals = replace_nestloop_params(root, prmquals as *mut Node) as *mut List;

            prunequal = list_concat(prunequal, prmquals);
        }

        if !prunequal.is_null() {
            (*plan).part_prune_index =
                make_partition_pruneinfo(root, rel, (*best_path).subpaths, prunequal);
        }
    }

    (*plan).appendplans = subplans;
    (*plan).nasyncplans = nasyncplans;
    (*plan).first_partial_plan = (*best_path).first_partial_path;

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    /*
     * If prepare_sort_from_pathkeys added sort columns, but we were told to
     * produce either the exact tlist or a narrow tlist, we should get rid of
     * the sort columns again.  We must inject a projection node to do so.
     */
    if tlist_was_changed && (flags & (CP_EXACT_TLIST | CP_SMALL_TLIST)) != 0 {
        tlist = list_copy_head((*plan).plan.targetlist, orig_tlist_length);
        inject_projection_plan(plan as *mut Plan, tlist, (*plan).plan.parallel_safe)
    } else {
        plan as *mut Plan
    }
}

/*
 * create_merge_append_plan
 *	  Create a MergeAppend plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 *
 *	  Returns a Plan node.
 */
unsafe fn create_merge_append_plan(
    root: *mut PlannerInfo,
    best_path: *mut MergeAppendPath,
    flags: c_int,
) -> *mut Plan {
    pg_func!(create_merge_append_plan);
    let node: *mut MergeAppend = makeNode::<MergeAppend>(T_MergeAppend);
    let plan: *mut Plan = &raw mut (*node).plan;
    let mut tlist: *mut List = build_path_tlist(root, &raw mut (*best_path).path);
    let orig_tlist_length: c_int = list_length(tlist);
    let tlist_was_changed: bool;
    let pathkeys: *mut List = (*best_path).path.pathkeys;
    let mut subplans: *mut List = NIL;
    let mut subpaths: *mut ListCell;
    let rel: *mut RelOptInfo = (*best_path).path.parent;

    /*
     * We don't have the actual creation of the MergeAppend node split out
     * into a separate make_xxx function.  This is because we want to run
     * prepare_sort_from_pathkeys on it before we do so on the individual
     * child plans, to make cross-checking the sort info easier.
     */
    copy_generic_path_info(plan, best_path as *mut Path);
    (*plan).targetlist = tlist;
    (*plan).qual = NIL;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).apprelids = (*rel).relids;
    (*node).child_append_relid_sets = (*best_path).child_append_relid_sets;

    /*
     * Compute sort column info, and adjust MergeAppend's tlist as needed.
     * Because we pass adjust_tlist_in_place = true, we may ignore the
     * function result; it must be the same plan node.  However, we then need
     * to detect whether any tlist entries were added.
     */
    prepare_sort_from_pathkeys(
        root,
        plan,
        pathkeys,
        (*(*best_path).path.parent).relids,
        core::ptr::null(),
        true,
        &raw mut (*node).numCols,
        &raw mut (*node).sortColIdx,
        &raw mut (*node).sortOperators,
        &raw mut (*node).collations,
        &raw mut (*node).nullsFirst,
    );
    tlist_was_changed = orig_tlist_length != list_length((*plan).targetlist);

    /*
     * Now prepare the child plans.  We must apply prepare_sort_from_pathkeys
     * even to subplans that don't need an explicit sort, to make sure they
     * are returning the same sort key columns the MergeAppend expects.
     */
    foreach!(subpaths, (*best_path).subpaths, {
        let subpath: *mut Path = *lfirst(subpaths) as *mut Path;
        let mut subplan: *mut Plan;
        /* uninitialized in the C */
        let mut numsortkeys: c_int = 0;
        let mut sortColIdx: *mut AttrNumber = null_mut();
        let mut sortOperators: *mut Oid = null_mut();
        let mut collations: *mut Oid = null_mut();
        let mut nullsFirst: *mut bool = null_mut();
        let mut presorted_keys: c_int = 0;

        /* Build the child plan */
        /* Must insist that all children return the same tlist */
        subplan = create_plan_recurse(root, subpath, CP_EXACT_TLIST);

        /* Compute sort column info, and adjust subplan's tlist as needed */
        subplan = prepare_sort_from_pathkeys(
            root,
            subplan,
            pathkeys,
            (*(*subpath).parent).relids,
            (*node).sortColIdx,
            false,
            &raw mut numsortkeys,
            &raw mut sortColIdx,
            &raw mut sortOperators,
            &raw mut collations,
            &raw mut nullsFirst,
        );

        /*
         * Check that we got the same sort key information.  We just Assert
         * that the sortops match, since those depend only on the pathkeys;
         * but it seems like a good idea to check the sort column numbers
         * explicitly, to ensure the tlists really do match up.
         */
        Assert!(numsortkeys == (*node).numCols);
        if memcmp(
            sortColIdx as *const c_void,
            (*node).sortColIdx as *const c_void,
            numsortkeys as usize * size_of::<AttrNumber>(),
        ) != 0
        {
            elog!(
                ERROR,
                "MergeAppend child's targetlist doesn't match MergeAppend"
            );
        }
        Assert!(
            memcmp(
                sortOperators as *const c_void,
                (*node).sortOperators as *const c_void,
                numsortkeys as usize * size_of::<Oid>(),
            ) == 0
        );
        Assert!(
            memcmp(
                collations as *const c_void,
                (*node).collations as *const c_void,
                numsortkeys as usize * size_of::<Oid>(),
            ) == 0
        );
        Assert!(
            memcmp(
                nullsFirst as *const c_void,
                (*node).nullsFirst as *const c_void,
                numsortkeys as usize * size_of::<bool>(),
            ) == 0
        );

        /* Now, insert a Sort node if subplan isn't sufficiently ordered */
        if !pathkeys_count_contained_in(pathkeys, (*subpath).pathkeys, &raw mut presorted_keys) {
            let sort_plan: *mut Plan;

            /*
             * We choose to use incremental sort if it is enabled and there
             * are presorted keys; otherwise we use full sort.
             */
            if enable_incremental_sort && presorted_keys > 0 {
                sort_plan = make_incrementalsort(
                    subplan,
                    numsortkeys,
                    presorted_keys,
                    sortColIdx,
                    sortOperators,
                    collations,
                    nullsFirst,
                ) as *mut Plan;

                label_incrementalsort_with_costsize(
                    root,
                    sort_plan as *mut IncrementalSort,
                    pathkeys,
                    (*best_path).limit_tuples,
                );
            } else {
                sort_plan = make_sort(
                    subplan,
                    numsortkeys,
                    sortColIdx,
                    sortOperators,
                    collations,
                    nullsFirst,
                ) as *mut Plan;

                label_sort_with_costsize(root, sort_plan as *mut Sort, (*best_path).limit_tuples);
            }

            subplan = sort_plan;
        }

        subplans = lappend(subplans, subplan as *mut c_void);
    });

    /* Set below if we find quals that we can use to run-time prune */
    (*node).part_prune_index = -1;

    /*
     * If any quals exist, they may be useful to perform further partition
     * pruning during execution.  Gather information needed by the executor to
     * do partition pruning.
     */
    if enable_partition_pruning {
        let prunequal: *mut List;

        prunequal = extract_actual_clauses((*rel).baserestrictinfo, false);

        /* We don't currently generate any parameterized MergeAppend paths */
        Assert!((*best_path).path.param_info.is_null());

        if !prunequal.is_null() {
            (*node).part_prune_index =
                make_partition_pruneinfo(root, rel, (*best_path).subpaths, prunequal);
        }
    }

    (*node).mergeplans = subplans;

    /*
     * If prepare_sort_from_pathkeys added sort columns, but we were told to
     * produce either the exact tlist or a narrow tlist, we should get rid of
     * the sort columns again.  We must inject a projection node to do so.
     */
    if tlist_was_changed && (flags & (CP_EXACT_TLIST | CP_SMALL_TLIST)) != 0 {
        tlist = list_copy_head((*plan).targetlist, orig_tlist_length);
        inject_projection_plan(plan, tlist, (*plan).parallel_safe)
    } else {
        plan
    }
}

/*
 * create_group_result_plan
 *	  Create a Result plan for 'best_path'.
 *	  This is only used for degenerate grouping cases.
 *
 *	  Returns a Plan node.
 */
unsafe fn create_group_result_plan(
    root: *mut PlannerInfo,
    best_path: *mut GroupResultPath,
) -> *mut Result {
    let plan: *mut Result;
    let tlist: *mut List;
    let quals: *mut List;

    tlist = build_path_tlist(root, &raw mut (*best_path).path);

    /* best_path->quals is just bare clauses */
    quals = order_qual_clauses(root, (*best_path).quals);

    plan = make_one_row_result(tlist, quals as *mut Node, (*best_path).path.parent);

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_project_set_plan
 *	  Create a ProjectSet plan for 'best_path'.
 *
 *	  Returns a Plan node.
 */
unsafe fn create_project_set_plan(
    root: *mut PlannerInfo,
    best_path: *mut ProjectSetPath,
) -> *mut ProjectSet {
    let plan: *mut ProjectSet;
    let subplan: *mut Plan;
    let tlist: *mut List;

    /* Since we intend to project, we don't need to constrain child tlist */
    subplan = create_plan_recurse(root, (*best_path).subpath, 0);

    tlist = build_path_tlist(root, &raw mut (*best_path).path);

    plan = make_project_set(tlist, subplan);

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_material_plan
 *	  Create a Material plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 *
 *	  Returns a Plan node.
 */
unsafe fn create_material_plan(
    root: *mut PlannerInfo,
    best_path: *mut MaterialPath,
    flags: c_int,
) -> *mut Material {
    let plan: *mut Material;
    let subplan: *mut Plan;

    /*
     * We don't want any excess columns in the materialized tuples, so request
     * a smaller tlist.  Otherwise, since Material doesn't project, tlist
     * requirements pass through.
     */
    subplan = create_plan_recurse(root, (*best_path).subpath, flags | CP_SMALL_TLIST);

    plan = make_material(subplan);

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_memoize_plan
 *	  Create a Memoize plan for 'best_path' and (recursively) plans for its
 *	  subpaths.
 *
 *	  Returns a Plan node.
 */
unsafe fn create_memoize_plan(
    root: *mut PlannerInfo,
    best_path: *mut MemoizePath,
    flags: c_int,
) -> *mut Memoize {
    let plan: *mut Memoize;
    let mut keyparamids: *mut Bitmapset;
    let subplan: *mut Plan;
    let operators: *mut Oid;
    let collations: *mut Oid;
    let param_exprs: *mut List; /* "= NIL" in the C, a dead store: assigned below before any read */
    let mut lc: *mut ListCell;
    let mut lc2: *mut ListCell;
    let nkeys: c_int;
    let mut i: c_int;

    subplan = create_plan_recurse(root, (*best_path).subpath, flags | CP_SMALL_TLIST);

    param_exprs = replace_nestloop_params(root, (*best_path).param_exprs as *mut Node) as *mut List;

    nkeys = list_length(param_exprs);
    Assert!(nkeys > 0);
    operators = palloc((nkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    collations = palloc((nkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;

    i = 0;
    forboth!(lc, param_exprs, lc2, (*best_path).hash_operators, {
        let param_expr: *mut Expr = *lfirst(lc) as *mut Expr;
        let opno: Oid = lfirst_oid(lc2);

        *operators.offset(i as isize) = opno;
        *collations.offset(i as isize) = exprCollation(param_expr as *mut Node);
        i += 1;
    });

    /*
     * A Param may be left out of the cache purge on rescan only if its value
     * is determined by the cache keys.  That holds for the nestloop Params
     * just introduced, as the inner scan's every reference to the outer rels
     * is a cache key.  It doesn't hold for an upper-level Param buried inside
     * a larger key expression, as two Param values can produce the same key
     * value while affecting the results elsewhere, say in a base qual.
     */
    keyparamids = bms_del_members(
        pull_paramids(param_exprs as *mut Expr),
        pull_paramids((*best_path).param_exprs as *mut Expr),
    );

    /*
     * A Param which is a cache key by itself is determined by the keys too,
     * but only in binary mode, as in logical mode the hash equality operator
     * may not distinguish values that affect the results differently.
     */
    if (*best_path).binary_mode {
        foreach!(lc, (*best_path).param_exprs, {
            let param: *mut Param = *lfirst(lc) as *mut Param;

            if IsA(param, T_Param) && (*param).paramkind == PARAM_EXEC {
                keyparamids = bms_add_member(keyparamids, (*param).paramid);
            }
        });
    }

    plan = make_memoize(
        subplan,
        operators,
        collations,
        param_exprs,
        (*best_path).singlerow,
        (*best_path).binary_mode,
        (*best_path).est_entries,
        keyparamids,
        (*best_path).est_calls,
        (*best_path).est_unique_keys,
        (*best_path).est_hit_ratio,
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_gather_plan
 *
 *	  Create a Gather plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_gather_plan(root: *mut PlannerInfo, best_path: *mut GatherPath) -> *mut Gather {
    let gather_plan: *mut Gather;
    let subplan: *mut Plan;
    let tlist: *mut List;

    /*
     * Push projection down to the child node.  That way, the projection work
     * is parallelized, and there can be no system columns in the result (they
     * can't travel through a tuple queue because it uses MinimalTuple
     * representation).
     */
    subplan = create_plan_recurse(root, (*best_path).subpath, CP_EXACT_TLIST);

    tlist = build_path_tlist(root, &raw mut (*best_path).path);

    gather_plan = make_gather(
        tlist,
        NIL,
        (*best_path).num_workers,
        assign_special_exec_param(root),
        (*best_path).single_copy,
        subplan,
    );

    copy_generic_path_info(&raw mut (*gather_plan).plan, &raw mut (*best_path).path);

    /* use parallel mode for parallel plans. */
    (*(*root).glob).parallelModeNeeded = true;

    gather_plan
}

/*
 * create_gather_merge_plan
 *
 *	  Create a Gather Merge plan for 'best_path' and (recursively)
 *	  plans for its subpaths.
 */
unsafe fn create_gather_merge_plan(
    root: *mut PlannerInfo,
    best_path: *mut GatherMergePath,
) -> *mut GatherMerge {
    let gm_plan: *mut GatherMerge;
    let mut subplan: *mut Plan;
    let pathkeys: *mut List = (*best_path).path.pathkeys;
    let tlist: *mut List = build_path_tlist(root, &raw mut (*best_path).path);

    /* As with Gather, project away columns in the workers. */
    subplan = create_plan_recurse(root, (*best_path).subpath, CP_EXACT_TLIST);

    /* Create a shell for a GatherMerge plan. */
    gm_plan = makeNode::<GatherMerge>(T_GatherMerge);
    (*gm_plan).plan.targetlist = tlist;
    (*gm_plan).num_workers = (*best_path).num_workers;
    copy_generic_path_info(&raw mut (*gm_plan).plan, &raw mut (*best_path).path);

    /* Assign the rescan Param. */
    (*gm_plan).rescan_param = assign_special_exec_param(root);

    /* Gather Merge is pointless with no pathkeys; use Gather instead. */
    Assert!(!pathkeys.is_null());

    /* Compute sort column info, and adjust subplan's tlist as needed */
    subplan = prepare_sort_from_pathkeys(
        root,
        subplan,
        pathkeys,
        (*(*(*best_path).subpath).parent).relids,
        (*gm_plan).sortColIdx,
        false,
        &raw mut (*gm_plan).numCols,
        &raw mut (*gm_plan).sortColIdx,
        &raw mut (*gm_plan).sortOperators,
        &raw mut (*gm_plan).collations,
        &raw mut (*gm_plan).nullsFirst,
    );

    /*
     * All gather merge paths should have already guaranteed the necessary
     * sort order.  See create_gather_merge_path.
     */
    Assert!(pathkeys_contained_in(
        pathkeys,
        (*(*best_path).subpath).pathkeys
    ));

    /* Now insert the subplan under GatherMerge. */
    (*gm_plan).plan.lefttree = subplan;

    /* use parallel mode for parallel plans. */
    (*(*root).glob).parallelModeNeeded = true;

    gm_plan
}

/*
 * create_projection_plan
 *
 *	  Create a plan tree to do a projection step and (recursively) plans
 *	  for its subpaths.  We may need a Result node for the projection,
 *	  but sometimes we can just let the subplan do the work.
 */
unsafe fn create_projection_plan(
    root: *mut PlannerInfo,
    best_path: *mut ProjectionPath,
    flags: c_int,
) -> *mut Plan {
    let plan: *mut Plan;
    let subplan: *mut Plan;
    let tlist: *mut List;
    let mut needs_result_node: bool = false;

    /*
     * Convert our subpath to a Plan and determine whether we need a Result
     * node.
     *
     * In most cases where we don't need to project, create_projection_path
     * will have set dummypp, but not always.  First, some createplan.c
     * routines change the tlists of their nodes.  (An example is that
     * create_merge_append_plan might add resjunk sort columns to a
     * MergeAppend.)  Second, create_projection_path has no way of knowing
     * what path node will be placed on top of the projection path and
     * therefore can't predict whether it will require an exact tlist. For
     * both of these reasons, we have to recheck here.
     */
    if use_physical_tlist(root, &raw mut (*best_path).path, flags) {
        /*
         * Our caller doesn't really care what tlist we return, so we don't
         * actually need to project.  However, we may still need to ensure
         * proper sortgroupref labels, if the caller cares about those.
         */
        subplan = create_plan_recurse(root, (*best_path).subpath, 0);
        tlist = (*subplan).targetlist;
        if (flags & CP_LABEL_TLIST) != 0 {
            apply_pathtarget_labeling_to_tlist(tlist, (*best_path).path.pathtarget);
        }
    } else if is_projection_capable_path((*best_path).subpath) {
        /*
         * Our caller requires that we return the exact tlist, but no separate
         * result node is needed because the subpath is projection-capable.
         * Tell create_plan_recurse that we're going to ignore the tlist it
         * produces.
         */
        subplan = create_plan_recurse(root, (*best_path).subpath, CP_IGNORE_TLIST);
        Assert!(is_projection_capable_plan(subplan));
        tlist = build_path_tlist(root, &raw mut (*best_path).path);
    } else {
        /*
         * It looks like we need a result node, unless by good fortune the
         * requested tlist is exactly the one the child wants to produce.
         */
        subplan = create_plan_recurse(root, (*best_path).subpath, 0);
        tlist = build_path_tlist(root, &raw mut (*best_path).path);
        needs_result_node = !tlist_same_exprs(tlist, (*subplan).targetlist);
    }

    /*
     * If we make a different decision about whether to include a Result node
     * than create_projection_path did, we'll have made slightly wrong cost
     * estimates; but label the plan with the cost estimates we actually used,
     * not "corrected" ones.  (XXX this could be cleaned up if we moved more
     * of the sortcolumn setup logic into Path creation, but that would add
     * expense to creating Paths we might end up not using.)
     */
    if !needs_result_node {
        /* Don't need a separate Result, just assign tlist to subplan */
        plan = subplan;
        (*plan).targetlist = tlist;

        /* Label plan with the estimated costs we actually used */
        (*plan).startup_cost = (*best_path).path.startup_cost;
        (*plan).total_cost = (*best_path).path.total_cost;
        (*plan).plan_rows = (*best_path).path.rows;
        (*plan).plan_width = (*(*best_path).path.pathtarget).width;
        (*plan).parallel_safe = (*best_path).path.parallel_safe;
        /* ... but don't change subplan's parallel_aware flag */
    } else {
        plan = make_gating_result(tlist, null_mut(), subplan) as *mut Plan;

        copy_generic_path_info(plan, best_path as *mut Path);
    }

    plan
}

/*
 * inject_projection_plan
 *	  Insert a Result node to do a projection step.
 *
 * This is used in a few places where we decide on-the-fly that we need a
 * projection step as part of the tree generated for some Path node.
 * We should try to get rid of this in favor of doing it more honestly.
 *
 * One reason it's ugly is we have to be told the right parallel_safe marking
 * to apply (since the tlist might be unsafe even if the child plan is safe).
 */
unsafe fn inject_projection_plan(
    subplan: *mut Plan,
    tlist: *mut List,
    parallel_safe: bool,
) -> *mut Plan {
    let plan: *mut Plan;

    plan = make_gating_result(tlist, null_mut(), subplan) as *mut Plan;

    /*
     * In principle, we should charge tlist eval cost plus cpu_per_tuple per
     * row for the Result node.  But the former has probably been factored in
     * already and the latter was not accounted for during Path construction,
     * so being formally correct might just make the EXPLAIN output look less
     * consistent not more so.  Hence, just copy the subplan's cost.
     */
    copy_plan_costsize(plan, subplan);
    (*plan).parallel_safe = parallel_safe;

    plan
}

/*
 * change_plan_targetlist
 *	  Externally available wrapper for inject_projection_plan.
 *
 * This is meant for use by FDW plan-generation functions, which might
 * want to adjust the tlist computed by some subplan tree.  In general,
 * a Result node is needed to compute the new tlist, but we can optimize
 * some cases.
 *
 * In most cases, tlist_parallel_safe can just be passed as the parallel_safe
 * flag of the FDW's own Path node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn change_plan_targetlist(
    mut subplan: *mut Plan,
    tlist: *mut List,
    tlist_parallel_safe: bool,
) -> *mut Plan {
    /*
     * If the top plan node can't do projections and its existing target list
     * isn't already what we need, we need to add a Result node to help it
     * along.
     */
    if !is_projection_capable_plan(subplan) && !tlist_same_exprs(tlist, (*subplan).targetlist) {
        subplan = inject_projection_plan(
            subplan,
            tlist,
            (*subplan).parallel_safe && tlist_parallel_safe,
        );
    } else {
        /* Else we can just replace the plan node's tlist */
        (*subplan).targetlist = tlist;
        (*subplan).parallel_safe &= tlist_parallel_safe;
    }
    subplan
}

/*
 * create_sort_plan
 *
 *	  Create a Sort plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_sort_plan(
    root: *mut PlannerInfo,
    best_path: *mut SortPath,
    flags: c_int,
) -> *mut Sort {
    let plan: *mut Sort;
    let subplan: *mut Plan;

    /*
     * We don't want any excess columns in the sorted tuples, so request a
     * smaller tlist.  Otherwise, since Sort doesn't project, tlist
     * requirements pass through.
     */
    subplan = create_plan_recurse(root, (*best_path).subpath, flags | CP_SMALL_TLIST);

    /*
     * make_sort_from_pathkeys indirectly calls find_ec_member_matching_expr,
     * which will ignore any child EC members that don't belong to the given
     * relids. Thus, if this sort path is based on a child relation, we must
     * pass its relids.
     */
    plan = make_sort_from_pathkeys(
        root,
        subplan,
        (*best_path).path.pathkeys,
        if IS_OTHER_REL((*(*best_path).subpath).parent) {
            (*(*best_path).path.parent).relids
        } else {
            null_mut()
        },
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_incrementalsort_plan
 *
 *	  Do the same as create_sort_plan, but create IncrementalSort plan.
 */
unsafe fn create_incrementalsort_plan(
    root: *mut PlannerInfo,
    best_path: *mut IncrementalSortPath,
    flags: c_int,
) -> *mut IncrementalSort {
    let plan: *mut IncrementalSort;
    let subplan: *mut Plan;

    /* See comments in create_sort_plan() above */
    subplan = create_plan_recurse(root, (*best_path).spath.subpath, flags | CP_SMALL_TLIST);
    plan = make_incrementalsort_from_pathkeys(
        root,
        subplan,
        (*best_path).spath.path.pathkeys,
        if IS_OTHER_REL((*(*best_path).spath.subpath).parent) {
            (*(*best_path).spath.path.parent).relids
        } else {
            null_mut()
        },
        (*best_path).nPresortedCols,
    );

    copy_generic_path_info(&raw mut (*plan).sort.plan, best_path as *mut Path);

    plan
}

/*
 * create_group_plan
 *
 *	  Create a Group plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_group_plan(root: *mut PlannerInfo, best_path: *mut GroupPath) -> *mut Group {
    let plan: *mut Group;
    let subplan: *mut Plan;
    let tlist: *mut List;
    let quals: *mut List;

    /*
     * Group can project, so no need to be terribly picky about child tlist,
     * but we do need grouping columns to be available
     */
    subplan = create_plan_recurse(root, (*best_path).subpath, CP_LABEL_TLIST);

    tlist = build_path_tlist(root, &raw mut (*best_path).path);

    quals = order_qual_clauses(root, (*best_path).qual);

    plan = make_group(
        tlist,
        quals,
        list_length((*best_path).groupClause),
        extract_grouping_cols((*best_path).groupClause, (*subplan).targetlist),
        extract_grouping_ops((*best_path).groupClause),
        extract_grouping_collations((*best_path).groupClause, (*subplan).targetlist),
        subplan,
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_unique_plan
 *
 *	  Create a Unique plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_unique_plan(
    root: *mut PlannerInfo,
    best_path: *mut UniquePath,
    flags: c_int,
) -> *mut Unique {
    let plan: *mut Unique;
    let subplan: *mut Plan;

    /*
     * Unique doesn't project, so tlist requirements pass through; moreover we
     * need grouping columns to be labeled.
     */
    subplan = create_plan_recurse(root, (*best_path).subpath, flags | CP_LABEL_TLIST);

    /*
     * make_unique_from_pathkeys calls find_ec_member_matching_expr, which
     * will ignore any child EC members that don't belong to the given relids.
     * Thus, if this unique path is based on a child relation, we must pass
     * its relids.
     */
    plan = make_unique_from_pathkeys(
        subplan,
        (*best_path).path.pathkeys,
        (*best_path).numkeys,
        if IS_OTHER_REL((*best_path).path.parent) {
            (*(*best_path).path.parent).relids
        } else {
            null_mut()
        },
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_agg_plan
 *
 *	  Create an Agg plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_agg_plan(root: *mut PlannerInfo, best_path: *mut AggPath) -> *mut Agg {
    let plan: *mut Agg;
    let subplan: *mut Plan;
    let tlist: *mut List;
    let quals: *mut List;

    /*
     * Agg can project, so no need to be terribly picky about child tlist, but
     * we do need grouping columns to be available
     */
    subplan = create_plan_recurse(root, (*best_path).subpath, CP_LABEL_TLIST);

    tlist = build_path_tlist(root, &raw mut (*best_path).path);

    quals = order_qual_clauses(root, (*best_path).qual);

    plan = make_agg(
        tlist,
        quals,
        (*best_path).aggstrategy,
        (*best_path).aggsplit,
        list_length((*best_path).groupClause),
        extract_grouping_cols((*best_path).groupClause, (*subplan).targetlist),
        extract_grouping_ops((*best_path).groupClause),
        extract_grouping_collations((*best_path).groupClause, (*subplan).targetlist),
        NIL,
        NIL,
        (*best_path).numGroups,
        (*best_path).transitionSpace as Size,
        subplan,
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * Given a groupclause for a collection of grouping sets, produce the
 * corresponding groupColIdx.
 *
 * root->grouping_map maps the tleSortGroupRef to the actual column position in
 * the input tuple. So we get the ref from the entries in the groupclause and
 * look them up there.
 */
unsafe fn remap_groupColIdx(root: *mut PlannerInfo, groupClause: *mut List) -> *mut AttrNumber {
    let grouping_map: *mut AttrNumber = (*root).grouping_map;
    let new_grpColIdx: *mut AttrNumber;
    let mut lc: *mut ListCell;
    let mut i: c_int;

    Assert!(!grouping_map.is_null());

    new_grpColIdx = palloc0_array::<AttrNumber>(list_length(groupClause) as Size);

    i = 0;
    foreach!(lc, groupClause, {
        let clause: *mut SortGroupClause = *lfirst(lc) as *mut SortGroupClause;

        *new_grpColIdx.offset(i as isize) = *grouping_map.add((*clause).tleSortGroupRef as usize);
        i += 1;
    });

    new_grpColIdx
}

/*
 * create_groupingsets_plan
 *	  Create a plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 *
 *	  What we emit is an Agg plan with some vestigial Agg and Sort nodes
 *	  hanging off the side.  The top Agg implements the last grouping set
 *	  specified in the GroupingSetsPath, and any additional grouping sets
 *	  each give rise to a subsidiary Agg and Sort node in the top Agg's
 *	  "chain" list.  These nodes don't participate in the plan directly,
 *	  but they are a convenient way to represent the required data for
 *	  the extra steps.
 *
 *	  Returns a Plan node.
 */
unsafe fn create_groupingsets_plan(
    root: *mut PlannerInfo,
    best_path: *mut GroupingSetsPath,
) -> *mut Plan {
    let plan: *mut Agg;
    let subplan: *mut Plan;
    let rollups: *mut List = (*best_path).rollups;
    let grouping_map: *mut AttrNumber;
    let mut maxref: c_int;
    let mut chain: *mut List;
    let mut lc: *mut ListCell;

    /* Shouldn't get here without grouping sets */
    Assert!(!(*(*root).parse).groupingSets.is_null());
    Assert!(!rollups.is_null());

    /*
     * Agg can project, so no need to be terribly picky about child tlist, but
     * we do need grouping columns to be available
     */
    subplan = create_plan_recurse(root, (*best_path).subpath, CP_LABEL_TLIST);

    /*
     * Compute the mapping from tleSortGroupRef to column index in the child's
     * tlist.  First, identify max SortGroupRef in groupClause, for array
     * sizing.
     */
    maxref = 0;
    foreach!(lc, (*root).processed_groupClause, {
        let gc: *mut SortGroupClause = *lfirst(lc) as *mut SortGroupClause;

        /* compared in unsigned int, as the C's usual arithmetic conversions do */
        if (*gc).tleSortGroupRef > maxref as Index {
            maxref = (*gc).tleSortGroupRef as c_int;
        }
    });

    grouping_map = palloc0((maxref.wrapping_add(1) as Size).wrapping_mul(size_of::<AttrNumber>()))
        as *mut AttrNumber;

    /* Now look up the column numbers in the child's tlist */
    foreach!(lc, (*root).processed_groupClause, {
        let gc: *mut SortGroupClause = *lfirst(lc) as *mut SortGroupClause;
        let tle: *mut TargetEntry = get_sortgroupclause_tle(gc, (*subplan).targetlist);

        *grouping_map.add((*gc).tleSortGroupRef as usize) = (*tle).resno;
    });

    /*
     * During setrefs.c, we'll need the grouping_map to fix up the cols lists
     * in GroupingFunc nodes.  Save it for setrefs.c to use.
     */
    Assert!((*root).grouping_map.is_null());
    (*root).grouping_map = grouping_map;

    /*
     * Generate the side nodes that describe the other sort and group
     * operations besides the top one.  Note that we don't worry about putting
     * accurate cost estimates in the side nodes; only the topmost Agg node's
     * costs will be shown by EXPLAIN.
     */
    chain = NIL;
    if list_length(rollups) > 1 {
        let mut is_first_sort: bool = (*(*linitial(rollups) as *mut RollupData)).is_hashed;

        for_each_from!(lc, rollups, 1, {
            let rollup: *mut RollupData = *lfirst(lc) as *mut RollupData;
            let new_grpColIdx: *mut AttrNumber;
            let mut sort_plan: *mut Plan = null_mut();
            let agg_plan: *mut Plan;
            let strat: AggStrategy;

            new_grpColIdx = remap_groupColIdx(root, (*rollup).groupClause);

            if !(*rollup).is_hashed && !is_first_sort {
                sort_plan = make_sort_from_groupcols((*rollup).groupClause, new_grpColIdx, subplan)
                    as *mut Plan;
            }

            if !(*rollup).is_hashed {
                is_first_sort = false;
            }

            if (*rollup).is_hashed {
                strat = AGG_HASHED;
            } else if (*linitial((*rollup).gsets)).is_null() {
                strat = AGG_PLAIN;
            } else {
                strat = AGG_SORTED;
            }

            agg_plan = make_agg(
                NIL,
                NIL,
                strat,
                AGGSPLIT_SIMPLE,
                list_length(*linitial((*rollup).gsets) as *mut List),
                new_grpColIdx,
                extract_grouping_ops((*rollup).groupClause),
                extract_grouping_collations((*rollup).groupClause, (*subplan).targetlist),
                (*rollup).gsets,
                NIL,
                (*rollup).numGroups,
                (*best_path).transitionSpace as Size,
                sort_plan,
            ) as *mut Plan;

            /*
             * Remove stuff we don't need to avoid bloating debug output.
             */
            if !sort_plan.is_null() {
                (*sort_plan).targetlist = NIL;
                (*sort_plan).lefttree = null_mut();
            }

            chain = lappend(chain, agg_plan as *mut c_void);
        });
    }

    /*
     * Now make the real Agg node
     */
    {
        let rollup: *mut RollupData = *linitial(rollups) as *mut RollupData;
        let top_grpColIdx: *mut AttrNumber;
        let numGroupCols: c_int;

        top_grpColIdx = remap_groupColIdx(root, (*rollup).groupClause);

        numGroupCols = list_length(*linitial((*rollup).gsets) as *mut List);

        plan = make_agg(
            build_path_tlist(root, &raw mut (*best_path).path),
            (*best_path).qual,
            (*best_path).aggstrategy,
            AGGSPLIT_SIMPLE,
            numGroupCols,
            top_grpColIdx,
            extract_grouping_ops((*rollup).groupClause),
            extract_grouping_collations((*rollup).groupClause, (*subplan).targetlist),
            (*rollup).gsets,
            chain,
            (*rollup).numGroups,
            (*best_path).transitionSpace as Size,
            subplan,
        );

        /* Copy cost data from Path to Plan */
        copy_generic_path_info(&raw mut (*plan).plan, &raw mut (*best_path).path);
    }

    plan as *mut Plan
}

/*
 * create_minmaxagg_plan
 *
 *	  Create a Result plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_minmaxagg_plan(
    root: *mut PlannerInfo,
    best_path: *mut MinMaxAggPath,
) -> *mut Result {
    let plan: *mut Result;
    let tlist: *mut List;
    let mut lc: *mut ListCell;

    /* Prepare an InitPlan for each aggregate's subquery. */
    foreach!(lc, (*best_path).mmaggregates, {
        let mminfo: *mut MinMaxAggInfo = *lfirst(lc) as *mut MinMaxAggInfo;
        let subroot: *mut PlannerInfo = (*mminfo).subroot;
        let subparse: *mut Query = (*subroot).parse;
        let mut plan: *mut Plan;

        /*
         * Generate the plan for the subquery. We already have a Path, but we
         * have to convert it to a Plan and attach a LIMIT node above it.
         * Since we are entering a different planner context (subroot),
         * recurse to create_plan not create_plan_recurse.
         */
        plan = create_plan(subroot, (*mminfo).path);

        plan = make_limit(
            plan,
            (*subparse).limitOffset,
            (*subparse).limitCount,
            (*subparse).limitOption,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
        ) as *mut Plan;

        /* Must apply correct cost/width data to Limit node */
        (*plan).disabled_nodes = (*(*mminfo).path).disabled_nodes;
        (*plan).startup_cost = (*(*mminfo).path).startup_cost;
        (*plan).total_cost = (*mminfo).pathcost;
        (*plan).plan_rows = 1 as Cardinality;
        (*plan).plan_width = (*(*(*mminfo).path).pathtarget).width;
        (*plan).parallel_aware = false;
        (*plan).parallel_safe = (*(*mminfo).path).parallel_safe;

        /* Convert the plan into an InitPlan in the outer query. */
        SS_make_initplan_from_plan(root, subroot, plan, (*mminfo).param);
    });

    /* Generate the output plan --- basically just a Result */
    tlist = build_path_tlist(root, &raw mut (*best_path).path);

    plan = make_one_row_result(
        tlist,
        (*best_path).quals as *mut Node,
        (*best_path).path.parent,
    );
    (*plan).result_type = RESULT_TYPE_MINMAX;

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    /*
     * During setrefs.c, we'll need to replace references to the Agg nodes
     * with InitPlan output params.  (We can't just do that locally in the
     * MinMaxAgg node, because path nodes above here may have Agg references
     * as well.)  Save the mmaggregates list to tell setrefs.c to do that.
     */
    Assert!((*root).minmax_aggs.is_null());
    (*root).minmax_aggs = (*best_path).mmaggregates;

    plan
}

/*
 * create_windowagg_plan
 *
 *	  Create a WindowAgg plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_windowagg_plan(
    root: *mut PlannerInfo,
    best_path: *mut WindowAggPath,
) -> *mut WindowAgg {
    let plan: *mut WindowAgg;
    let wc: *mut WindowClause = (*best_path).winclause;
    let numPart: c_int = list_length((*wc).partitionClause);
    let numOrder: c_int = list_length((*wc).orderClause);
    let subplan: *mut Plan;
    let tlist: *mut List;
    let mut partNumCols: c_int;
    let partColIdx: *mut AttrNumber;
    let partOperators: *mut Oid;
    let partCollations: *mut Oid;
    let mut ordNumCols: c_int;
    let ordColIdx: *mut AttrNumber;
    let ordOperators: *mut Oid;
    let ordCollations: *mut Oid;
    let mut lc: *mut ListCell;

    /*
     * Choice of tlist here is motivated by the fact that WindowAgg will be
     * storing the input rows of window frames in a tuplestore; it therefore
     * behooves us to request a small tlist to avoid wasting space. We do of
     * course need grouping columns to be available.
     */
    subplan = create_plan_recurse(root, (*best_path).subpath, CP_LABEL_TLIST | CP_SMALL_TLIST);

    tlist = build_path_tlist(root, &raw mut (*best_path).path);

    /*
     * Convert SortGroupClause lists into arrays of attr indexes and equality
     * operators, as wanted by executor.
     */
    partColIdx = palloc_array::<AttrNumber>(numPart as Size);
    partOperators = palloc_array::<Oid>(numPart as Size);
    partCollations = palloc_array::<Oid>(numPart as Size);

    partNumCols = 0;
    foreach!(lc, (*wc).partitionClause, {
        let sgc: *mut SortGroupClause = *lfirst(lc) as *mut SortGroupClause;
        let tle: *mut TargetEntry = get_sortgroupclause_tle(sgc, (*subplan).targetlist);

        Assert!(OidIsValid((*sgc).eqop));
        *partColIdx.offset(partNumCols as isize) = (*tle).resno;
        *partOperators.offset(partNumCols as isize) = (*sgc).eqop;
        *partCollations.offset(partNumCols as isize) = exprCollation((*tle).expr as *mut Node);
        partNumCols += 1;
    });

    ordColIdx = palloc_array::<AttrNumber>(numOrder as Size);
    ordOperators = palloc_array::<Oid>(numOrder as Size);
    ordCollations = palloc_array::<Oid>(numOrder as Size);

    ordNumCols = 0;
    foreach!(lc, (*wc).orderClause, {
        let sgc: *mut SortGroupClause = *lfirst(lc) as *mut SortGroupClause;
        let tle: *mut TargetEntry = get_sortgroupclause_tle(sgc, (*subplan).targetlist);

        Assert!(OidIsValid((*sgc).eqop));
        *ordColIdx.offset(ordNumCols as isize) = (*tle).resno;
        *ordOperators.offset(ordNumCols as isize) = (*sgc).eqop;
        *ordCollations.offset(ordNumCols as isize) = exprCollation((*tle).expr as *mut Node);
        ordNumCols += 1;
    });

    /* And finally we can make the WindowAgg node */
    plan = make_windowagg(
        tlist,
        wc,
        partNumCols,
        partColIdx,
        partOperators,
        partCollations,
        ordNumCols,
        ordColIdx,
        ordOperators,
        ordCollations,
        (*best_path).runCondition,
        (*best_path).qual,
        (*best_path).topwindow,
        subplan,
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_setop_plan
 *
 *	  Create a SetOp plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_setop_plan(
    root: *mut PlannerInfo,
    best_path: *mut SetOpPath,
    flags: c_int,
) -> *mut SetOp {
    let plan: *mut SetOp;
    let tlist: *mut List = build_path_tlist(root, &raw mut (*best_path).path);
    let leftplan: *mut Plan;
    let rightplan: *mut Plan;

    /*
     * SetOp doesn't project, so tlist requirements pass through; moreover we
     * need grouping columns to be labeled.
     */
    leftplan = create_plan_recurse(root, (*best_path).leftpath, flags | CP_LABEL_TLIST);
    rightplan = create_plan_recurse(root, (*best_path).rightpath, flags | CP_LABEL_TLIST);

    plan = make_setop(
        (*best_path).cmd,
        (*best_path).strategy,
        tlist,
        leftplan,
        rightplan,
        (*best_path).groupList,
        (*best_path).numGroups,
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_recursiveunion_plan
 *
 *	  Create a RecursiveUnion plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_recursiveunion_plan(
    root: *mut PlannerInfo,
    best_path: *mut RecursiveUnionPath,
) -> *mut RecursiveUnion {
    let plan: *mut RecursiveUnion;
    let leftplan: *mut Plan;
    let rightplan: *mut Plan;
    let tlist: *mut List;

    /* Need both children to produce same tlist, so force it */
    leftplan = create_plan_recurse(root, (*best_path).leftpath, CP_EXACT_TLIST);
    rightplan = create_plan_recurse(root, (*best_path).rightpath, CP_EXACT_TLIST);

    tlist = build_path_tlist(root, &raw mut (*best_path).path);

    plan = make_recursive_union(
        tlist,
        leftplan,
        rightplan,
        (*best_path).wtParam,
        (*best_path).distinctList,
        (*best_path).numGroups,
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_lockrows_plan
 *
 *	  Create a LockRows plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_lockrows_plan(
    root: *mut PlannerInfo,
    best_path: *mut LockRowsPath,
    flags: c_int,
) -> *mut LockRows {
    let plan: *mut LockRows;
    let subplan: *mut Plan;

    /* LockRows doesn't project, so tlist requirements pass through */
    subplan = create_plan_recurse(root, (*best_path).subpath, flags);

    plan = make_lockrows(subplan, (*best_path).rowMarks, (*best_path).epqParam);

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*
 * create_modifytable_plan
 *	  Create a ModifyTable plan for 'best_path'.
 *
 *	  Returns a Plan node.
 */
unsafe fn create_modifytable_plan(
    root: *mut PlannerInfo,
    best_path: *mut ModifyTablePath,
) -> *mut ModifyTable {
    let plan: *mut ModifyTable;
    let subpath: *mut Path = (*best_path).subpath;
    let subplan: *mut Plan;

    /* Subplan must produce exactly the specified tlist */
    subplan = create_plan_recurse(root, subpath, CP_EXACT_TLIST);

    /* Transfer resname/resjunk labeling, too, to keep executor happy */
    apply_tlist_labeling((*subplan).targetlist, (*root).processed_tlist);

    plan = make_modifytable(
        root,
        subplan,
        (*best_path).operation,
        (*best_path).canSetTag,
        (*best_path).nominalRelation,
        (*best_path).rootRelation,
        (*best_path).resultRelations,
        (*best_path).updateColnosLists,
        (*best_path).withCheckOptionLists,
        (*best_path).returningLists,
        (*best_path).rowMarks,
        (*best_path).onconflict,
        (*best_path).mergeActionLists,
        (*best_path).mergeJoinConditions,
        (*best_path).epqParam,
    );

    copy_generic_path_info(&raw mut (*plan).plan, &raw mut (*best_path).path);

    plan
}

/*
 * create_limit_plan
 *
 *	  Create a Limit plan for 'best_path' and (recursively) plans
 *	  for its subpaths.
 */
unsafe fn create_limit_plan(
    root: *mut PlannerInfo,
    best_path: *mut LimitPath,
    flags: c_int,
) -> *mut Limit {
    let plan: *mut Limit;
    let subplan: *mut Plan;
    let mut numUniqkeys: c_int = 0;
    let mut uniqColIdx: *mut AttrNumber = null_mut();
    let mut uniqOperators: *mut Oid = null_mut();
    let mut uniqCollations: *mut Oid = null_mut();

    /* Limit doesn't project, so tlist requirements pass through */
    subplan = create_plan_recurse(root, (*best_path).subpath, flags);

    /* Extract information necessary for comparing rows for WITH TIES. */
    if (*best_path).limitOption == LIMIT_OPTION_WITH_TIES {
        let parse: *mut Query = (*root).parse;
        let mut l: *mut ListCell;

        numUniqkeys = list_length((*parse).sortClause);
        uniqColIdx =
            palloc((numUniqkeys as Size).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
        uniqOperators = palloc((numUniqkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        uniqCollations = palloc((numUniqkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;

        numUniqkeys = 0;
        foreach!(l, (*parse).sortClause, {
            let sortcl: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;
            let tle: *mut TargetEntry = get_sortgroupclause_tle(sortcl, (*parse).targetList);

            *uniqColIdx.offset(numUniqkeys as isize) = (*tle).resno;
            *uniqOperators.offset(numUniqkeys as isize) = (*sortcl).eqop;
            *uniqCollations.offset(numUniqkeys as isize) = exprCollation((*tle).expr as *mut Node);
            numUniqkeys += 1;
        });
    }

    plan = make_limit(
        subplan,
        (*best_path).limitOffset,
        (*best_path).limitCount,
        (*best_path).limitOption,
        numUniqkeys,
        uniqColIdx,
        uniqOperators,
        uniqCollations,
    );

    copy_generic_path_info(&raw mut (*plan).plan, best_path as *mut Path);

    plan
}

/*****************************************************************************
 *
 *	BASE-RELATION SCAN METHODS
 *
 *****************************************************************************/

/*
 * create_seqscan_plan
 *	 Returns a seqscan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_seqscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut SeqScan {
    let scan_plan: *mut SeqScan;
    let scan_relid: Index = (*(*best_path).parent).relid;

    /* it should be a base rel... */
    Assert!(scan_relid > 0);
    Assert!((*(*best_path).parent).rtekind == RTE_RELATION);

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
    }

    scan_plan = make_seqscan(tlist, scan_clauses, scan_relid);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, best_path);

    scan_plan
}

/*
 * create_samplescan_plan
 *	 Returns a samplescan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_samplescan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut SampleScan {
    let scan_plan: *mut SampleScan;
    let scan_relid: Index = (*(*best_path).parent).relid;
    let rte: *mut RangeTblEntry;
    let mut tsc: *mut TableSampleClause;

    /* it should be a base rel with a tablesample clause... */
    Assert!(scan_relid > 0);
    rte = planner_rt_fetch(scan_relid, root);
    Assert!((*rte).rtekind == RTE_RELATION);
    tsc = (*rte).tablesample;
    Assert!(!tsc.is_null());

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
        tsc = replace_nestloop_params(root, tsc as *mut Node) as *mut TableSampleClause;
    }

    scan_plan = make_samplescan(tlist, scan_clauses, scan_relid, tsc);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, best_path);

    scan_plan
}

/*
 * create_indexscan_plan
 *	  Returns an indexscan plan for the base relation scanned by 'best_path'
 *	  with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 *
 * We use this for both plain IndexScans and IndexOnlyScans, because the
 * qual preprocessing work is the same for both.  Note that the caller tells
 * us which to build --- we don't look at best_path->path.pathtype, because
 * create_bitmap_subplan needs to be able to override the prior decision.
 */
unsafe fn create_indexscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut IndexPath,
    tlist: *mut List,
    scan_clauses: *mut List,
    indexonly: bool,
) -> *mut Scan {
    pg_func!(create_indexscan_plan);
    let scan_plan: *mut Scan;
    let indexclauses: *mut List = (*best_path).indexclauses;
    let mut indexorderbys: *mut List = (*best_path).indexorderbys;
    let baserelid: Index = (*(*best_path).path.parent).relid;
    let indexinfo: *mut IndexOptInfo = (*best_path).indexinfo;
    let indexoid: Oid = (*indexinfo).indexoid;
    let mut qpqual: *mut List;
    /* uninitialized in the C; set by fix_indexqual_references */
    let mut stripped_indexquals: *mut List = null_mut();
    let mut fixed_indexquals: *mut List = null_mut();
    let fixed_indexorderbys: *mut List;
    let mut indexorderbyops: *mut List = NIL;
    let mut l: *mut ListCell;

    /* it should be a base rel... */
    Assert!(baserelid > 0);
    Assert!((*(*best_path).path.parent).rtekind == RTE_RELATION);
    /* check the scan direction is valid */
    Assert!(
        (*best_path).indexscandir == ForwardScanDirection
            || (*best_path).indexscandir == BackwardScanDirection
    );

    /*
     * Extract the index qual expressions (stripped of RestrictInfos) from the
     * IndexClauses list, and prepare a copy with index Vars substituted for
     * table Vars.  (This step also does replace_nestloop_params on the
     * fixed_indexquals.)
     */
    fix_indexqual_references(
        root,
        best_path,
        &raw mut stripped_indexquals,
        &raw mut fixed_indexquals,
    );

    /*
     * Likewise fix up index attr references in the ORDER BY expressions.
     */
    fixed_indexorderbys = fix_indexorderby_references(root, best_path);

    /*
     * The qpqual list must contain all restrictions not automatically handled
     * by the index, other than pseudoconstant clauses which will be handled
     * by a separate gating plan node.  All the predicates in the indexquals
     * will be checked (either by the index itself, or by nodeIndexscan.c),
     * but if there are any "special" operators involved then they must be
     * included in qpqual.  The upshot is that qpqual must contain
     * scan_clauses minus whatever appears in indexquals.
     *
     * is_redundant_with_indexclauses() detects cases where a scan clause is
     * present in the indexclauses list or is generated from the same
     * EquivalenceClass as some indexclause, and is therefore redundant with
     * it, though not equal.  (The latter happens when indxpath.c prefers a
     * different derived equality than what generate_join_implied_equalities
     * picked for a parameterized scan's ppi_clauses.)  Note that it will not
     * match to lossy index clauses, which is critical because we have to
     * include the original clause in qpqual in that case.
     *
     * In some situations (particularly with OR'd index conditions) we may
     * have scan_clauses that are not equal to, but are logically implied by,
     * the index quals; so we also try a predicate_implied_by() check to see
     * if we can discard quals that way.  (predicate_implied_by assumes its
     * first input contains only immutable functions, so we have to check
     * that.)
     *
     * Note: if you change this bit of code you should also look at
     * extract_nonindex_conditions() in costsize.c.
     */
    qpqual = NIL;
    foreach!(l, scan_clauses, {
        let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, l);

        if (*rinfo).pseudoconstant {
            continue; /* we may drop pseudoconstants here */
        }
        if is_redundant_with_indexclauses(rinfo, indexclauses) {
            continue; /* dup or derived from same EquivalenceClass */
        }
        if !contain_mutable_functions((*rinfo).clause as *mut Node)
            && predicate_implied_by(list_make1((*rinfo).clause), stripped_indexquals, false)
        {
            continue; /* provably implied by indexquals */
        }
        qpqual = lappend(qpqual, rinfo as *mut c_void);
    });

    /* Sort clauses into best execution order */
    qpqual = order_qual_clauses(root, qpqual);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    qpqual = extract_actual_clauses(qpqual, false);

    /*
     * We have to replace any outer-relation variables with nestloop params in
     * the indexqualorig, qpqual, and indexorderbyorig expressions.  A bit
     * annoying to have to do this separately from the processing in
     * fix_indexqual_references --- rethink this when generalizing the inner
     * indexscan support.  But note we can't really do this earlier because
     * it'd break the comparisons to predicates above ... (or would it?  Those
     * wouldn't have outer refs)
     */
    if !(*best_path).path.param_info.is_null() {
        stripped_indexquals =
            replace_nestloop_params(root, stripped_indexquals as *mut Node) as *mut List;
        qpqual = replace_nestloop_params(root, qpqual as *mut Node) as *mut List;
        indexorderbys = replace_nestloop_params(root, indexorderbys as *mut Node) as *mut List;
    }

    /*
     * If there are ORDER BY expressions, look up the sort operators for their
     * result datatypes.
     */
    if !indexorderbys.is_null() {
        let mut pathkeyCell: *mut ListCell;
        let mut exprCell: *mut ListCell;

        /*
         * PathKey contains OID of the btree opfamily we're sorting by, but
         * that's not quite enough because we need the expression's datatype
         * to look up the sort operator in the operator family.
         */
        Assert!(list_length((*best_path).path.pathkeys) == list_length(indexorderbys));
        forboth!(
            pathkeyCell,
            (*best_path).path.pathkeys,
            exprCell,
            indexorderbys,
            {
                let pathkey: *mut PathKey = *lfirst(pathkeyCell) as *mut PathKey;
                let expr: *mut Node = *lfirst(exprCell) as *mut Node;
                let exprtype: Oid = exprType(expr);
                let sortop: Oid;

                /* Get sort operator from opfamily */
                sortop = get_opfamily_member_for_cmptype(
                    (*pathkey).pk_opfamily,
                    exprtype,
                    exprtype,
                    (*pathkey).pk_cmptype,
                );
                if !OidIsValid(sortop) {
                    elog!(
                        ERROR,
                        "missing operator %d(%u,%u) in opfamily %u",
                        (*pathkey).pk_cmptype as c_int,
                        exprtype,
                        exprtype,
                        (*pathkey).pk_opfamily
                    );
                }
                indexorderbyops = lappend_oid(indexorderbyops, sortop);
            }
        );
    }

    /*
     * For an index-only scan, we must mark indextlist entries as resjunk if
     * they are columns that the index AM can't return; this cues setrefs.c to
     * not generate references to those columns.
     */
    if indexonly {
        let mut i: c_int = 0;

        foreach!(l, (*indexinfo).indextlist, {
            let indextle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

            (*indextle).resjunk = !*(*indexinfo).canreturn.offset(i as isize);
            i += 1;
        });
    }

    /* Finally ready to build the plan node */
    if indexonly {
        scan_plan = make_indexonlyscan(
            tlist,
            qpqual,
            baserelid,
            indexoid,
            fixed_indexquals,
            stripped_indexquals,
            fixed_indexorderbys,
            (*indexinfo).indextlist,
            (*best_path).indexscandir,
        ) as *mut Scan;
    } else {
        scan_plan = make_indexscan(
            tlist,
            qpqual,
            baserelid,
            indexoid,
            fixed_indexquals,
            stripped_indexquals,
            fixed_indexorderbys,
            indexorderbys,
            indexorderbyops,
            (*best_path).indexscandir,
        ) as *mut Scan;
    }

    copy_generic_path_info(&raw mut (*scan_plan).plan, &raw mut (*best_path).path);

    scan_plan
}

/*
 * create_bitmap_scan_plan
 *	  Returns a bitmap scan plan for the base relation scanned by 'best_path'
 *	  with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_bitmap_scan_plan(
    root: *mut PlannerInfo,
    best_path: *mut BitmapHeapPath,
    tlist: *mut List,
    scan_clauses: *mut List,
) -> *mut BitmapHeapScan {
    let baserelid: Index = (*(*best_path).path.parent).relid;
    let bitmapqualplan: *mut Plan;
    /* uninitialized in the C; set by create_bitmap_subplan */
    let mut bitmapqualorig: *mut List = null_mut();
    let mut indexquals: *mut List = null_mut();
    let mut indexECs: *mut List = null_mut();
    let mut qpqual: *mut List;
    let mut l: *mut ListCell;
    let scan_plan: *mut BitmapHeapScan;

    /* it should be a base rel... */
    Assert!(baserelid > 0);
    Assert!((*(*best_path).path.parent).rtekind == RTE_RELATION);

    /* Process the bitmapqual tree into a Plan tree and qual lists */
    bitmapqualplan = create_bitmap_subplan(
        root,
        (*best_path).bitmapqual,
        &raw mut bitmapqualorig,
        &raw mut indexquals,
        &raw mut indexECs,
    );

    if (*best_path).path.parallel_aware {
        bitmap_subplan_mark_shared(bitmapqualplan);
    }

    /*
     * The qpqual list must contain all restrictions not automatically handled
     * by the index, other than pseudoconstant clauses which will be handled
     * by a separate gating plan node.  All the predicates in the indexquals
     * will be checked (either by the index itself, or by
     * nodeBitmapHeapscan.c), but if there are any "special" operators
     * involved then they must be added to qpqual.  The upshot is that qpqual
     * must contain scan_clauses minus whatever appears in indexquals.
     *
     * This loop is similar to the comparable code in create_indexscan_plan(),
     * but with some differences because it has to compare the scan clauses to
     * stripped (no RestrictInfos) indexquals.  See comments there for more
     * info.
     *
     * In normal cases simple equal() checks will be enough to spot duplicate
     * clauses, so we try that first.  We next see if the scan clause is
     * redundant with any top-level indexqual by virtue of being generated
     * from the same EC.  After that, try predicate_implied_by().
     *
     * Unlike create_indexscan_plan(), the predicate_implied_by() test here is
     * useful for getting rid of qpquals that are implied by index predicates,
     * because the predicate conditions are included in the "indexquals"
     * returned by create_bitmap_subplan().  Bitmap scans have to do it that
     * way because predicate conditions need to be rechecked if the scan
     * becomes lossy, so they have to be included in bitmapqualorig.
     */
    qpqual = NIL;
    foreach!(l, scan_clauses, {
        let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, l);
        let clause: *mut Node = (*rinfo).clause as *mut Node;

        if (*rinfo).pseudoconstant {
            continue; /* we may drop pseudoconstants here */
        }
        if list_member(indexquals, clause as *const c_void) {
            continue; /* simple duplicate */
        }
        if !(*rinfo).parent_ec.is_null()
            && list_member_ptr(indexECs, (*rinfo).parent_ec as *const c_void)
        {
            continue; /* derived from same EquivalenceClass */
        }
        if !contain_mutable_functions(clause)
            && predicate_implied_by(list_make1(clause), indexquals, false)
        {
            continue; /* provably implied by indexquals */
        }
        qpqual = lappend(qpqual, rinfo as *mut c_void);
    });

    /* Sort clauses into best execution order */
    qpqual = order_qual_clauses(root, qpqual);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    qpqual = extract_actual_clauses(qpqual, false);

    /*
     * When dealing with special operators, we will at this point have
     * duplicate clauses in qpqual and bitmapqualorig.  We may as well drop
     * 'em from bitmapqualorig, since there's no point in making the tests
     * twice.
     */
    bitmapqualorig = list_difference_ptr(bitmapqualorig, qpqual);

    /*
     * We have to replace any outer-relation variables with nestloop params in
     * the qpqual and bitmapqualorig expressions.  (This was already done for
     * expressions attached to plan nodes in the bitmapqualplan tree.)
     */
    if !(*best_path).path.param_info.is_null() {
        qpqual = replace_nestloop_params(root, qpqual as *mut Node) as *mut List;
        bitmapqualorig = replace_nestloop_params(root, bitmapqualorig as *mut Node) as *mut List;
    }

    /* Finally ready to build the plan node */
    scan_plan = make_bitmap_heapscan(tlist, qpqual, bitmapqualplan, bitmapqualorig, baserelid);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, &raw mut (*best_path).path);

    scan_plan
}

/*
 * Given a bitmapqual tree, generate the Plan tree that implements it
 *
 * As byproducts, we also return in *qual and *indexqual the qual lists
 * (in implicit-AND form, without RestrictInfos) describing the original index
 * conditions and the generated indexqual conditions.  (These are the same in
 * simple cases, but when special index operators are involved, the former
 * list includes the special conditions while the latter includes the actual
 * indexable conditions derived from them.)  Both lists include partial-index
 * predicates, because we have to recheck predicates as well as index
 * conditions if the bitmap scan becomes lossy.
 *
 * In addition, we return a list of EquivalenceClass pointers for all the
 * top-level indexquals that were possibly-redundantly derived from ECs.
 * This allows removal of scan_clauses that are redundant with such quals.
 * (We do not attempt to detect such redundancies for quals that are within
 * OR subtrees.  This could be done in a less hacky way if we returned the
 * indexquals in RestrictInfo form, but that would be slower and still pretty
 * messy, since we'd have to build new RestrictInfos in many cases.)
 */
unsafe fn create_bitmap_subplan(
    root: *mut PlannerInfo,
    bitmapqual: *mut Path,
    qual: *mut *mut List,
    indexqual: *mut *mut List,
    indexECs: *mut *mut List,
) -> *mut Plan {
    pg_func!(create_bitmap_subplan);
    let plan: *mut Plan;

    if IsA(bitmapqual, T_BitmapAndPath) {
        let apath: *mut BitmapAndPath = bitmapqual as *mut BitmapAndPath;
        let mut subplans: *mut List = NIL;
        let mut subquals: *mut List = NIL;
        let mut subindexquals: *mut List = NIL;
        let mut subindexECs: *mut List = NIL;
        let mut l: *mut ListCell;

        /*
         * There may well be redundant quals among the subplans, since a
         * top-level WHERE qual might have gotten used to form several
         * different index quals.  We don't try exceedingly hard to eliminate
         * redundancies, but we do eliminate obvious duplicates by using
         * list_concat_unique.
         */
        foreach!(l, (*apath).bitmapquals, {
            let subplan: *mut Plan;
            /* uninitialized in the C; set by create_bitmap_subplan */
            let mut subqual: *mut List = null_mut();
            let mut subindexqual: *mut List = null_mut();
            let mut subindexEC: *mut List = null_mut();

            subplan = create_bitmap_subplan(
                root,
                *lfirst(l) as *mut Path,
                &raw mut subqual,
                &raw mut subindexqual,
                &raw mut subindexEC,
            );
            subplans = lappend(subplans, subplan as *mut c_void);
            subquals = list_concat_unique(subquals, subqual);
            subindexquals = list_concat_unique(subindexquals, subindexqual);
            /* Duplicates in indexECs aren't worth getting rid of */
            subindexECs = list_concat(subindexECs, subindexEC);
        });
        plan = make_bitmap_and(subplans) as *mut Plan;
        (*plan).startup_cost = (*apath).path.startup_cost;
        (*plan).total_cost = (*apath).path.total_cost;
        (*plan).plan_rows =
            clamp_row_est((*apath).bitmapselectivity * (*(*apath).path.parent).tuples);
        (*plan).plan_width = 0; /* meaningless */
        (*plan).parallel_aware = false;
        (*plan).parallel_safe = (*apath).path.parallel_safe;
        *qual = subquals;
        *indexqual = subindexquals;
        *indexECs = subindexECs;
    } else if IsA(bitmapqual, T_BitmapOrPath) {
        let opath: *mut BitmapOrPath = bitmapqual as *mut BitmapOrPath;
        let mut subplans: *mut List = NIL;
        let mut subquals: *mut List = NIL;
        let mut subindexquals: *mut List = NIL;
        let mut const_true_subqual: bool = false;
        let mut const_true_subindexqual: bool = false;
        let mut l: *mut ListCell;

        /*
         * Here, we only detect qual-free subplans.  A qual-free subplan would
         * cause us to generate "... OR true ..."  which we may as well reduce
         * to just "true".  We do not try to eliminate redundant subclauses
         * because (a) it's not as likely as in the AND case, and (b) we might
         * well be working with hundreds or even thousands of OR conditions,
         * perhaps from a long IN list.  The performance of list_append_unique
         * would be unacceptable.
         */
        foreach!(l, (*opath).bitmapquals, {
            let subplan: *mut Plan;
            /* uninitialized in the C; set by create_bitmap_subplan */
            let mut subqual: *mut List = null_mut();
            let mut subindexqual: *mut List = null_mut();
            let mut subindexEC: *mut List = null_mut();

            subplan = create_bitmap_subplan(
                root,
                *lfirst(l) as *mut Path,
                &raw mut subqual,
                &raw mut subindexqual,
                &raw mut subindexEC,
            );
            subplans = lappend(subplans, subplan as *mut c_void);
            if subqual.is_null() {
                const_true_subqual = true;
            } else if !const_true_subqual {
                subquals = lappend(subquals, make_ands_explicit(subqual) as *mut c_void);
            }
            if subindexqual.is_null() {
                const_true_subindexqual = true;
            } else if !const_true_subindexqual {
                subindexquals = lappend(
                    subindexquals,
                    make_ands_explicit(subindexqual) as *mut c_void,
                );
            }
        });

        /*
         * In the presence of ScalarArrayOpExpr quals, we might have built
         * BitmapOrPaths with just one subpath; don't add an OR step.
         */
        if list_length(subplans) == 1 {
            plan = *linitial(subplans) as *mut Plan;
        } else {
            plan = make_bitmap_or(subplans) as *mut Plan;
            (*plan).startup_cost = (*opath).path.startup_cost;
            (*plan).total_cost = (*opath).path.total_cost;
            (*plan).plan_rows =
                clamp_row_est((*opath).bitmapselectivity * (*(*opath).path.parent).tuples);
            (*plan).plan_width = 0; /* meaningless */
            (*plan).parallel_aware = false;
            (*plan).parallel_safe = (*opath).path.parallel_safe;
        }

        /*
         * If there were constant-TRUE subquals, the OR reduces to constant
         * TRUE.  Also, avoid generating one-element ORs, which could happen
         * due to redundancy elimination or ScalarArrayOpExpr quals.
         */
        if const_true_subqual {
            *qual = NIL;
        } else if list_length(subquals) <= 1 {
            *qual = subquals;
        } else {
            *qual = list_make1(make_orclause(subquals));
        }
        if const_true_subindexqual {
            *indexqual = NIL;
        } else if list_length(subindexquals) <= 1 {
            *indexqual = subindexquals;
        } else {
            *indexqual = list_make1(make_orclause(subindexquals));
        }
        *indexECs = NIL;
    } else if IsA(bitmapqual, T_IndexPath) {
        let ipath: *mut IndexPath = bitmapqual as *mut IndexPath;
        let iscan: *mut IndexScan;
        let mut subquals: *mut List;
        let mut subindexquals: *mut List;
        let mut subindexECs: *mut List;
        let mut l: *mut ListCell;

        /* Use the regular indexscan plan build machinery... */
        iscan = castNode::<IndexScan, Scan>(
            T_IndexScan,
            create_indexscan_plan(root, ipath, NIL, NIL, false),
        );
        /* then convert to a bitmap indexscan */
        plan = make_bitmap_indexscan(
            (*iscan).scan.scanrelid,
            (*iscan).indexid,
            (*iscan).indexqual,
            (*iscan).indexqualorig,
        ) as *mut Plan;
        /* and set its cost/width fields appropriately */
        (*plan).startup_cost = 0.0;
        (*plan).total_cost = (*ipath).indextotalcost;
        (*plan).plan_rows =
            clamp_row_est((*ipath).indexselectivity * (*(*ipath).path.parent).tuples);
        (*plan).plan_width = 0; /* meaningless */
        (*plan).parallel_aware = false;
        (*plan).parallel_safe = (*ipath).path.parallel_safe;
        /* Extract original index clauses, actual index quals, relevant ECs */
        subquals = NIL;
        subindexquals = NIL;
        subindexECs = NIL;
        foreach!(l, (*ipath).indexclauses, {
            let iclause: *mut IndexClause = *lfirst(l) as *mut IndexClause;
            let rinfo: *mut RestrictInfo = (*iclause).rinfo;

            Assert!(!(*rinfo).pseudoconstant);
            subquals = lappend(subquals, (*rinfo).clause as *mut c_void);
            subindexquals = list_concat(subindexquals, get_actual_clauses((*iclause).indexquals));
            if !(*rinfo).parent_ec.is_null() {
                subindexECs = lappend(subindexECs, (*rinfo).parent_ec as *mut c_void);
            }
        });
        /* We can add any index predicate conditions, too */
        foreach!(l, (*(*ipath).indexinfo).indpred, {
            let pred: *mut Expr = *lfirst(l) as *mut Expr;

            /*
             * We know that the index predicate must have been implied by the
             * query condition as a whole, but it may or may not be implied by
             * the conditions that got pushed into the bitmapqual.  Avoid
             * generating redundant conditions.
             */
            if !predicate_implied_by(list_make1(pred), subquals, false) {
                subquals = lappend(subquals, pred as *mut c_void);
                subindexquals = lappend(subindexquals, pred as *mut c_void);
            }
        });
        *qual = subquals;
        *indexqual = subindexquals;
        *indexECs = subindexECs;
    } else {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag(bitmapqual) as c_int
        );
        #[allow(unreachable_code)]
        {
            plan = null_mut(); /* keep compiler quiet */
        }
    }

    plan
}

/*
 * create_tidscan_plan
 *	 Returns a tidscan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_tidscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut TidPath,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut TidScan {
    let scan_plan: *mut TidScan;
    let scan_relid: Index = (*(*best_path).path.parent).relid;
    let mut tidquals: *mut List = (*best_path).tidquals;

    /* it should be a base rel... */
    Assert!(scan_relid > 0);
    Assert!((*(*best_path).path.parent).rtekind == RTE_RELATION);

    /*
     * The qpqual list must contain all restrictions not enforced by the
     * tidquals list.  Since tidquals has OR semantics, we have to be careful
     * about matching it up to scan_clauses.  It's convenient to handle the
     * single-tidqual case separately from the multiple-tidqual case.  In the
     * single-tidqual case, we look through the scan_clauses while they are
     * still in RestrictInfo form, and drop any that are redundant with the
     * tidqual.
     *
     * In normal cases simple pointer equality checks will be enough to spot
     * duplicate RestrictInfos, so we try that first.
     *
     * Another common case is that a scan_clauses entry is generated from the
     * same EquivalenceClass as some tidqual, and is therefore redundant with
     * it, though not equal.
     *
     * Unlike indexpaths, we don't bother with predicate_implied_by(); the
     * number of cases where it could win are pretty small.
     */
    if list_length(tidquals) == 1 {
        let mut qpqual: *mut List = NIL;
        let mut l: *mut ListCell;

        foreach!(l, scan_clauses, {
            let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, l);

            if (*rinfo).pseudoconstant {
                continue; /* we may drop pseudoconstants here */
            }
            if list_member_ptr(tidquals, rinfo as *const c_void) {
                continue; /* simple duplicate */
            }
            if is_redundant_derived_clause(rinfo, tidquals) {
                continue; /* derived from same EquivalenceClass */
            }
            qpqual = lappend(qpqual, rinfo as *mut c_void);
        });
        scan_clauses = qpqual;
    }

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo lists to bare expressions; ignore pseudoconstants */
    tidquals = extract_actual_clauses(tidquals, false);
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /*
     * If we have multiple tidquals, it's more convenient to remove duplicate
     * scan_clauses after stripping the RestrictInfos.  In this situation,
     * because the tidquals represent OR sub-clauses, they could not have come
     * from EquivalenceClasses so we don't have to worry about matching up
     * non-identical clauses.  On the other hand, because tidpath.c will have
     * extracted those sub-clauses from some OR clause and built its own list,
     * we will certainly not have pointer equality to any scan clause.  So
     * convert the tidquals list to an explicit OR clause and see if we can
     * match it via equal() to any scan clause.
     */
    if list_length(tidquals) > 1 {
        scan_clauses = list_difference(scan_clauses, list_make1(make_orclause(tidquals)));
    }

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).path.param_info.is_null() {
        tidquals = replace_nestloop_params(root, tidquals as *mut Node) as *mut List;
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
    }

    scan_plan = make_tidscan(tlist, scan_clauses, scan_relid, tidquals);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, &raw mut (*best_path).path);

    scan_plan
}

/*
 * create_tidrangescan_plan
 *	 Returns a tidrangescan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_tidrangescan_plan(
    root: *mut PlannerInfo,
    best_path: *mut TidRangePath,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut TidRangeScan {
    let scan_plan: *mut TidRangeScan;
    let scan_relid: Index = (*(*best_path).path.parent).relid;
    let mut tidrangequals: *mut List = (*best_path).tidrangequals;

    /* it should be a base rel... */
    Assert!(scan_relid > 0);
    Assert!((*(*best_path).path.parent).rtekind == RTE_RELATION);

    /*
     * The qpqual list must contain all restrictions not enforced by the
     * tidrangequals list.  tidrangequals has AND semantics, so we can simply
     * remove any qual that appears in it.
     */
    {
        let mut qpqual: *mut List = NIL;
        let mut l: *mut ListCell;

        foreach!(l, scan_clauses, {
            let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, l);

            if (*rinfo).pseudoconstant {
                continue; /* we may drop pseudoconstants here */
            }
            if list_member_ptr(tidrangequals, rinfo as *const c_void) {
                continue; /* simple duplicate */
            }
            qpqual = lappend(qpqual, rinfo as *mut c_void);
        });
        scan_clauses = qpqual;
    }

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo lists to bare expressions; ignore pseudoconstants */
    tidrangequals = extract_actual_clauses(tidrangequals, false);
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).path.param_info.is_null() {
        tidrangequals = replace_nestloop_params(root, tidrangequals as *mut Node) as *mut List;
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
    }

    scan_plan = make_tidrangescan(tlist, scan_clauses, scan_relid, tidrangequals);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, &raw mut (*best_path).path);

    scan_plan
}

/*
 * create_subqueryscan_plan
 *	 Returns a subqueryscan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_subqueryscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut SubqueryScanPath,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut SubqueryScan {
    let scan_plan: *mut SubqueryScan;
    let rel: *mut RelOptInfo = (*best_path).path.parent;
    let scan_relid: Index = (*rel).relid;
    let subplan: *mut Plan;

    /* it should be a subquery base rel... */
    Assert!(scan_relid > 0);
    Assert!((*rel).rtekind == RTE_SUBQUERY);

    /*
     * Recursively create Plan from Path for subquery.  Since we are entering
     * a different planner context (subroot), recurse to create_plan not
     * create_plan_recurse.
     */
    subplan = create_plan((*rel).subroot, (*best_path).subpath);

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /*
     * Replace any outer-relation variables with nestloop params.
     *
     * We must provide nestloop params for both lateral references of the
     * subquery and outer vars in the scan_clauses.  It's better to assign the
     * former first, because that code path requires specific param IDs, while
     * replace_nestloop_params can adapt to the IDs assigned by
     * process_subquery_nestloop_params.  This avoids possibly duplicating
     * nestloop params when the same Var is needed for both reasons.
     */
    if !(*best_path).path.param_info.is_null() {
        process_subquery_nestloop_params(root, (*rel).subplan_params);
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
    }

    scan_plan = make_subqueryscan(tlist, scan_clauses, scan_relid, subplan);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, &raw mut (*best_path).path);

    scan_plan
}

/*
 * create_functionscan_plan
 *	 Returns a functionscan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_functionscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut FunctionScan {
    let scan_plan: *mut FunctionScan;
    let scan_relid: Index = (*(*best_path).parent).relid;
    let rte: *mut RangeTblEntry;
    let mut functions: *mut List;

    /* it should be a function base rel... */
    Assert!(scan_relid > 0);
    rte = planner_rt_fetch(scan_relid, root);
    Assert!((*rte).rtekind == RTE_FUNCTION);
    functions = (*rte).functions;

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
        /* The function expressions could contain nestloop params, too */
        functions = replace_nestloop_params(root, functions as *mut Node) as *mut List;
    }

    scan_plan = make_functionscan(
        tlist,
        scan_clauses,
        scan_relid,
        functions,
        (*rte).funcordinality,
    );

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, best_path);

    scan_plan
}

/*
 * create_tablefuncscan_plan
 *	 Returns a tablefuncscan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_tablefuncscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut TableFuncScan {
    let scan_plan: *mut TableFuncScan;
    let scan_relid: Index = (*(*best_path).parent).relid;
    let rte: *mut RangeTblEntry;
    let mut tablefunc: *mut TableFunc;

    /* it should be a function base rel... */
    Assert!(scan_relid > 0);
    rte = planner_rt_fetch(scan_relid, root);
    Assert!((*rte).rtekind == RTE_TABLEFUNC);
    tablefunc = (*rte).tablefunc;

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
        /* The function expressions could contain nestloop params, too */
        tablefunc = replace_nestloop_params(root, tablefunc as *mut Node) as *mut TableFunc;
    }

    scan_plan = make_tablefuncscan(tlist, scan_clauses, scan_relid, tablefunc);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, best_path);

    scan_plan
}

/*
 * create_valuesscan_plan
 *	 Returns a valuesscan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_valuesscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut ValuesScan {
    let scan_plan: *mut ValuesScan;
    let scan_relid: Index = (*(*best_path).parent).relid;
    let rte: *mut RangeTblEntry;
    let mut values_lists: *mut List;

    /* it should be a values base rel... */
    Assert!(scan_relid > 0);
    rte = planner_rt_fetch(scan_relid, root);
    Assert!((*rte).rtekind == RTE_VALUES);
    values_lists = (*rte).values_lists;

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
        /* The values lists could contain nestloop params, too */
        values_lists = replace_nestloop_params(root, values_lists as *mut Node) as *mut List;
    }

    scan_plan = make_valuesscan(tlist, scan_clauses, scan_relid, values_lists);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, best_path);

    scan_plan
}

/*
 * create_ctescan_plan
 *	 Returns a ctescan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_ctescan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut CteScan {
    pg_func!(create_ctescan_plan);
    let scan_plan: *mut CteScan;
    let scan_relid: Index = (*(*best_path).parent).relid;
    let rte: *mut RangeTblEntry;
    let mut ctesplan: *mut SubPlan = null_mut();
    let plan_id: c_int;
    let cte_param_id: c_int;
    let mut cteroot: *mut PlannerInfo;
    let mut levelsup: Index;
    let mut ndx: c_int;
    let mut lc: *mut ListCell;

    Assert!(scan_relid > 0);
    rte = planner_rt_fetch(scan_relid, root);
    Assert!((*rte).rtekind == RTE_CTE);
    Assert!(!(*rte).self_reference);

    /*
     * Find the referenced CTE, and locate the SubPlan previously made for it.
     */
    levelsup = (*rte).ctelevelsup;
    cteroot = root;
    /* "while (levelsup-- > 0)": levelsup is not read after the loop */
    while levelsup > 0 {
        levelsup -= 1;
        cteroot = (*cteroot).parent_root;
        if cteroot.is_null() {
            /* shouldn't happen */
            elog!(ERROR, "bad levelsup for CTE \"%s\"", (*rte).ctename);
        }
    }

    /*
     * Note: cte_plan_ids can be shorter than cteList, if we are still working
     * on planning the CTEs (ie, this is a side-reference from another CTE).
     * So we mustn't use forboth here.
     */
    ndx = 0;
    foreach!(lc, (*(*cteroot).parse).cteList, {
        let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

        if strcmp((*cte).ctename, (*rte).ctename) == 0 {
            break;
        }
        ndx += 1;
    });
    if lc.is_null() {
        /* shouldn't happen */
        elog!(ERROR, "could not find CTE \"%s\"", (*rte).ctename);
    }
    if ndx >= list_length((*cteroot).cte_plan_ids) {
        elog!(ERROR, "could not find plan for CTE \"%s\"", (*rte).ctename);
    }
    plan_id = list_nth_int((*cteroot).cte_plan_ids, ndx);
    if plan_id <= 0 {
        elog!(ERROR, "no plan was made for CTE \"%s\"", (*rte).ctename);
    }
    foreach!(lc, (*cteroot).init_plans, {
        ctesplan = *lfirst(lc) as *mut SubPlan;
        if (*ctesplan).plan_id == plan_id {
            break;
        }
    });
    if lc.is_null() {
        /* shouldn't happen */
        elog!(ERROR, "could not find plan for CTE \"%s\"", (*rte).ctename);
    }

    /*
     * We need the CTE param ID, which is the sole member of the SubPlan's
     * setParam list.
     */
    cte_param_id = *linitial_int((*ctesplan).setParam);

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
    }

    scan_plan = make_ctescan(tlist, scan_clauses, scan_relid, plan_id, cte_param_id);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, best_path);

    scan_plan
}

/*
 * create_namedtuplestorescan_plan
 *	 Returns a tuplestorescan plan for the base relation scanned by
 *	'best_path' with restriction clauses 'scan_clauses' and targetlist
 *	'tlist'.
 */
unsafe fn create_namedtuplestorescan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut NamedTuplestoreScan {
    let scan_plan: *mut NamedTuplestoreScan;
    let scan_relid: Index = (*(*best_path).parent).relid;
    let rte: *mut RangeTblEntry;

    Assert!(scan_relid > 0);
    rte = planner_rt_fetch(scan_relid, root);
    Assert!((*rte).rtekind == RTE_NAMEDTUPLESTORE);

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
    }

    scan_plan = make_namedtuplestorescan(tlist, scan_clauses, scan_relid, (*rte).enrname);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, best_path);

    scan_plan
}

/*
 * create_resultscan_plan
 *	 Returns a Result plan for the RTE_RESULT base relation scanned by
 *	'best_path' with restriction clauses 'scan_clauses' and targetlist
 *	'tlist'.
 */
unsafe fn create_resultscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut Result {
    let scan_plan: *mut Result;
    let scan_relid: Index = (*(*best_path).parent).relid;
    let rte: *mut RangeTblEntry; /* PG_USED_FOR_ASSERTS_ONLY */

    Assert!(scan_relid > 0);
    rte = planner_rt_fetch(scan_relid, root);
    Assert!((*rte).rtekind == RTE_RESULT);

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
    }

    scan_plan = make_one_row_result(tlist, scan_clauses as *mut Node, (*best_path).parent);

    copy_generic_path_info(&raw mut (*scan_plan).plan, best_path);

    scan_plan
}

/*
 * create_worktablescan_plan
 *	 Returns a worktablescan plan for the base relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_worktablescan_plan(
    root: *mut PlannerInfo,
    best_path: *mut Path,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut WorkTableScan {
    pg_func!(create_worktablescan_plan);
    let scan_plan: *mut WorkTableScan;
    let scan_relid: Index = (*(*best_path).parent).relid;
    let rte: *mut RangeTblEntry;
    let mut levelsup: Index;
    let mut cteroot: *mut PlannerInfo;

    Assert!(scan_relid > 0);
    rte = planner_rt_fetch(scan_relid, root);
    Assert!((*rte).rtekind == RTE_CTE);
    Assert!((*rte).self_reference);

    /*
     * We need to find the worktable param ID, which is in the plan level
     * that's processing the recursive UNION, which is one level *below* where
     * the CTE comes from.
     */
    levelsup = (*rte).ctelevelsup;
    if levelsup == 0 {
        /* shouldn't happen */
        elog!(ERROR, "bad levelsup for CTE \"%s\"", (*rte).ctename);
    }
    levelsup -= 1;
    cteroot = root;
    /* "while (levelsup-- > 0)": levelsup is not read after the loop */
    while levelsup > 0 {
        levelsup -= 1;
        cteroot = (*cteroot).parent_root;
        if cteroot.is_null() {
            /* shouldn't happen */
            elog!(ERROR, "bad levelsup for CTE \"%s\"", (*rte).ctename);
        }
    }
    if (*cteroot).wt_param_id < 0 {
        /* shouldn't happen */
        elog!(
            ERROR,
            "could not find param ID for CTE \"%s\"",
            (*rte).ctename
        );
    }

    /* Sort clauses into best execution order */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /* Reduce RestrictInfo list to bare expressions; ignore pseudoconstants */
    scan_clauses = extract_actual_clauses(scan_clauses, false);

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).param_info.is_null() {
        scan_clauses = replace_nestloop_params(root, scan_clauses as *mut Node) as *mut List;
    }

    scan_plan = make_worktablescan(tlist, scan_clauses, scan_relid, (*cteroot).wt_param_id);

    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, best_path);

    scan_plan
}

/*
 * create_foreignscan_plan
 *	 Returns a foreignscan plan for the relation scanned by 'best_path'
 *	 with restriction clauses 'scan_clauses' and targetlist 'tlist'.
 */
unsafe fn create_foreignscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut ForeignPath,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut ForeignScan {
    let scan_plan: *mut ForeignScan;
    let rel: *mut RelOptInfo = (*best_path).path.parent;
    let scan_relid: Index = (*rel).relid;
    let mut rel_oid: Oid = InvalidOid;
    let mut outer_plan: *mut Plan = null_mut();

    Assert!(!(*rel).fdwroutine.is_null());

    /* transform the child path if any */
    if !(*best_path).fdw_outerpath.is_null() {
        outer_plan = create_plan_recurse(root, (*best_path).fdw_outerpath, CP_EXACT_TLIST);
    }

    /*
     * If we're scanning a base relation, fetch its OID.  (Irrelevant if
     * scanning a join relation.)
     */
    if scan_relid > 0 {
        let rte: *mut RangeTblEntry;

        Assert!((*rel).rtekind == RTE_RELATION);
        rte = planner_rt_fetch(scan_relid, root);
        Assert!((*rte).rtekind == RTE_RELATION);
        rel_oid = (*rte).relid;
    }

    /*
     * Sort clauses into best execution order.  We do this first since the FDW
     * might have more info than we do and wish to adjust the ordering.
     */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /*
     * Let the FDW perform its processing on the restriction clauses and
     * generate the plan node.  Note that the FDW might remove restriction
     * clauses that it intends to execute remotely, or even add more (if it
     * has selected some join clauses for remote use but also wants them
     * rechecked locally).
     */
    scan_plan = (*(*rel).fdwroutine).GetForeignPlan.unwrap_unchecked()(
        root,
        rel,
        rel_oid,
        best_path,
        tlist,
        scan_clauses,
        outer_plan,
    );

    /* Copy cost data from Path to Plan; no need to make FDW do this */
    copy_generic_path_info(&raw mut (*scan_plan).scan.plan, &raw mut (*best_path).path);

    /* Copy user OID to access as; likewise no need to make FDW do this */
    (*scan_plan).checkAsUser = (*rel).userid;

    /* Copy foreign server OID; likewise, no need to make FDW do this */
    (*scan_plan).fs_server = (*rel).serverid;

    /*
     * Likewise, copy the relids that are represented by this foreign scan. An
     * upper rel doesn't have relids set, but it covers all the relations
     * participating in the underlying scan/join, so use root->all_query_rels.
     */
    if (*rel).reloptkind == RELOPT_UPPER_REL {
        (*scan_plan).fs_relids = (*root).all_query_rels;
    } else {
        (*scan_plan).fs_relids = (*(*best_path).path.parent).relids;
    }

    /*
     * Join relid sets include relevant outer joins, but FDWs may need to know
     * which are the included base rels.  That's a bit tedious to get without
     * access to the plan-time data structures, so compute it here.
     */
    (*scan_plan).fs_base_relids = bms_difference((*scan_plan).fs_relids, (*root).outer_join_rels);

    /*
     * If this is a foreign join, and to make it valid to push down we had to
     * assume that the current user is the same as some user explicitly named
     * in the query, mark the finished plan as depending on the current user.
     */
    if (*rel).useridiscurrent {
        (*(*root).glob).dependsOnRole = true;
    }

    /*
     * Replace any outer-relation variables with nestloop params in the qual,
     * fdw_exprs and fdw_recheck_quals expressions.  We do this last so that
     * the FDW doesn't have to be involved.  (Note that parts of fdw_exprs or
     * fdw_recheck_quals could have come from join clauses, so doing this
     * beforehand on the scan_clauses wouldn't work.)  We assume
     * fdw_scan_tlist contains no such variables.
     */
    if !(*best_path).path.param_info.is_null() {
        (*scan_plan).scan.plan.qual =
            replace_nestloop_params(root, (*scan_plan).scan.plan.qual as *mut Node) as *mut List;
        (*scan_plan).fdw_exprs =
            replace_nestloop_params(root, (*scan_plan).fdw_exprs as *mut Node) as *mut List;
        (*scan_plan).fdw_recheck_quals =
            replace_nestloop_params(root, (*scan_plan).fdw_recheck_quals as *mut Node) as *mut List;
    }

    /*
     * If rel is a base relation, detect whether any system columns are
     * requested from the rel.  (If rel is a join relation, rel->relid will be
     * 0, but there can be no Var with relid 0 in the rel's targetlist or the
     * restriction clauses, so we skip this in that case.  Note that any such
     * columns in base relations that were joined are assumed to be contained
     * in fdw_scan_tlist.)	This is a bit of a kluge and might go away
     * someday, so we intentionally leave it out of the API presented to FDWs.
     */
    (*scan_plan).fsSystemCol = false;
    if scan_relid > 0 {
        let mut attrs_used: *mut Bitmapset = null_mut();
        let mut lc: *mut ListCell;
        let mut i: c_int;

        /*
         * First, examine all the attributes needed for joins or final output.
         * Note: we must look at rel's targetlist, not the attr_needed data,
         * because attr_needed isn't computed for inheritance child rels.
         */
        pull_varattnos(
            (*(*rel).reltarget).exprs as *mut Node,
            scan_relid,
            &raw mut attrs_used,
        );

        /* Add all the attributes used by restriction clauses. */
        foreach!(lc, (*rel).baserestrictinfo, {
            let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;

            pull_varattnos(
                (*rinfo).clause as *mut Node,
                scan_relid,
                &raw mut attrs_used,
            );
        });

        /* Now, are any system columns requested from rel? */
        i = FirstLowInvalidHeapAttributeNumber + 1;
        while i < 0 {
            if bms_is_member(i - FirstLowInvalidHeapAttributeNumber, attrs_used) {
                (*scan_plan).fsSystemCol = true;
                break;
            }
            i += 1;
        }

        bms_free(attrs_used);
    }

    scan_plan
}

/*
 * create_customscan_plan
 *
 * Transform a CustomPath into a Plan.
 */
unsafe fn create_customscan_plan(
    root: *mut PlannerInfo,
    best_path: *mut CustomPath,
    tlist: *mut List,
    mut scan_clauses: *mut List,
) -> *mut CustomScan {
    let cplan: *mut CustomScan;
    let rel: *mut RelOptInfo = (*best_path).path.parent;
    let mut custom_plans: *mut List = NIL;
    let mut lc: *mut ListCell;

    /* Recursively transform child paths. */
    foreach!(lc, (*best_path).custom_paths, {
        let plan: *mut Plan = create_plan_recurse(root, *lfirst(lc) as *mut Path, CP_EXACT_TLIST);

        custom_plans = lappend(custom_plans, plan as *mut c_void);
    });

    /*
     * Sort clauses into the best execution order, although custom-scan
     * provider can reorder them again.
     */
    scan_clauses = order_qual_clauses(root, scan_clauses);

    /*
     * Invoke custom plan provider to create the Plan node represented by the
     * CustomPath.
     */
    cplan = castNode::<CustomScan, Plan>(
        T_CustomScan,
        (*(*best_path).methods).PlanCustomPath.unwrap_unchecked()(
            root,
            rel,
            best_path,
            tlist,
            scan_clauses,
            custom_plans,
        ),
    );

    /*
     * Copy cost data from Path to Plan; no need to make custom-plan providers
     * do this
     */
    copy_generic_path_info(&raw mut (*cplan).scan.plan, &raw mut (*best_path).path);

    /* Likewise, copy the relids that are represented by this custom scan */
    (*cplan).custom_relids = (*(*best_path).path.parent).relids;

    /*
     * Replace any outer-relation variables with nestloop params in the qual
     * and custom_exprs expressions.  We do this last so that the custom-plan
     * provider doesn't have to be involved.  (Note that parts of custom_exprs
     * could have come from join clauses, so doing this beforehand on the
     * scan_clauses wouldn't work.)  We assume custom_scan_tlist contains no
     * such variables.
     */
    if !(*best_path).path.param_info.is_null() {
        (*cplan).scan.plan.qual =
            replace_nestloop_params(root, (*cplan).scan.plan.qual as *mut Node) as *mut List;
        (*cplan).custom_exprs =
            replace_nestloop_params(root, (*cplan).custom_exprs as *mut Node) as *mut List;
    }

    cplan
}

/*****************************************************************************
 *
 *	JOIN METHODS
 *
 *****************************************************************************/

unsafe fn create_nestloop_plan(root: *mut PlannerInfo, best_path: *mut NestPath) -> *mut NestLoop {
    let join_plan: *mut NestLoop;
    let mut outer_plan: *mut Plan;
    let inner_plan: *mut Plan;
    let mut outerrelids: Relids;
    let mut req_outer: Relids;
    let tlist: *mut List = build_path_tlist(root, &raw mut (*best_path).jpath.path);
    let mut joinrestrictclauses: *mut List = (*best_path).jpath.joinrestrictinfo;
    /* uninitialized in the C; set by extract_actual_join_clauses or below */
    let mut joinclauses: *mut List = null_mut();
    let mut otherclauses: *mut List = null_mut();
    let nestParams: *mut List;
    let mut outer_tlist: *mut List;
    let mut outer_parallel_safe: bool;
    let saveOuterRels: Relids = (*root).curOuterRels;
    let mut lc: *mut ListCell;

    /*
     * If the inner path is parameterized by the topmost parent of the outer
     * rel rather than the outer rel itself, fix that.  (Nothing happens here
     * if it is not so parameterized.)
     */
    (*best_path).jpath.innerjoinpath = reparameterize_path_by_child(
        root,
        (*best_path).jpath.innerjoinpath,
        (*(*best_path).jpath.outerjoinpath).parent,
    );

    /*
     * Failure here probably means that reparameterize_path_by_child() is not
     * in sync with path_is_reparameterizable_by_child().
     */
    Assert!(!(*best_path).jpath.innerjoinpath.is_null());

    /* NestLoop can project, so no need to be picky about child tlists */
    outer_plan = create_plan_recurse(root, (*best_path).jpath.outerjoinpath, 0);

    /*
     * Include the outer relids in curOuterRels while building the inner side.
     * If the outer rel is a child rel, also include its top parent's relids.
     * We need both forms, since Vars in the inner side refer to the child rel
     * while PlaceHolderInfo.ph_eval_at is expressed in terms of top parent
     * rels.
     */
    outerrelids = (*(*(*best_path).jpath.outerjoinpath).parent).relids;
    if !(*(*(*best_path).jpath.outerjoinpath).parent)
        .top_parent_relids
        .is_null()
    {
        outerrelids = bms_union(
            outerrelids,
            (*(*(*best_path).jpath.outerjoinpath).parent).top_parent_relids,
        );
    }
    (*root).curOuterRels = bms_union((*root).curOuterRels, outerrelids);

    inner_plan = create_plan_recurse(root, (*best_path).jpath.innerjoinpath, 0);

    /* Restore curOuterRels */
    bms_free((*root).curOuterRels);
    (*root).curOuterRels = saveOuterRels;

    /* Sort join qual clauses into best execution order */
    joinrestrictclauses = order_qual_clauses(root, joinrestrictclauses);

    /* Get the join qual clauses (in plain expression form) */
    /* Any pseudoconstant clauses are ignored here */
    if IS_OUTER_JOIN((*best_path).jpath.jointype) {
        extract_actual_join_clauses(
            joinrestrictclauses,
            (*(*best_path).jpath.path.parent).relids,
            &raw mut joinclauses,
            &raw mut otherclauses,
        );
    } else {
        /* We can treat all clauses alike for an inner join */
        joinclauses = extract_actual_clauses(joinrestrictclauses, false);
        otherclauses = NIL;
    }

    /* Replace any outer-relation variables with nestloop params */
    if !(*best_path).jpath.path.param_info.is_null() {
        joinclauses = replace_nestloop_params(root, joinclauses as *mut Node) as *mut List;
        otherclauses = replace_nestloop_params(root, otherclauses as *mut Node) as *mut List;
    }

    /*
     * The required-outer set may contain child rels if this path has been
     * reparameterized by an upper child join.  Include their top parents'
     * relids too, so that we can match both Vars referring to the child rels
     * and PlaceHolderVars whose PlaceHolderInfo.ph_eval_at is expressed in
     * terms of top parent rels.
     */
    req_outer = PATH_REQ_OUTER(best_path as *mut Path);
    if !req_outer.is_null() {
        let mut rti: c_int = -1;

        loop {
            rti = bms_next_member(req_outer, rti);
            if rti < 0 {
                break;
            }
            let rel: *mut RelOptInfo = find_base_rel_ignore_join(root, rti);

            if !rel.is_null() && !(*rel).top_parent_relids.is_null() {
                req_outer = bms_union(req_outer, (*rel).top_parent_relids);
            }
        }
    }

    /*
     * Required-outer sets can lack outer-join relids that appear in
     * ph_eval_at (see create_lateral_join_info), so add the outer joins
     * already computed in the rels supplying our parameters.
     */
    req_outer = bms_union(
        req_outer,
        bms_intersect((*root).curOuterRels, (*root).outer_join_rels),
    );

    /*
     * Identify any nestloop parameters that should be supplied by this join
     * node, and remove them from root->curOuterParams.
     */
    nestParams = identify_current_nestloop_params(root, outerrelids, req_outer);

    /*
     * While nestloop parameters that are Vars had better be available from
     * the outer_plan already, there are edge cases where nestloop parameters
     * that are PHVs won't be.  In such cases we must add them to the
     * outer_plan's tlist, since the executor's NestLoopParam machinery
     * requires the params to be simple outer-Var references to that tlist.
     * (This is cheating a little bit, because the outer path's required-outer
     * relids might not be enough to allow evaluating such a PHV.  But in
     * practice, if we could have evaluated the PHV at the nestloop node, we
     * can do so in the outer plan too.)
     */
    outer_tlist = (*outer_plan).targetlist;
    outer_parallel_safe = (*outer_plan).parallel_safe;
    foreach!(lc, nestParams, {
        let nlp: *mut NestLoopParam = *lfirst(lc) as *mut NestLoopParam;
        let phv: *mut PlaceHolderVar;
        let tle: *mut TargetEntry;

        if IsA((*nlp).paramval, T_Var) {
            continue; /* nothing to do for simple Vars */
        }
        /* Otherwise it must be a PHV */
        phv = castNode::<PlaceHolderVar, Var>(T_PlaceHolderVar, (*nlp).paramval);

        if !tlist_member(phv as *mut Expr, outer_tlist).is_null() {
            continue; /* already available */
        }

        /*
         * It's possible that nestloop parameter PHVs selected to evaluate
         * here contain references to surviving root->curOuterParams items
         * (that is, they reference values that will be supplied by some
         * higher-level nestloop).  Those need to be converted to Params now.
         * Note: it's safe to do this after the tlist_member() check, because
         * equal() won't pay attention to phv->phexpr.
         */
        (*phv).phexpr = replace_nestloop_params(root, (*phv).phexpr as *mut Node) as *mut Expr;

        /* Make a shallow copy of outer_tlist, if we didn't already */
        if outer_tlist == (*outer_plan).targetlist {
            outer_tlist = list_copy(outer_tlist);
        }
        /* ... and add the needed expression */
        tle = makeTargetEntry(
            copyObject(phv) as *mut Expr,
            (list_length(outer_tlist) + 1) as AttrNumber,
            null_mut(),
            true,
        );
        outer_tlist = lappend(outer_tlist, tle as *mut c_void);
        /* ... and track whether tlist is (still) parallel-safe */
        if outer_parallel_safe {
            outer_parallel_safe = is_parallel_safe(root, phv as *mut Node);
        }
    });
    if outer_tlist != (*outer_plan).targetlist {
        outer_plan = change_plan_targetlist(outer_plan, outer_tlist, outer_parallel_safe);
    }

    /* And finally, we can build the join plan node */
    join_plan = make_nestloop(
        tlist,
        joinclauses,
        otherclauses,
        nestParams,
        outer_plan,
        inner_plan,
        (*best_path).jpath.jointype,
        (*best_path).jpath.inner_unique,
    );

    copy_generic_path_info(
        &raw mut (*join_plan).join.plan,
        &raw mut (*best_path).jpath.path,
    );

    join_plan
}

unsafe fn create_mergejoin_plan(
    root: *mut PlannerInfo,
    best_path: *mut MergePath,
) -> *mut MergeJoin {
    pg_func!(create_mergejoin_plan);
    let join_plan: *mut MergeJoin;
    let mut outer_plan: *mut Plan;
    let mut inner_plan: *mut Plan;
    let tlist: *mut List = build_path_tlist(root, &raw mut (*best_path).jpath.path);
    let mut joinclauses: *mut List;
    /* uninitialized in the C; set by extract_actual_join_clauses or below */
    let mut otherclauses: *mut List = null_mut();
    let mut mergeclauses: *mut List;
    let outerpathkeys: *mut List;
    let innerpathkeys: *mut List;
    let nClauses: c_int;
    let mergefamilies: *mut Oid;
    let mergecollations: *mut Oid;
    let mergereversals: *mut bool;
    let mergenullsfirst: *mut bool;
    let mut opathkey: *mut PathKey;
    let mut opeclass: *mut EquivalenceClass;
    let mut i: c_int;
    let mut lc: *mut ListCell;
    let mut lop: *mut ListCell;
    let mut lip: *mut ListCell;
    let outer_path: *mut Path = (*best_path).jpath.outerjoinpath;
    let inner_path: *mut Path = (*best_path).jpath.innerjoinpath;

    /*
     * MergeJoin can project, so we don't have to demand exact tlists from the
     * inputs.  However, if we're intending to sort an input's result, it's
     * best to request a small tlist so we aren't sorting more data than
     * necessary.
     */
    outer_plan = create_plan_recurse(
        root,
        (*best_path).jpath.outerjoinpath,
        if !(*best_path).outersortkeys.is_null() {
            CP_SMALL_TLIST
        } else {
            0
        },
    );

    inner_plan = create_plan_recurse(
        root,
        (*best_path).jpath.innerjoinpath,
        if !(*best_path).innersortkeys.is_null() {
            CP_SMALL_TLIST
        } else {
            0
        },
    );

    /* Sort join qual clauses into best execution order */
    /* NB: do NOT reorder the mergeclauses */
    joinclauses = order_qual_clauses(root, (*best_path).jpath.joinrestrictinfo);

    /* Get the join qual clauses (in plain expression form) */
    /* Any pseudoconstant clauses are ignored here */
    if IS_OUTER_JOIN((*best_path).jpath.jointype) {
        extract_actual_join_clauses(
            joinclauses,
            (*(*best_path).jpath.path.parent).relids,
            &raw mut joinclauses,
            &raw mut otherclauses,
        );
    } else {
        /* We can treat all clauses alike for an inner join */
        joinclauses = extract_actual_clauses(joinclauses, false);
        otherclauses = NIL;
    }

    /*
     * Remove the mergeclauses from the list of join qual clauses, leaving the
     * list of quals that must be checked as qpquals.
     */
    mergeclauses = get_actual_clauses((*best_path).path_mergeclauses);
    joinclauses = list_difference(joinclauses, mergeclauses);

    /*
     * Replace any outer-relation variables with nestloop params.  There
     * should not be any in the mergeclauses.
     */
    if !(*best_path).jpath.path.param_info.is_null() {
        joinclauses = replace_nestloop_params(root, joinclauses as *mut Node) as *mut List;
        otherclauses = replace_nestloop_params(root, otherclauses as *mut Node) as *mut List;
    }

    /*
     * Rearrange mergeclauses, if needed, so that the outer variable is always
     * on the left; mark the mergeclause restrictinfos with correct
     * outer_is_left status.
     */
    mergeclauses = get_switched_clauses(
        (*best_path).path_mergeclauses,
        (*(*(*best_path).jpath.outerjoinpath).parent).relids,
    );

    /*
     * Create explicit sort nodes for the outer and inner paths if necessary.
     */
    if !(*best_path).outersortkeys.is_null() {
        let outer_relids: Relids = (*(*outer_path).parent).relids;
        let sort_plan: *mut Plan;

        /*
         * We can assert that the outer path is not already ordered
         * appropriately for the mergejoin; otherwise, outersortkeys would
         * have been set to NIL.
         */
        Assert!(!pathkeys_contained_in(
            (*best_path).outersortkeys,
            (*outer_path).pathkeys
        ));

        /*
         * We choose to use incremental sort if it is enabled and there are
         * presorted keys; otherwise we use full sort.
         */
        if enable_incremental_sort && (*best_path).outer_presorted_keys > 0 {
            sort_plan = make_incrementalsort_from_pathkeys(
                root,
                outer_plan,
                (*best_path).outersortkeys,
                outer_relids,
                (*best_path).outer_presorted_keys,
            ) as *mut Plan;

            label_incrementalsort_with_costsize(
                root,
                sort_plan as *mut IncrementalSort,
                (*best_path).outersortkeys,
                -1.0,
            );
        } else {
            sort_plan =
                make_sort_from_pathkeys(root, outer_plan, (*best_path).outersortkeys, outer_relids)
                    as *mut Plan;

            label_sort_with_costsize(root, sort_plan as *mut Sort, -1.0);
        }

        outer_plan = sort_plan;
        outerpathkeys = (*best_path).outersortkeys;
    } else {
        outerpathkeys = (*(*best_path).jpath.outerjoinpath).pathkeys;
    }

    if !(*best_path).innersortkeys.is_null() {
        /*
         * We do not consider incremental sort for inner path, because
         * incremental sort does not support mark/restore.
         */

        let inner_relids: Relids = (*(*inner_path).parent).relids;
        let sort: *mut Sort;

        /*
         * We can assert that the inner path is not already ordered
         * appropriately for the mergejoin; otherwise, innersortkeys would
         * have been set to NIL.
         */
        Assert!(!pathkeys_contained_in(
            (*best_path).innersortkeys,
            (*inner_path).pathkeys
        ));

        sort = make_sort_from_pathkeys(root, inner_plan, (*best_path).innersortkeys, inner_relids);

        label_sort_with_costsize(root, sort, -1.0);
        inner_plan = sort as *mut Plan;
        innerpathkeys = (*best_path).innersortkeys;
    } else {
        innerpathkeys = (*(*best_path).jpath.innerjoinpath).pathkeys;
    }

    /*
     * If specified, add a materialize node to shield the inner plan from the
     * need to handle mark/restore.
     */
    if (*best_path).materialize_inner {
        let matplan: *mut Plan = make_material(inner_plan) as *mut Plan;

        /*
         * We assume the materialize will not spill to disk, and therefore
         * charge just cpu_operator_cost per tuple.  (Keep this estimate in
         * sync with final_cost_mergejoin.)
         */
        copy_plan_costsize(matplan, inner_plan);
        (*matplan).total_cost += cpu_operator_cost * (*matplan).plan_rows;

        inner_plan = matplan;
    }

    /*
     * Compute the opfamily/collation/strategy/nullsfirst arrays needed by the
     * executor.  The information is in the pathkeys for the two inputs, but
     * we need to be careful about the possibility of mergeclauses sharing a
     * pathkey, as well as the possibility that the inner pathkeys are not in
     * an order matching the mergeclauses.
     */
    nClauses = list_length(mergeclauses);
    Assert!(nClauses == list_length((*best_path).path_mergeclauses));
    mergefamilies = palloc((nClauses as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    mergecollations = palloc((nClauses as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    mergereversals = palloc((nClauses as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    mergenullsfirst = palloc((nClauses as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    opathkey = null_mut();
    opeclass = null_mut();
    lop = list_head(outerpathkeys);
    lip = list_head(innerpathkeys);
    i = 0;
    foreach!(lc, (*best_path).path_mergeclauses, {
        let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, lc);
        let oeclass: *mut EquivalenceClass;
        let ieclass: *mut EquivalenceClass;
        let mut ipathkey: *mut PathKey = null_mut();
        let mut ipeclass: *mut EquivalenceClass = null_mut();
        let mut first_inner_match: bool = false;

        /* fetch outer/inner eclass from mergeclause */
        if (*rinfo).outer_is_left {
            oeclass = (*rinfo).left_ec;
            ieclass = (*rinfo).right_ec;
        } else {
            oeclass = (*rinfo).right_ec;
            ieclass = (*rinfo).left_ec;
        }
        Assert!(!oeclass.is_null());
        Assert!(!ieclass.is_null());

        /*
         * We must identify the pathkey elements associated with this clause
         * by matching the eclasses (which should give a unique match, since
         * the pathkey lists should be canonical).  In typical cases the merge
         * clauses are one-to-one with the pathkeys, but when dealing with
         * partially redundant query conditions, things are more complicated.
         *
         * lop and lip reference the first as-yet-unmatched pathkey elements.
         * If they're NULL then all pathkey elements have been matched.
         *
         * The ordering of the outer pathkeys should match the mergeclauses,
         * by construction (see find_mergeclauses_for_outer_pathkeys()). There
         * could be more than one mergeclause for the same outer pathkey, but
         * no pathkey may be entirely skipped over.
         */
        if oeclass != opeclass {
            /* multiple matches are not interesting */
            /* doesn't match the current opathkey, so must match the next */
            if lop.is_null() {
                elog!(ERROR, "outer pathkeys do not match mergeclauses");
            }
            opathkey = *lfirst(lop) as *mut PathKey;
            opeclass = (*opathkey).pk_eclass;
            lop = lnext(outerpathkeys, lop);
            if oeclass != opeclass {
                elog!(ERROR, "outer pathkeys do not match mergeclauses");
            }
        }

        /*
         * The inner pathkeys likewise should not have skipped-over keys, but
         * it's possible for a mergeclause to reference some earlier inner
         * pathkey if we had redundant pathkeys.  For example we might have
         * mergeclauses like "o.a = i.x AND o.b = i.y AND o.c = i.x".  The
         * implied inner ordering is then "ORDER BY x, y, x", but the pathkey
         * mechanism drops the second sort by x as redundant, and this code
         * must cope.
         *
         * It's also possible for the implied inner-rel ordering to be like
         * "ORDER BY x, y, x DESC".  We still drop the second instance of x as
         * redundant; but this means that the sort ordering of a redundant
         * inner pathkey should not be considered significant.  So we must
         * detect whether this is the first clause matching an inner pathkey.
         */
        if !lip.is_null() {
            ipathkey = *lfirst(lip) as *mut PathKey;
            ipeclass = (*ipathkey).pk_eclass;
            if ieclass == ipeclass {
                /* successful first match to this inner pathkey */
                lip = lnext(innerpathkeys, lip);
                first_inner_match = true;
            }
        }
        if !first_inner_match {
            /* redundant clause ... must match something before lip */
            let mut l2: *mut ListCell;

            foreach!(l2, innerpathkeys, {
                if l2 == lip {
                    break;
                }
                ipathkey = *lfirst(l2) as *mut PathKey;
                ipeclass = (*ipathkey).pk_eclass;
                if ieclass == ipeclass {
                    break;
                }
            });
            if ieclass != ipeclass {
                elog!(ERROR, "inner pathkeys do not match mergeclauses");
            }
        }

        /*
         * The pathkeys should always match each other as to opfamily and
         * collation (which affect equality), but if we're considering a
         * redundant inner pathkey, its sort ordering might not match.  In
         * such cases we may ignore the inner pathkey's sort ordering and use
         * the outer's.  (In effect, we're lying to the executor about the
         * sort direction of this inner column, but it does not matter since
         * the run-time row comparisons would only reach this column when
         * there's equality for the earlier column containing the same eclass.
         * There could be only one value in this column for the range of inner
         * rows having a given value in the earlier column, so it does not
         * matter which way we imagine this column to be ordered.)  But a
         * non-redundant inner pathkey had better match outer's ordering too.
         */
        if (*opathkey).pk_opfamily != (*ipathkey).pk_opfamily
            || (*(*opathkey).pk_eclass).ec_collation != (*(*ipathkey).pk_eclass).ec_collation
        {
            elog!(ERROR, "left and right pathkeys do not match in mergejoin");
        }
        if first_inner_match
            && ((*opathkey).pk_cmptype != (*ipathkey).pk_cmptype
                || (*opathkey).pk_nulls_first != (*ipathkey).pk_nulls_first)
        {
            elog!(ERROR, "left and right pathkeys do not match in mergejoin");
        }

        /* OK, save info for executor */
        *mergefamilies.offset(i as isize) = (*opathkey).pk_opfamily;
        *mergecollations.offset(i as isize) = (*(*opathkey).pk_eclass).ec_collation;
        /* "(opathkey->pk_cmptype == COMPARE_GT ? true : false)" */
        *mergereversals.offset(i as isize) = (*opathkey).pk_cmptype == COMPARE_GT;
        *mergenullsfirst.offset(i as isize) = (*opathkey).pk_nulls_first;
        i += 1;
    });

    /*
     * Note: it is not an error if we have additional pathkey elements (i.e.,
     * lop or lip isn't NULL here).  The input paths might be better-sorted
     * than we need for the current mergejoin.
     */

    /*
     * Now we can build the mergejoin node.
     */
    join_plan = make_mergejoin(
        tlist,
        joinclauses,
        otherclauses,
        mergeclauses,
        mergefamilies,
        mergecollations,
        mergereversals,
        mergenullsfirst,
        outer_plan,
        inner_plan,
        (*best_path).jpath.jointype,
        (*best_path).jpath.inner_unique,
        (*best_path).skip_mark_restore,
    );

    /* Costs of sort and material steps are included in path cost already */
    copy_generic_path_info(
        &raw mut (*join_plan).join.plan,
        &raw mut (*best_path).jpath.path,
    );

    join_plan
}

unsafe fn create_hashjoin_plan(root: *mut PlannerInfo, best_path: *mut HashPath) -> *mut HashJoin {
    let join_plan: *mut HashJoin;
    let hash_plan: *mut Hash;
    let outer_plan: *mut Plan;
    let inner_plan: *mut Plan;
    let tlist: *mut List = build_path_tlist(root, &raw mut (*best_path).jpath.path);
    let mut joinclauses: *mut List;
    /* uninitialized in the C; set by extract_actual_join_clauses or below */
    let mut otherclauses: *mut List = null_mut();
    let mut hashclauses: *mut List;
    let mut hashoperators: *mut List = NIL;
    let mut hashcollations: *mut List = NIL;
    let mut inner_hashkeys: *mut List = NIL;
    let mut outer_hashkeys: *mut List = NIL;
    let mut skewTable: Oid = InvalidOid;
    let mut skewColumn: AttrNumber = InvalidAttrNumber as AttrNumber;
    let mut skewInherit: bool = false;
    let mut lc: *mut ListCell;

    /*
     * HashJoin can project, so we don't have to demand exact tlists from the
     * inputs.  However, it's best to request a small tlist from the inner
     * side, so that we aren't storing more data than necessary.  Likewise, if
     * we anticipate batching, request a small tlist from the outer side so
     * that we don't put extra data in the outer batch files.
     */
    outer_plan = create_plan_recurse(
        root,
        (*best_path).jpath.outerjoinpath,
        if (*best_path).num_batches > 1 {
            CP_SMALL_TLIST
        } else {
            0
        },
    );

    inner_plan = create_plan_recurse(root, (*best_path).jpath.innerjoinpath, CP_SMALL_TLIST);

    /* Sort join qual clauses into best execution order */
    joinclauses = order_qual_clauses(root, (*best_path).jpath.joinrestrictinfo);
    /* There's no point in sorting the hash clauses ... */

    /* Get the join qual clauses (in plain expression form) */
    /* Any pseudoconstant clauses are ignored here */
    if IS_OUTER_JOIN((*best_path).jpath.jointype) {
        extract_actual_join_clauses(
            joinclauses,
            (*(*best_path).jpath.path.parent).relids,
            &raw mut joinclauses,
            &raw mut otherclauses,
        );
    } else {
        /* We can treat all clauses alike for an inner join */
        joinclauses = extract_actual_clauses(joinclauses, false);
        otherclauses = NIL;
    }

    /*
     * Remove the hashclauses from the list of join qual clauses, leaving the
     * list of quals that must be checked as qpquals.
     */
    hashclauses = get_actual_clauses((*best_path).path_hashclauses);
    joinclauses = list_difference(joinclauses, hashclauses);

    /*
     * Replace any outer-relation variables with nestloop params.  There
     * should not be any in the hashclauses.
     */
    if !(*best_path).jpath.path.param_info.is_null() {
        joinclauses = replace_nestloop_params(root, joinclauses as *mut Node) as *mut List;
        otherclauses = replace_nestloop_params(root, otherclauses as *mut Node) as *mut List;
    }

    /*
     * Rearrange hashclauses, if needed, so that the outer variable is always
     * on the left.
     */
    hashclauses = get_switched_clauses(
        (*best_path).path_hashclauses,
        (*(*(*best_path).jpath.outerjoinpath).parent).relids,
    );

    /*
     * If there is a single join clause and we can identify the outer variable
     * as a simple column reference, supply its identity for possible use in
     * skew optimization.  (Note: in principle we could do skew optimization
     * with multiple join clauses, but we'd have to be able to determine the
     * most common combinations of outer values, which we don't currently have
     * enough stats for.)
     */
    if list_length(hashclauses) == 1 {
        let clause: *mut OpExpr = *linitial(hashclauses) as *mut OpExpr;
        let mut node: *mut Node;

        Assert!(is_opclause(clause));
        node = *linitial((*clause).args) as *mut Node;
        if IsA(node, T_RelabelType) {
            node = (*(node as *mut RelabelType)).arg as *mut Node;
        }
        if IsA(node, T_Var) {
            let var: *mut Var = node as *mut Var;
            let rte: *mut RangeTblEntry;

            rte = *(*root).simple_rte_array.offset((*var).varno as isize);
            if (*rte).rtekind == RTE_RELATION {
                skewTable = (*rte).relid;
                skewColumn = (*var).varattno;
                skewInherit = (*rte).inh;
            }
        }
    }

    /*
     * Collect hash related information. The hashed expressions are
     * deconstructed into outer/inner expressions, so they can be computed
     * separately (inner expressions are used to build the hashtable via Hash,
     * outer expressions to perform lookups of tuples from HashJoin's outer
     * plan in the hashtable). Also collect operator information necessary to
     * build the hashtable.
     */
    foreach!(lc, hashclauses, {
        let hclause: *mut OpExpr = lfirst_node::<OpExpr>(T_OpExpr, lc);

        hashoperators = lappend_oid(hashoperators, (*hclause).opno);
        hashcollations = lappend_oid(hashcollations, (*hclause).inputcollid);
        outer_hashkeys = lappend(outer_hashkeys, *linitial((*hclause).args));
        inner_hashkeys = lappend(inner_hashkeys, *lsecond((*hclause).args));
    });

    /*
     * Build the hash node and hash join node.
     */
    hash_plan = make_hash(
        inner_plan,
        inner_hashkeys,
        skewTable,
        skewColumn,
        skewInherit,
    );

    /*
     * Set Hash node's startup & total costs equal to total cost of input
     * plan; this only affects EXPLAIN display not decisions.
     */
    copy_plan_costsize(&raw mut (*hash_plan).plan, inner_plan);
    (*hash_plan).plan.startup_cost = (*hash_plan).plan.total_cost;

    /*
     * If parallel-aware, the executor will also need an estimate of the total
     * number of rows expected from all participants so that it can size the
     * shared hash table.
     */
    if (*best_path).jpath.path.parallel_aware {
        (*hash_plan).plan.parallel_aware = true;
        (*hash_plan).rows_total = (*best_path).inner_rows_total;
    }

    join_plan = make_hashjoin(
        tlist,
        joinclauses,
        otherclauses,
        hashclauses,
        hashoperators,
        hashcollations,
        outer_hashkeys,
        outer_plan,
        hash_plan as *mut Plan,
        (*best_path).jpath.jointype,
        (*best_path).jpath.inner_unique,
    );

    copy_generic_path_info(
        &raw mut (*join_plan).join.plan,
        &raw mut (*best_path).jpath.path,
    );

    join_plan
}

/*****************************************************************************
 *
 *	SUPPORTING ROUTINES
 *
 *****************************************************************************/

/*
 * replace_nestloop_params
 *	  Replace outer-relation Vars and PlaceHolderVars in the given expression
 *	  with nestloop Params
 *
 * All Vars and PlaceHolderVars belonging to the relation(s) identified by
 * root->curOuterRels are replaced by Params, and entries are added to
 * root->curOuterParams if not already present.
 */
unsafe fn replace_nestloop_params(root: *mut PlannerInfo, expr: *mut Node) -> *mut Node {
    /* No setup needed for tree walk, so away we go */
    replace_nestloop_params_mutator(expr, root)
}

unsafe extern "C" fn replace_nestloop_params_mutator(
    node: *mut Node,
    root: *mut PlannerInfo,
) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        /* Upper-level Vars should be long gone at this point */
        Assert!((*var).varlevelsup == 0);
        /* If not to be replaced, we can just return the Var unmodified */
        if IS_SPECIAL_VARNO((*var).varno) || !bms_is_member((*var).varno, (*root).curOuterRels) {
            return node;
        }
        /* Replace the Var with a nestloop Param */
        return replace_nestloop_param_var(root, var) as *mut Node;
    }
    if IsA(node, T_PlaceHolderVar) {
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        /* Upper-level PlaceHolderVars should be long gone at this point */
        Assert!((*phv).phlevelsup == 0);

        /* Check whether we need to replace the PHV */
        if !bms_is_subset(
            (*find_placeholder_info(root, phv)).ph_eval_at,
            (*root).curOuterRels,
        ) {
            /*
             * We can't replace the whole PHV, but we might still need to
             * replace Vars or PHVs within its expression, in case it ends up
             * actually getting evaluated here.  (It might get evaluated in
             * this plan node, or some child node; in the latter case we don't
             * really need to process the expression here, but we haven't got
             * enough info to tell if that's the case.)  Flat-copy the PHV
             * node and then recurse on its expression.
             *
             * Note that after doing this, we might have different
             * representations of the contents of the same PHV in different
             * parts of the plan tree.  This is OK because equal() will just
             * match on phid/phlevelsup, so setrefs.c will still recognize an
             * upper-level reference to a lower-level copy of the same PHV.
             */
            let newphv: *mut PlaceHolderVar = makeNode::<PlaceHolderVar>(T_PlaceHolderVar);

            memcpy(
                newphv as *mut c_void,
                phv as *const c_void,
                size_of::<PlaceHolderVar>() as _,
            );
            (*newphv).phexpr =
                replace_nestloop_params_mutator((*phv).phexpr as *mut Node, root) as *mut Expr;
            return newphv as *mut Node;
        }
        /* Replace the PlaceHolderVar with a nestloop Param */
        return replace_nestloop_param_placeholdervar(root, phv) as *mut Node;
    }
    expression_tree_mutator(node, replace_nestloop_params_mutator, root)
}

/*
 * fix_indexqual_references
 *	  Adjust indexqual clauses to the form the executor's indexqual
 *	  machinery needs.
 *
 * We have three tasks here:
 *	* Select the actual qual clauses out of the input IndexClause list,
 *	  and remove RestrictInfo nodes from the qual clauses.
 *	* Replace any outer-relation Var or PHV nodes with nestloop Params.
 *	  (XXX eventually, that responsibility should go elsewhere?)
 *	* Index keys must be represented by Var nodes with varattno set to the
 *	  index's attribute number, not the attribute number in the original rel.
 *
 * *stripped_indexquals_p receives a list of the actual qual clauses.
 *
 * *fixed_indexquals_p receives a list of the adjusted quals.  This is a copy
 * that shares no substructure with the original; this is needed in case there
 * are subplans in it (we need two separate copies of the subplan tree, or
 * things will go awry).
 */
unsafe fn fix_indexqual_references(
    root: *mut PlannerInfo,
    index_path: *mut IndexPath,
    stripped_indexquals_p: *mut *mut List,
    fixed_indexquals_p: *mut *mut List,
) {
    let index: *mut IndexOptInfo = (*index_path).indexinfo;
    let mut stripped_indexquals: *mut List;
    let mut fixed_indexquals: *mut List;
    let mut lc: *mut ListCell;

    fixed_indexquals = NIL;
    stripped_indexquals = fixed_indexquals;

    foreach!(lc, (*index_path).indexclauses, {
        let iclause: *mut IndexClause = lfirst_node::<IndexClause>(T_IndexClause, lc);
        let indexcol: c_int = (*iclause).indexcol as c_int;
        let mut lc2: *mut ListCell;

        foreach!(lc2, (*iclause).indexquals, {
            let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, lc2);
            let mut clause: *mut Node = (*rinfo).clause as *mut Node;

            stripped_indexquals = lappend(stripped_indexquals, clause as *mut c_void);
            clause = fix_indexqual_clause(root, index, indexcol, clause, (*iclause).indexcols);
            fixed_indexquals = lappend(fixed_indexquals, clause as *mut c_void);
        });
    });

    *stripped_indexquals_p = stripped_indexquals;
    *fixed_indexquals_p = fixed_indexquals;
}

/*
 * fix_indexorderby_references
 *	  Adjust indexorderby clauses to the form the executor's index
 *	  machinery needs.
 *
 * This is a simplified version of fix_indexqual_references.  The input is
 * bare clauses and a separate indexcol list, instead of IndexClauses.
 */
unsafe fn fix_indexorderby_references(
    root: *mut PlannerInfo,
    index_path: *mut IndexPath,
) -> *mut List {
    let index: *mut IndexOptInfo = (*index_path).indexinfo;
    let mut fixed_indexorderbys: *mut List;
    let mut lcc: *mut ListCell;
    let mut lci: *mut ListCell;

    fixed_indexorderbys = NIL;

    forboth!(
        lcc,
        (*index_path).indexorderbys,
        lci,
        (*index_path).indexorderbycols,
        {
            let mut clause: *mut Node = *lfirst(lcc) as *mut Node;
            let indexcol: c_int = *lfirst_int(lci);

            clause = fix_indexqual_clause(root, index, indexcol, clause, NIL);
            fixed_indexorderbys = lappend(fixed_indexorderbys, clause as *mut c_void);
        }
    );

    fixed_indexorderbys
}

/*
 * fix_indexqual_clause
 *	  Convert a single indexqual clause to the form needed by the executor.
 *
 * We replace nestloop params here, and replace the index key variables
 * or expressions by index Var nodes.
 */
unsafe fn fix_indexqual_clause(
    root: *mut PlannerInfo,
    index: *mut IndexOptInfo,
    indexcol: c_int,
    mut clause: *mut Node,
    indexcolnos: *mut List,
) -> *mut Node {
    pg_func!(fix_indexqual_clause);
    /*
     * Replace any outer-relation variables with nestloop params.
     *
     * This also makes a copy of the clause, so it's safe to modify it
     * in-place below.
     */
    clause = replace_nestloop_params(root, clause);

    if IsA(clause, T_OpExpr) {
        let op: *mut OpExpr = clause as *mut OpExpr;

        /* Replace the indexkey expression with an index Var. */
        *linitial((*op).args) =
            fix_indexqual_operand(*linitial((*op).args) as *mut Node, index, indexcol)
                as *mut c_void;
    } else if IsA(clause, T_RowCompareExpr) {
        let rc: *mut RowCompareExpr = clause as *mut RowCompareExpr;
        let mut lca: *mut ListCell;
        let mut lcai: *mut ListCell;

        /* Replace the indexkey expressions with index Vars. */
        Assert!(list_length((*rc).largs) == list_length(indexcolnos));
        forboth!(lca, (*rc).largs, lcai, indexcolnos, {
            *lfirst(lca) =
                fix_indexqual_operand(*lfirst(lca) as *mut Node, index, *lfirst_int(lcai))
                    as *mut c_void;
        });
    } else if IsA(clause, T_ScalarArrayOpExpr) {
        let saop: *mut ScalarArrayOpExpr = clause as *mut ScalarArrayOpExpr;

        /* Replace the indexkey expression with an index Var. */
        *linitial((*saop).args) =
            fix_indexqual_operand(*linitial((*saop).args) as *mut Node, index, indexcol)
                as *mut c_void;
    } else if IsA(clause, T_NullTest) {
        let nt: *mut NullTest = clause as *mut NullTest;

        /* Replace the indexkey expression with an index Var. */
        (*nt).arg = fix_indexqual_operand((*nt).arg as *mut Node, index, indexcol) as *mut Expr;
    } else {
        elog!(
            ERROR,
            "unsupported indexqual type: %d",
            nodeTag(clause) as c_int
        );
    }

    clause
}

/*
 * fix_indexqual_operand
 *	  Convert an indexqual expression to a Var referencing the index column.
 *
 * We represent index keys by Var nodes having varno == INDEX_VAR and varattno
 * equal to the index's attribute number (index column position).
 *
 * Most of the code here is just for sanity cross-checking that the given
 * expression actually matches the index column it's claimed to.  It should
 * match the logic in match_index_to_operand().
 */
unsafe fn fix_indexqual_operand(
    mut node: *mut Node,
    index: *mut IndexOptInfo,
    indexcol: c_int,
) -> *mut Node {
    pg_func!(fix_indexqual_operand);
    let result: *mut Var;
    let mut pos: c_int;
    let mut indexpr_item: *mut ListCell;

    Assert!(indexcol >= 0 && indexcol < (*index).ncolumns);

    /*
     * Remove any PlaceHolderVar wrapping of the indexkey
     */
    node = strip_noop_phvs(node);

    /*
     * Remove any binary-compatible relabeling of the indexkey
     */
    while IsA(node, T_RelabelType) {
        node = (*(node as *mut RelabelType)).arg as *mut Node;
    }

    if *(*index).indexkeys.offset(indexcol as isize) != 0 {
        /* It's a simple index column */
        if IsA(node, T_Var)
            && (*(node as *mut Var)).varno as Index == (*(*index).rel).relid
            && (*(node as *mut Var)).varattno as c_int
                == *(*index).indexkeys.offset(indexcol as isize)
        {
            result = copyObject(node) as *mut Var;
            (*result).varno = INDEX_VAR;
            (*result).varattno = (indexcol + 1) as AttrNumber;
            return result as *mut Node;
        } else {
            elog!(ERROR, "index key does not match expected index column");
        }
    }

    /* It's an index expression, so find and cross-check the expression */
    indexpr_item = list_head((*index).indexprs);
    pos = 0;
    while pos < (*index).ncolumns {
        if *(*index).indexkeys.offset(pos as isize) == 0 {
            if indexpr_item.is_null() {
                elog!(ERROR, "too few entries in indexprs list");
            }
            if pos == indexcol {
                let mut indexkey: *mut Node;

                indexkey = *lfirst(indexpr_item) as *mut Node;
                if !indexkey.is_null() && IsA(indexkey, T_RelabelType) {
                    indexkey = (*(indexkey as *mut RelabelType)).arg as *mut Node;
                }
                if equal(node as *const c_void, indexkey as *const c_void) {
                    result = makeVar(
                        INDEX_VAR,
                        (indexcol + 1) as AttrNumber,
                        exprType(*lfirst(indexpr_item) as *const Node),
                        -1,
                        exprCollation(*lfirst(indexpr_item) as *const Node),
                        0,
                    );
                    return result as *mut Node;
                } else {
                    elog!(ERROR, "index key does not match expected index column");
                }
            }
            indexpr_item = lnext((*index).indexprs, indexpr_item);
        }
        pos += 1;
    }

    /* Oops... */
    elog!(ERROR, "index key does not match expected index column");
    /* "return NULL;  keep compiler quiet": unreachable after elog(ERROR) */
}

/*
 * get_switched_clauses
 *	  Given a list of merge or hash joinclauses (as RestrictInfo nodes),
 *	  extract the bare clauses, and rearrange the elements within the
 *	  clauses, if needed, so the outer join variable is on the left and
 *	  the inner is on the right.  The original clause data structure is not
 *	  touched; a modified list is returned.  We do, however, set the transient
 *	  outer_is_left field in each RestrictInfo to show which side was which.
 */
unsafe fn get_switched_clauses(clauses: *mut List, outerrelids: Relids) -> *mut List {
    let mut t_list: *mut List = NIL;
    let mut l: *mut ListCell;

    foreach!(l, clauses, {
        let restrictinfo: *mut RestrictInfo = *lfirst(l) as *mut RestrictInfo;
        let clause: *mut OpExpr = (*restrictinfo).clause as *mut OpExpr;

        Assert!(is_opclause(clause));
        if bms_is_subset((*restrictinfo).right_relids, outerrelids) {
            /*
             * Duplicate just enough of the structure to allow commuting the
             * clause without changing the original list.  Could use
             * copyObject, but a complete deep copy is overkill.
             */
            let temp: *mut OpExpr = makeNode::<OpExpr>(T_OpExpr);

            (*temp).opno = (*clause).opno;
            (*temp).opfuncid = InvalidOid;
            (*temp).opresulttype = (*clause).opresulttype;
            (*temp).opretset = (*clause).opretset;
            (*temp).opcollid = (*clause).opcollid;
            (*temp).inputcollid = (*clause).inputcollid;
            (*temp).args = list_copy((*clause).args);
            (*temp).location = (*clause).location;
            /* Commute it --- note this modifies the temp node in-place. */
            CommuteOpExpr(temp);
            t_list = lappend(t_list, temp as *mut c_void);
            (*restrictinfo).outer_is_left = false;
        } else {
            Assert!(bms_is_subset((*restrictinfo).left_relids, outerrelids));
            t_list = lappend(t_list, clause as *mut c_void);
            (*restrictinfo).outer_is_left = true;
        }
    });
    t_list
}

/*
 * order_qual_clauses
 *		Given a list of qual clauses that will all be evaluated at the same
 *		plan node, sort the list into the order we want to check the quals
 *		in at runtime.
 *
 * When security barrier quals are used in the query, we may have quals with
 * different security levels in the list.  Quals of lower security_level
 * must go before quals of higher security_level, except that we can grant
 * exceptions to move up quals that are leakproof.  When security level
 * doesn't force the decision, we prefer to order clauses by estimated
 * execution cost, cheapest first.
 *
 * Ideally the order should be driven by a combination of execution cost and
 * selectivity, but it's not immediately clear how to account for both,
 * and given the uncertainty of the estimates the reliability of the decisions
 * would be doubtful anyway.  So we just order by security level then
 * estimated per-tuple cost, being careful not to change the order when
 * (as is often the case) the estimates are identical.
 *
 * Although this will work on either bare clauses or RestrictInfos, it's
 * much faster to apply it to RestrictInfos, since it can re-use cost
 * information that is cached in RestrictInfos.  XXX in the bare-clause
 * case, we are also not able to apply security considerations.  That is
 * all right for the moment, because the bare-clause case doesn't occur
 * anywhere that barrier quals could be present, but it would be better to
 * get rid of it.
 *
 * Note: some callers pass lists that contain entries that will later be
 * removed; this is the easiest way to let this routine see RestrictInfos
 * instead of bare clauses.  This is another reason why trying to consider
 * selectivity in the ordering would likely do the wrong thing.
 */
unsafe fn order_qual_clauses(root: *mut PlannerInfo, clauses: *mut List) -> *mut List {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct QualItem {
        clause: *mut Node,
        cost: Cost,
        security_level: Index,
    }
    /* Layout of the C's QualItem (sizeof and offsetof from the C compiler) */
    const _: () = assert!(size_of::<QualItem>() == 24);
    const _: () = assert!(offset_of!(QualItem, clause) == 0);
    const _: () = assert!(offset_of!(QualItem, cost) == 8);
    const _: () = assert!(offset_of!(QualItem, security_level) == 16);
    let nitems: c_int = list_length(clauses);
    let items: *mut QualItem;
    let mut lc: *mut ListCell;
    let mut i: c_int;
    let mut result: *mut List;

    /* No need to work hard for 0 or 1 clause */
    if nitems <= 1 {
        return clauses;
    }

    /*
     * Collect the items and costs into an array.  This is to avoid repeated
     * cost_qual_eval work if the inputs aren't RestrictInfos.
     */
    items = palloc((nitems as Size).wrapping_mul(size_of::<QualItem>())) as *mut QualItem;
    i = 0;
    foreach!(lc, clauses, {
        let clause: *mut Node = *lfirst(lc) as *mut Node;
        let mut qcost: MaybeUninit<QualCost> = MaybeUninit::uninit();

        cost_qual_eval_node(qcost.as_mut_ptr(), clause, root);
        (*items.offset(i as isize)).clause = clause;
        (*items.offset(i as isize)).cost = (*qcost.as_ptr()).per_tuple;
        if IsA(clause, T_RestrictInfo) {
            let rinfo: *mut RestrictInfo = clause as *mut RestrictInfo;

            /*
             * If a clause is leakproof, it doesn't have to be constrained by
             * its nominal security level.  If it's also reasonably cheap
             * (here defined as 10X cpu_operator_cost), pretend it has
             * security_level 0, which will allow it to go in front of
             * more-expensive quals of lower security levels.  Of course, that
             * will also force it to go in front of cheaper quals of its own
             * security level, which is not so great, but we can alleviate
             * that risk by applying the cost limit cutoff.
             */
            if (*rinfo).leakproof && (*items.offset(i as isize)).cost < 10.0 * cpu_operator_cost
            /* 10 converted to double */
            {
                (*items.offset(i as isize)).security_level = 0;
            } else {
                (*items.offset(i as isize)).security_level = (*rinfo).security_level;
            }
        } else {
            (*items.offset(i as isize)).security_level = 0;
        }
        i += 1;
    });

    /*
     * Sort.  We don't use qsort() because it's not guaranteed stable for
     * equal keys.  The expected number of entries is small enough that a
     * simple insertion sort should be good enough.
     */
    i = 1;
    while i < nitems {
        let newitem: QualItem = *items.offset(i as isize);
        let mut j: c_int;

        /* insert newitem into the already-sorted subarray */
        j = i;
        while j > 0 {
            let olditem: *mut QualItem = items.offset((j - 1) as isize);

            if newitem.security_level > (*olditem).security_level
                || (newitem.security_level == (*olditem).security_level
                    && newitem.cost >= (*olditem).cost)
            {
                break;
            }
            *items.offset(j as isize) = *olditem;
            j -= 1;
        }
        *items.offset(j as isize) = newitem;
        i += 1;
    }

    /* Convert back to a list */
    result = NIL;
    i = 0;
    while i < nitems {
        result = lappend(result, (*items.offset(i as isize)).clause as *mut c_void);
        i += 1;
    }

    result
}

/*
 * Copy cost and size info from a Path node to the Plan node created from it.
 * The executor usually won't use this info, but it's needed by EXPLAIN.
 * Also copy the parallel-related flags, which the executor *will* use.
 */
unsafe fn copy_generic_path_info(dest: *mut Plan, src: *mut Path) {
    (*dest).disabled_nodes = (*src).disabled_nodes;
    (*dest).startup_cost = (*src).startup_cost;
    (*dest).total_cost = (*src).total_cost;
    (*dest).plan_rows = (*src).rows;
    (*dest).plan_width = (*(*src).pathtarget).width;
    (*dest).parallel_aware = (*src).parallel_aware;
    (*dest).parallel_safe = (*src).parallel_safe;
}

/*
 * Copy cost and size info from a lower plan node to an inserted node.
 * (Most callers alter the info after copying it.)
 */
unsafe fn copy_plan_costsize(dest: *mut Plan, src: *mut Plan) {
    (*dest).disabled_nodes = (*src).disabled_nodes;
    (*dest).startup_cost = (*src).startup_cost;
    (*dest).total_cost = (*src).total_cost;
    (*dest).plan_rows = (*src).plan_rows;
    (*dest).plan_width = (*src).plan_width;
    /* Assume the inserted node is not parallel-aware. */
    (*dest).parallel_aware = false;
    /* Assume the inserted node is parallel-safe, if child plan is. */
    (*dest).parallel_safe = (*src).parallel_safe;
}

/*
 * Some places in this file build Sort nodes that don't have a directly
 * corresponding Path node.  The cost of the sort is, or should have been,
 * included in the cost of the Path node we're working from, but since it's
 * not split out, we have to re-figure it using cost_sort().  This is just
 * to label the Sort node nicely for EXPLAIN.
 *
 * limit_tuples is as for cost_sort (in particular, pass -1 if no limit)
 */
unsafe fn label_sort_with_costsize(root: *mut PlannerInfo, plan: *mut Sort, limit_tuples: f64) {
    let lefttree: *mut Plan = (*plan).plan.lefttree;
    let mut sort_path: MaybeUninit<Path> = MaybeUninit::uninit(); /* dummy for result of cost_sort */

    Assert!(IsA(plan, T_Sort));

    cost_sort(
        sort_path.as_mut_ptr(),
        root,
        NIL,
        (*plan).plan.disabled_nodes,
        (*lefttree).total_cost,
        (*lefttree).plan_rows,
        (*lefttree).plan_width,
        0.0,
        work_mem,
        limit_tuples,
    );
    (*plan).plan.startup_cost = (*sort_path.as_ptr()).startup_cost;
    (*plan).plan.total_cost = (*sort_path.as_ptr()).total_cost;
    (*plan).plan.plan_rows = (*lefttree).plan_rows;
    (*plan).plan.plan_width = (*lefttree).plan_width;
    (*plan).plan.parallel_aware = false;
    (*plan).plan.parallel_safe = (*lefttree).parallel_safe;
}

/*
 * Same as label_sort_with_costsize, but labels the IncrementalSort node
 * instead.
 */
unsafe fn label_incrementalsort_with_costsize(
    root: *mut PlannerInfo,
    plan: *mut IncrementalSort,
    pathkeys: *mut List,
    limit_tuples: f64,
) {
    let lefttree: *mut Plan = (*plan).sort.plan.lefttree;
    let mut sort_path: MaybeUninit<Path> = MaybeUninit::uninit(); /* dummy for result of cost_incremental_sort */

    Assert!(IsA(plan, T_IncrementalSort));

    cost_incremental_sort(
        sort_path.as_mut_ptr(),
        root,
        pathkeys,
        (*plan).nPresortedCols,
        (*plan).sort.plan.disabled_nodes,
        (*lefttree).startup_cost,
        (*lefttree).total_cost,
        (*lefttree).plan_rows,
        (*lefttree).plan_width,
        0.0,
        work_mem,
        limit_tuples,
    );
    (*plan).sort.plan.startup_cost = (*sort_path.as_ptr()).startup_cost;
    (*plan).sort.plan.total_cost = (*sort_path.as_ptr()).total_cost;
    (*plan).sort.plan.plan_rows = (*lefttree).plan_rows;
    (*plan).sort.plan.plan_width = (*lefttree).plan_width;
    (*plan).sort.plan.parallel_aware = false;
    (*plan).sort.plan.parallel_safe = (*lefttree).parallel_safe;
}

/*
 * bitmap_subplan_mark_shared
 *	 Set isshared flag in bitmap subplan so that it will be created in
 *	 shared memory.
 */
unsafe fn bitmap_subplan_mark_shared(plan: *mut Plan) {
    pg_func!(bitmap_subplan_mark_shared);
    if IsA(plan, T_BitmapAnd) {
        bitmap_subplan_mark_shared(*linitial((*(plan as *mut BitmapAnd)).bitmapplans) as *mut Plan);
    } else if IsA(plan, T_BitmapOr) {
        (*(plan as *mut BitmapOr)).isshared = true;
        bitmap_subplan_mark_shared(*linitial((*(plan as *mut BitmapOr)).bitmapplans) as *mut Plan);
    } else if IsA(plan, T_BitmapIndexScan) {
        (*(plan as *mut BitmapIndexScan)).isshared = true;
    } else {
        elog!(ERROR, "unrecognized node type: %d", nodeTag(plan) as c_int);
    }
}

/*****************************************************************************
 *
 *	PLAN NODE BUILDING ROUTINES
 *
 * In general, these functions are not passed the original Path and therefore
 * leave it to the caller to fill in the cost/width fields from the Path,
 * typically by calling copy_generic_path_info().  This convention is
 * somewhat historical, but it does support a few places above where we build
 * a plan node without having an exactly corresponding Path node.  Under no
 * circumstances should one of these functions do its own cost calculations,
 * as that would be redundant with calculations done while building Paths.
 *
 *****************************************************************************/

unsafe fn make_seqscan(qptlist: *mut List, qpqual: *mut List, scanrelid: Index) -> *mut SeqScan {
    let node: *mut SeqScan = makeNode::<SeqScan>(T_SeqScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;

    node
}

unsafe fn make_samplescan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    tsc: *mut TableSampleClause,
) -> *mut SampleScan {
    let node: *mut SampleScan = makeNode::<SampleScan>(T_SampleScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).tablesample = tsc;

    node
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_indexscan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    indexid: Oid,
    indexqual: *mut List,
    indexqualorig: *mut List,
    indexorderby: *mut List,
    indexorderbyorig: *mut List,
    indexorderbyops: *mut List,
    indexscandir: ScanDirection,
) -> *mut IndexScan {
    let node: *mut IndexScan = makeNode::<IndexScan>(T_IndexScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).indexid = indexid;
    (*node).indexqual = indexqual;
    (*node).indexqualorig = indexqualorig;
    (*node).indexorderby = indexorderby;
    (*node).indexorderbyorig = indexorderbyorig;
    (*node).indexorderbyops = indexorderbyops;
    (*node).indexorderdir = indexscandir;

    node
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_indexonlyscan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    indexid: Oid,
    indexqual: *mut List,
    recheckqual: *mut List,
    indexorderby: *mut List,
    indextlist: *mut List,
    indexscandir: ScanDirection,
) -> *mut IndexOnlyScan {
    let node: *mut IndexOnlyScan = makeNode::<IndexOnlyScan>(T_IndexOnlyScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).indexid = indexid;
    (*node).indexqual = indexqual;
    (*node).recheckqual = recheckqual;
    (*node).indexorderby = indexorderby;
    (*node).indextlist = indextlist;
    (*node).indexorderdir = indexscandir;

    node
}

unsafe fn make_bitmap_indexscan(
    scanrelid: Index,
    indexid: Oid,
    indexqual: *mut List,
    indexqualorig: *mut List,
) -> *mut BitmapIndexScan {
    let node: *mut BitmapIndexScan = makeNode::<BitmapIndexScan>(T_BitmapIndexScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = NIL; /* not used */
    (*plan).qual = NIL; /* not used */
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).indexid = indexid;
    (*node).indexqual = indexqual;
    (*node).indexqualorig = indexqualorig;

    node
}

unsafe fn make_bitmap_heapscan(
    qptlist: *mut List,
    qpqual: *mut List,
    lefttree: *mut Plan,
    bitmapqualorig: *mut List,
    scanrelid: Index,
) -> *mut BitmapHeapScan {
    let node: *mut BitmapHeapScan = makeNode::<BitmapHeapScan>(T_BitmapHeapScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).bitmapqualorig = bitmapqualorig;

    node
}

unsafe fn make_tidscan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    tidquals: *mut List,
) -> *mut TidScan {
    let node: *mut TidScan = makeNode::<TidScan>(T_TidScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).tidquals = tidquals;

    node
}

unsafe fn make_tidrangescan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    tidrangequals: *mut List,
) -> *mut TidRangeScan {
    let node: *mut TidRangeScan = makeNode::<TidRangeScan>(T_TidRangeScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).tidrangequals = tidrangequals;

    node
}

unsafe fn make_subqueryscan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    subplan: *mut Plan,
) -> *mut SubqueryScan {
    let node: *mut SubqueryScan = makeNode::<SubqueryScan>(T_SubqueryScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).subplan = subplan;
    (*node).scanstatus = SUBQUERY_SCAN_UNKNOWN;

    node
}

unsafe fn make_functionscan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    functions: *mut List,
    funcordinality: bool,
) -> *mut FunctionScan {
    let node: *mut FunctionScan = makeNode::<FunctionScan>(T_FunctionScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).functions = functions;
    (*node).funcordinality = funcordinality;

    node
}

unsafe fn make_tablefuncscan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    tablefunc: *mut TableFunc,
) -> *mut TableFuncScan {
    let node: *mut TableFuncScan = makeNode::<TableFuncScan>(T_TableFuncScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).tablefunc = tablefunc;

    node
}

unsafe fn make_valuesscan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    values_lists: *mut List,
) -> *mut ValuesScan {
    let node: *mut ValuesScan = makeNode::<ValuesScan>(T_ValuesScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).values_lists = values_lists;

    node
}

unsafe fn make_ctescan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    ctePlanId: c_int,
    cteParam: c_int,
) -> *mut CteScan {
    let node: *mut CteScan = makeNode::<CteScan>(T_CteScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).ctePlanId = ctePlanId;
    (*node).cteParam = cteParam;

    node
}

unsafe fn make_namedtuplestorescan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    enrname: *mut c_char,
) -> *mut NamedTuplestoreScan {
    let node: *mut NamedTuplestoreScan = makeNode::<NamedTuplestoreScan>(T_NamedTuplestoreScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    /* cost should be inserted by caller */
    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).enrname = enrname;

    node
}

unsafe fn make_worktablescan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    wtParam: c_int,
) -> *mut WorkTableScan {
    let node: *mut WorkTableScan = makeNode::<WorkTableScan>(T_WorkTableScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;
    (*node).wtParam = wtParam;

    node
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn make_foreignscan(
    qptlist: *mut List,
    qpqual: *mut List,
    scanrelid: Index,
    fdw_exprs: *mut List,
    fdw_private: *mut List,
    fdw_scan_tlist: *mut List,
    fdw_recheck_quals: *mut List,
    outer_plan: *mut Plan,
) -> *mut ForeignScan {
    let node: *mut ForeignScan = makeNode::<ForeignScan>(T_ForeignScan);
    let plan: *mut Plan = &raw mut (*node).scan.plan;

    /* cost will be filled in by create_foreignscan_plan */
    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = outer_plan;
    (*plan).righttree = null_mut();
    (*node).scan.scanrelid = scanrelid;

    /* these may be overridden by the FDW's PlanDirectModify callback. */
    (*node).operation = CMD_SELECT;
    (*node).resultRelation = 0;

    /* checkAsUser, fs_server will be filled in by create_foreignscan_plan */
    (*node).checkAsUser = InvalidOid;
    (*node).fs_server = InvalidOid;
    (*node).fdw_exprs = fdw_exprs;
    (*node).fdw_private = fdw_private;
    (*node).fdw_scan_tlist = fdw_scan_tlist;
    (*node).fdw_recheck_quals = fdw_recheck_quals;
    /* fs_relids, fs_base_relids will be filled by create_foreignscan_plan */
    (*node).fs_relids = null_mut();
    (*node).fs_base_relids = null_mut();
    /* fsSystemCol will be filled in by create_foreignscan_plan */
    (*node).fsSystemCol = false;

    node
}

unsafe fn make_recursive_union(
    tlist: *mut List,
    lefttree: *mut Plan,
    righttree: *mut Plan,
    wtParam: c_int,
    distinctList: *mut List,
    numGroups: Cardinality,
) -> *mut RecursiveUnion {
    let node: *mut RecursiveUnion = makeNode::<RecursiveUnion>(T_RecursiveUnion);
    let plan: *mut Plan = &raw mut (*node).plan;
    let numCols: c_int = list_length(distinctList);

    (*plan).targetlist = tlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = righttree;
    (*node).wtParam = wtParam;

    /*
     * convert SortGroupClause list into arrays of attr indexes and equality
     * operators, as wanted by executor
     */
    (*node).numCols = numCols;
    if numCols > 0 {
        let mut keyno: c_int = 0;
        let dupColIdx: *mut AttrNumber;
        let dupOperators: *mut Oid;
        let dupCollations: *mut Oid;
        let mut slitem: *mut ListCell;

        dupColIdx = palloc_array::<AttrNumber>(numCols as Size);
        dupOperators = palloc_array::<Oid>(numCols as Size);
        dupCollations = palloc_array::<Oid>(numCols as Size);

        foreach!(slitem, distinctList, {
            let sortcl: *mut SortGroupClause = *lfirst(slitem) as *mut SortGroupClause;
            let tle: *mut TargetEntry = get_sortgroupclause_tle(sortcl, (*plan).targetlist);

            *dupColIdx.offset(keyno as isize) = (*tle).resno;
            *dupOperators.offset(keyno as isize) = (*sortcl).eqop;
            *dupCollations.offset(keyno as isize) = exprCollation((*tle).expr as *const Node);
            Assert!(OidIsValid(*dupOperators.offset(keyno as isize)));
            keyno += 1;
        });
        (*node).dupColIdx = dupColIdx;
        (*node).dupOperators = dupOperators;
        (*node).dupCollations = dupCollations;
    }
    (*node).numGroups = numGroups;

    node
}

unsafe fn make_bitmap_and(bitmapplans: *mut List) -> *mut BitmapAnd {
    let node: *mut BitmapAnd = makeNode::<BitmapAnd>(T_BitmapAnd);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = NIL;
    (*plan).qual = NIL;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).bitmapplans = bitmapplans;

    node
}

unsafe fn make_bitmap_or(bitmapplans: *mut List) -> *mut BitmapOr {
    let node: *mut BitmapOr = makeNode::<BitmapOr>(T_BitmapOr);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = NIL;
    (*plan).qual = NIL;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).bitmapplans = bitmapplans;

    node
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_nestloop(
    tlist: *mut List,
    joinclauses: *mut List,
    otherclauses: *mut List,
    nestParams: *mut List,
    lefttree: *mut Plan,
    righttree: *mut Plan,
    jointype: JoinType,
    inner_unique: bool,
) -> *mut NestLoop {
    let node: *mut NestLoop = makeNode::<NestLoop>(T_NestLoop);
    let plan: *mut Plan = &raw mut (*node).join.plan;

    (*plan).targetlist = tlist;
    (*plan).qual = otherclauses;
    (*plan).lefttree = lefttree;
    (*plan).righttree = righttree;
    (*node).join.jointype = jointype;
    (*node).join.inner_unique = inner_unique;
    (*node).join.joinqual = joinclauses;
    (*node).nestParams = nestParams;

    node
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_hashjoin(
    tlist: *mut List,
    joinclauses: *mut List,
    otherclauses: *mut List,
    hashclauses: *mut List,
    hashoperators: *mut List,
    hashcollations: *mut List,
    hashkeys: *mut List,
    lefttree: *mut Plan,
    righttree: *mut Plan,
    jointype: JoinType,
    inner_unique: bool,
) -> *mut HashJoin {
    let node: *mut HashJoin = makeNode::<HashJoin>(T_HashJoin);
    let plan: *mut Plan = &raw mut (*node).join.plan;

    (*plan).targetlist = tlist;
    (*plan).qual = otherclauses;
    (*plan).lefttree = lefttree;
    (*plan).righttree = righttree;
    (*node).hashclauses = hashclauses;
    (*node).hashoperators = hashoperators;
    (*node).hashcollations = hashcollations;
    (*node).hashkeys = hashkeys;
    (*node).join.jointype = jointype;
    (*node).join.inner_unique = inner_unique;
    (*node).join.joinqual = joinclauses;

    node
}

unsafe fn make_hash(
    lefttree: *mut Plan,
    hashkeys: *mut List,
    skewTable: Oid,
    skewColumn: AttrNumber,
    skewInherit: bool,
) -> *mut Hash {
    let node: *mut Hash = makeNode::<Hash>(T_Hash);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = (*lefttree).targetlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();

    (*node).hashkeys = hashkeys;
    (*node).skewTable = skewTable;
    (*node).skewColumn = skewColumn;
    (*node).skewInherit = skewInherit;

    node
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_mergejoin(
    tlist: *mut List,
    joinclauses: *mut List,
    otherclauses: *mut List,
    mergeclauses: *mut List,
    mergefamilies: *mut Oid,
    mergecollations: *mut Oid,
    mergereversals: *mut bool,
    mergenullsfirst: *mut bool,
    lefttree: *mut Plan,
    righttree: *mut Plan,
    jointype: JoinType,
    inner_unique: bool,
    skip_mark_restore: bool,
) -> *mut MergeJoin {
    let node: *mut MergeJoin = makeNode::<MergeJoin>(T_MergeJoin);
    let plan: *mut Plan = &raw mut (*node).join.plan;

    (*plan).targetlist = tlist;
    (*plan).qual = otherclauses;
    (*plan).lefttree = lefttree;
    (*plan).righttree = righttree;
    (*node).skip_mark_restore = skip_mark_restore;
    (*node).mergeclauses = mergeclauses;
    (*node).mergeFamilies = mergefamilies;
    (*node).mergeCollations = mergecollations;
    (*node).mergeReversals = mergereversals;
    (*node).mergeNullsFirst = mergenullsfirst;
    (*node).join.jointype = jointype;
    (*node).join.inner_unique = inner_unique;
    (*node).join.joinqual = joinclauses;

    node
}

/*
 * make_sort --- basic routine to build a Sort plan node
 *
 * Caller must have built the sortColIdx, sortOperators, collations, and
 * nullsFirst arrays already.
 */
unsafe fn make_sort(
    lefttree: *mut Plan,
    numCols: c_int,
    sortColIdx: *mut AttrNumber,
    sortOperators: *mut Oid,
    collations: *mut Oid,
    nullsFirst: *mut bool,
) -> *mut Sort {
    let node: *mut Sort;
    let plan: *mut Plan;

    node = makeNode::<Sort>(T_Sort);

    plan = &raw mut (*node).plan;
    (*plan).targetlist = (*lefttree).targetlist;
    /* "(enable_sort == false)", an int in the C */
    (*plan).disabled_nodes = (*lefttree).disabled_nodes + (!enable_sort) as c_int;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();
    (*node).numCols = numCols;
    (*node).sortColIdx = sortColIdx;
    (*node).sortOperators = sortOperators;
    (*node).collations = collations;
    (*node).nullsFirst = nullsFirst;

    node
}

/*
 * make_incrementalsort --- basic routine to build an IncrementalSort plan node
 *
 * Caller must have built the sortColIdx, sortOperators, collations, and
 * nullsFirst arrays already.
 */
unsafe fn make_incrementalsort(
    lefttree: *mut Plan,
    numCols: c_int,
    nPresortedCols: c_int,
    sortColIdx: *mut AttrNumber,
    sortOperators: *mut Oid,
    collations: *mut Oid,
    nullsFirst: *mut bool,
) -> *mut IncrementalSort {
    let node: *mut IncrementalSort;
    let plan: *mut Plan;

    node = makeNode::<IncrementalSort>(T_IncrementalSort);

    plan = &raw mut (*node).sort.plan;
    (*plan).targetlist = (*lefttree).targetlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();
    (*node).nPresortedCols = nPresortedCols;
    (*node).sort.numCols = numCols;
    (*node).sort.sortColIdx = sortColIdx;
    (*node).sort.sortOperators = sortOperators;
    (*node).sort.collations = collations;
    (*node).sort.nullsFirst = nullsFirst;

    node
}

/*
 * prepare_sort_from_pathkeys
 *	  Prepare to sort according to given pathkeys
 *
 * This is used to set up for Sort, MergeAppend, and Gather Merge nodes.  It
 * calculates the executor's representation of the sort key information, and
 * adjusts the plan targetlist if needed to add resjunk sort columns.
 *
 * Input parameters:
 *	  'root' is the PlannerInfo, needed to replace lateral references
 *	  'lefttree' is the plan node which yields input tuples
 *	  'pathkeys' is the list of pathkeys by which the result is to be sorted
 *	  'relids' identifies the relation being sorted, or is NULL
 *	  'reqColIdx' is NULL or an array of required sort key column numbers
 *	  'adjust_tlist_in_place' is true if lefttree must be modified in-place
 *
 * We must convert the pathkey information into arrays of sort key column
 * numbers, sort operator OIDs, collation OIDs, and nulls-first flags,
 * which is the representation the executor wants.  These are returned into
 * the output parameters *p_numsortkeys etc.
 *
 * When looking for matches to an EquivalenceClass's members, we will only
 * consider child EC members if they belong to given 'relids'.  This protects
 * against possible incorrect matches to child expressions that contain no
 * Vars.  When computing a sort expression for a child relation, we will not
 * use parent EC members either, since their PlaceHolderVars could falsely
 * match the translated ones in the child's tlist.
 *
 * If reqColIdx isn't NULL then it contains sort key column numbers that
 * we should match.  This is used when making child plans for a MergeAppend;
 * it's an error if we can't match the columns.
 *
 * If the pathkeys include expressions that aren't simple Vars, we will
 * usually need to add resjunk items to the input plan's targetlist to
 * compute these expressions, since a Sort or MergeAppend node itself won't
 * do any such calculations.  If the input plan type isn't one that can do
 * projections, this means adding a Result node just to do the projection.
 * However, the caller can pass adjust_tlist_in_place = true to force the
 * lefttree tlist to be modified in-place regardless of whether the node type
 * can project --- we use this for fixing the tlist of MergeAppend itself.
 *
 * Returns the node which is to be the input to the Sort (either lefttree,
 * or a Result stacked atop lefttree).
 */
#[allow(clippy::too_many_arguments)]
unsafe fn prepare_sort_from_pathkeys(
    root: *mut PlannerInfo,
    mut lefttree: *mut Plan,
    pathkeys: *mut List,
    relids: Relids,
    reqColIdx: *const AttrNumber,
    mut adjust_tlist_in_place: bool,
    p_numsortkeys: *mut c_int,
    p_sortColIdx: *mut *mut AttrNumber,
    p_sortOperators: *mut *mut Oid,
    p_collations: *mut *mut Oid,
    p_nullsFirst: *mut *mut bool,
) -> *mut Plan {
    pg_func!(prepare_sort_from_pathkeys);
    let mut tlist: *mut List = (*lefttree).targetlist;
    let mut i: *mut ListCell;
    let mut numsortkeys: c_int;
    let sortColIdx: *mut AttrNumber;
    let sortOperators: *mut Oid;
    let collations: *mut Oid;
    let nullsFirst: *mut bool;

    /*
     * We will need at most list_length(pathkeys) sort columns; possibly less
     */
    numsortkeys = list_length(pathkeys);
    sortColIdx =
        palloc((numsortkeys as Size).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
    sortOperators = palloc((numsortkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    collations = palloc((numsortkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    nullsFirst = palloc((numsortkeys as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    numsortkeys = 0;

    foreach!(i, pathkeys, {
        let pathkey: *mut PathKey = *lfirst(i) as *mut PathKey;
        let ec: *mut EquivalenceClass = (*pathkey).pk_eclass;
        let mut em: *mut EquivalenceMember;
        let mut tle: *mut TargetEntry = null_mut();
        let sortexpr: *mut Node;
        let mut pk_datatype: Oid = InvalidOid;
        let sortop: Oid;
        let mut j: *mut ListCell;

        if (*ec).ec_has_volatile {
            /*
             * If the pathkey's EquivalenceClass is volatile, then it must
             * have come from an ORDER BY clause, and we have to match it to
             * that same targetlist entry.
             */
            if (*ec).ec_sortref == 0 {
                /* can't happen */
                elog!(ERROR, "volatile EquivalenceClass has no sortref");
            }
            tle = get_sortgroupref_tle((*ec).ec_sortref, tlist);
            Assert!(!tle.is_null());
            Assert!(list_length((*ec).ec_members) == 1);
            pk_datatype = (*(*linitial((*ec).ec_members) as *mut EquivalenceMember)).em_datatype;
        } else if !reqColIdx.is_null() {
            /*
             * If we are given a sort column number to match, only consider
             * the single TLE at that position.  It's possible that there is
             * no such TLE, in which case fall through and generate a resjunk
             * targetentry (we assume this must have happened in the parent
             * plan as well).  If there is a TLE but it doesn't match the
             * pathkey's EC, we do the same, which is probably the wrong thing
             * but we'll leave it to caller to complain about the mismatch.
             */
            tle = get_tle_by_resno(tlist, *reqColIdx.offset(numsortkeys as isize));
            if !tle.is_null() {
                em = find_ec_member_matching_expr(ec, (*tle).expr, relids);
                if !em.is_null() {
                    /* found expr at right place in tlist */
                    pk_datatype = (*em).em_datatype;
                } else {
                    tle = null_mut();
                }
            }
        } else {
            /*
             * Otherwise, we can sort by any non-constant expression listed in
             * the pathkey's EquivalenceClass.  For now, we take the first
             * tlist item found in the EC. If there's no match, we'll generate
             * a resjunk entry using the first EC member that is an expression
             * in the input's vars.
             *
             * XXX if we have a choice, is there any way of figuring out which
             * might be cheapest to execute?  (For example, int4lt is likely
             * much cheaper to execute than numericlt, but both might appear
             * in the same equivalence class...)  Not clear that we ever will
             * have an interesting choice in practice, so it may not matter.
             */
            foreach!(j, tlist, {
                tle = *lfirst(j) as *mut TargetEntry;
                em = find_ec_member_matching_expr(ec, (*tle).expr, relids);
                if !em.is_null() {
                    /* found expr already in tlist */
                    pk_datatype = (*em).em_datatype;
                    break;
                }
                tle = null_mut();
            });
        }

        if tle.is_null() {
            /*
             * No matching tlist item; look for a computable expression.
             */
            em = find_computable_ec_member(null_mut(), ec, tlist, relids, false);
            if em.is_null() {
                elog!(ERROR, "could not find pathkey item to sort");
            }
            pk_datatype = (*em).em_datatype;

            /*
             * Do we need to insert a Result node?
             */
            if !adjust_tlist_in_place && !is_projection_capable_plan(lefttree) {
                /* copy needed so we don't modify input's tlist below */
                tlist = copyObject(tlist);
                lefttree = inject_projection_plan(lefttree, tlist, (*lefttree).parallel_safe);
            }

            /* Don't bother testing is_projection_capable_plan again */
            adjust_tlist_in_place = true;

            /*
             * Add resjunk entry to input's tlist, replacing lateral
             * references.
             */
            sortexpr = replace_nestloop_params(root, (*em).em_expr as *mut Node);
            tle = makeTargetEntry(
                copyObject(sortexpr as *mut Expr),
                (list_length(tlist) + 1) as AttrNumber,
                null_mut(),
                true,
            );
            tlist = lappend(tlist, tle as *mut c_void);
            (*lefttree).targetlist = tlist; /* just in case NIL before */
        }

        /*
         * Look up the correct sort operator from the PathKey's slightly
         * abstracted representation.
         */
        sortop = get_opfamily_member_for_cmptype(
            (*pathkey).pk_opfamily,
            pk_datatype,
            pk_datatype,
            (*pathkey).pk_cmptype,
        );
        if !OidIsValid(sortop) {
            /* should not happen */
            elog!(
                ERROR,
                "missing operator %d(%u,%u) in opfamily %u",
                (*pathkey).pk_cmptype as c_int,
                pk_datatype,
                pk_datatype,
                (*pathkey).pk_opfamily
            );
        }

        /* Add the column to the sort arrays */
        *sortColIdx.offset(numsortkeys as isize) = (*tle).resno;
        *sortOperators.offset(numsortkeys as isize) = sortop;
        *collations.offset(numsortkeys as isize) = (*ec).ec_collation;
        *nullsFirst.offset(numsortkeys as isize) = (*pathkey).pk_nulls_first;
        numsortkeys += 1;
    });

    /* Return results */
    *p_numsortkeys = numsortkeys;
    *p_sortColIdx = sortColIdx;
    *p_sortOperators = sortOperators;
    *p_collations = collations;
    *p_nullsFirst = nullsFirst;

    lefttree
}

/*
 * make_sort_from_pathkeys
 *	  Create sort plan to sort according to given pathkeys
 *
 *	  'root' is the PlannerInfo required by prepare_sort_from_pathkeys()
 *	  'lefttree' is the node which yields input tuples
 *	  'pathkeys' is the list of pathkeys by which the result is to be sorted
 *	  'relids' is the set of relations required by prepare_sort_from_pathkeys()
 */
unsafe fn make_sort_from_pathkeys(
    root: *mut PlannerInfo,
    mut lefttree: *mut Plan,
    pathkeys: *mut List,
    relids: Relids,
) -> *mut Sort {
    /* uninitialized in the C; set by prepare_sort_from_pathkeys */
    let mut numsortkeys: c_int = 0;
    let mut sortColIdx: *mut AttrNumber = null_mut();
    let mut sortOperators: *mut Oid = null_mut();
    let mut collations: *mut Oid = null_mut();
    let mut nullsFirst: *mut bool = null_mut();

    /* Compute sort column info, and adjust lefttree as needed */
    lefttree = prepare_sort_from_pathkeys(
        root,
        lefttree,
        pathkeys,
        relids,
        null_mut(),
        false,
        &raw mut numsortkeys,
        &raw mut sortColIdx,
        &raw mut sortOperators,
        &raw mut collations,
        &raw mut nullsFirst,
    );

    /* Now build the Sort node */
    make_sort(
        lefttree,
        numsortkeys,
        sortColIdx,
        sortOperators,
        collations,
        nullsFirst,
    )
}

/*
 * make_incrementalsort_from_pathkeys
 *	  Create sort plan to sort according to given pathkeys
 *
 *	  'root' is the PlannerInfo required by prepare_sort_from_pathkeys()
 *	  'lefttree' is the node which yields input tuples
 *	  'pathkeys' is the list of pathkeys by which the result is to be sorted
 *	  'relids' is the set of relations required by prepare_sort_from_pathkeys()
 *	  'nPresortedCols' is the number of presorted columns in input tuples
 */
unsafe fn make_incrementalsort_from_pathkeys(
    root: *mut PlannerInfo,
    mut lefttree: *mut Plan,
    pathkeys: *mut List,
    relids: Relids,
    nPresortedCols: c_int,
) -> *mut IncrementalSort {
    /* uninitialized in the C; set by prepare_sort_from_pathkeys */
    let mut numsortkeys: c_int = 0;
    let mut sortColIdx: *mut AttrNumber = null_mut();
    let mut sortOperators: *mut Oid = null_mut();
    let mut collations: *mut Oid = null_mut();
    let mut nullsFirst: *mut bool = null_mut();

    /* Compute sort column info, and adjust lefttree as needed */
    lefttree = prepare_sort_from_pathkeys(
        root,
        lefttree,
        pathkeys,
        relids,
        null_mut(),
        false,
        &raw mut numsortkeys,
        &raw mut sortColIdx,
        &raw mut sortOperators,
        &raw mut collations,
        &raw mut nullsFirst,
    );

    /* Now build the Sort node */
    make_incrementalsort(
        lefttree,
        numsortkeys,
        nPresortedCols,
        sortColIdx,
        sortOperators,
        collations,
        nullsFirst,
    )
}

/*
 * make_sort_from_sortclauses
 *	  Create sort plan to sort according to given sortclauses
 *
 *	  'sortcls' is a list of SortGroupClauses
 *	  'lefttree' is the node which yields input tuples
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_sort_from_sortclauses(
    sortcls: *mut List,
    lefttree: *mut Plan,
) -> *mut Sort {
    let sub_tlist: *mut List = (*lefttree).targetlist;
    let mut l: *mut ListCell;
    let mut numsortkeys: c_int;
    let sortColIdx: *mut AttrNumber;
    let sortOperators: *mut Oid;
    let collations: *mut Oid;
    let nullsFirst: *mut bool;

    /* Convert list-ish representation to arrays wanted by executor */
    numsortkeys = list_length(sortcls);
    sortColIdx =
        palloc((numsortkeys as Size).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
    sortOperators = palloc((numsortkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    collations = palloc((numsortkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    nullsFirst = palloc((numsortkeys as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    numsortkeys = 0;
    foreach!(l, sortcls, {
        let sortcl: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;
        let tle: *mut TargetEntry = get_sortgroupclause_tle(sortcl, sub_tlist);

        *sortColIdx.offset(numsortkeys as isize) = (*tle).resno;
        *sortOperators.offset(numsortkeys as isize) = (*sortcl).sortop;
        *collations.offset(numsortkeys as isize) = exprCollation((*tle).expr as *const Node);
        *nullsFirst.offset(numsortkeys as isize) = (*sortcl).nulls_first;
        numsortkeys += 1;
    });

    make_sort(
        lefttree,
        numsortkeys,
        sortColIdx,
        sortOperators,
        collations,
        nullsFirst,
    )
}

/*
 * make_sort_from_groupcols
 *	  Create sort plan to sort based on grouping columns
 *
 * 'groupcls' is the list of SortGroupClauses
 * 'grpColIdx' gives the column numbers to use
 *
 * This might look like it could be merged with make_sort_from_sortclauses,
 * but presently we *must* use the grpColIdx[] array to locate sort columns,
 * because the child plan's tlist is not marked with ressortgroupref info
 * appropriate to the grouping node.  So, only the sort ordering info
 * is used from the SortGroupClause entries.
 */
unsafe fn make_sort_from_groupcols(
    groupcls: *mut List,
    grpColIdx: *mut AttrNumber,
    lefttree: *mut Plan,
) -> *mut Sort {
    pg_func!(make_sort_from_groupcols);
    let sub_tlist: *mut List = (*lefttree).targetlist;
    let mut l: *mut ListCell;
    let mut numsortkeys: c_int;
    let sortColIdx: *mut AttrNumber;
    let sortOperators: *mut Oid;
    let collations: *mut Oid;
    let nullsFirst: *mut bool;

    /* Convert list-ish representation to arrays wanted by executor */
    numsortkeys = list_length(groupcls);
    sortColIdx =
        palloc((numsortkeys as Size).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
    sortOperators = palloc((numsortkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    collations = palloc((numsortkeys as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    nullsFirst = palloc((numsortkeys as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    numsortkeys = 0;
    foreach!(l, groupcls, {
        let grpcl: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;
        let tle: *mut TargetEntry =
            get_tle_by_resno(sub_tlist, *grpColIdx.offset(numsortkeys as isize));

        if tle.is_null() {
            elog!(ERROR, "could not retrieve tle for sort-from-groupcols");
        }

        *sortColIdx.offset(numsortkeys as isize) = (*tle).resno;
        *sortOperators.offset(numsortkeys as isize) = (*grpcl).sortop;
        *collations.offset(numsortkeys as isize) = exprCollation((*tle).expr as *const Node);
        *nullsFirst.offset(numsortkeys as isize) = (*grpcl).nulls_first;
        numsortkeys += 1;
    });

    make_sort(
        lefttree,
        numsortkeys,
        sortColIdx,
        sortOperators,
        collations,
        nullsFirst,
    )
}

unsafe fn make_material(lefttree: *mut Plan) -> *mut Material {
    let node: *mut Material = makeNode::<Material>(T_Material);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = (*lefttree).targetlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();

    node
}

/*
 * materialize_finished_plan: stick a Material node atop a completed plan
 *
 * There are a couple of places where we want to attach a Material node
 * after completion of create_plan(), without any MaterialPath path.
 * Those places should probably be refactored someday to do this on the
 * Path representation, but it's not worth the trouble yet.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn materialize_finished_plan(subplan: *mut Plan) -> *mut Plan {
    let matplan: *mut Plan;
    let mut matpath: MaybeUninit<Path> = MaybeUninit::uninit(); /* dummy for cost_material */
    /* uninitialized in the C; set by SS_compute_initplan_cost */
    let mut initplan_cost: Cost = 0.0;
    let mut unsafe_initplans: bool = false;

    matplan = make_material(subplan) as *mut Plan;

    /*
     * XXX horrid kluge: if there are any initPlans attached to the subplan,
     * move them up to the Material node, which is now effectively the top
     * plan node in its query level.  This prevents failure in
     * SS_finalize_plan(), which see for comments.
     */
    (*matplan).initPlan = (*subplan).initPlan;
    (*subplan).initPlan = NIL;

    /* Move the initplans' cost delta, as well */
    SS_compute_initplan_cost(
        (*matplan).initPlan,
        &raw mut initplan_cost,
        &raw mut unsafe_initplans,
    );
    (*subplan).startup_cost -= initplan_cost;
    (*subplan).total_cost -= initplan_cost;

    /* Set cost data */
    cost_material(
        matpath.as_mut_ptr(),
        enable_material,
        (*subplan).disabled_nodes,
        (*subplan).startup_cost,
        (*subplan).total_cost,
        (*subplan).plan_rows,
        (*subplan).plan_width,
    );
    (*matplan).disabled_nodes = (*subplan).disabled_nodes;
    (*matplan).startup_cost = (*matpath.as_ptr()).startup_cost + initplan_cost;
    (*matplan).total_cost = (*matpath.as_ptr()).total_cost + initplan_cost;
    (*matplan).plan_rows = (*subplan).plan_rows;
    (*matplan).plan_width = (*subplan).plan_width;
    (*matplan).parallel_aware = false;
    (*matplan).parallel_safe = (*subplan).parallel_safe;

    matplan
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_memoize(
    lefttree: *mut Plan,
    hashoperators: *mut Oid,
    collations: *mut Oid,
    param_exprs: *mut List,
    singlerow: bool,
    binary_mode: bool,
    est_entries: uint32,
    keyparamids: *mut Bitmapset,
    est_calls: Cardinality,
    est_unique_keys: Cardinality,
    est_hit_ratio: f64,
) -> *mut Memoize {
    let node: *mut Memoize = makeNode::<Memoize>(T_Memoize);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = (*lefttree).targetlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();

    (*node).numKeys = list_length(param_exprs);
    (*node).hashOperators = hashoperators;
    (*node).collations = collations;
    (*node).param_exprs = param_exprs;
    (*node).singlerow = singlerow;
    (*node).binary_mode = binary_mode;
    (*node).est_entries = est_entries;
    (*node).keyparamids = keyparamids;
    (*node).est_calls = est_calls;
    (*node).est_unique_keys = est_unique_keys;
    (*node).est_hit_ratio = est_hit_ratio;

    node
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn make_agg(
    tlist: *mut List,
    qual: *mut List,
    aggstrategy: AggStrategy,
    aggsplit: AggSplit,
    numGroupCols: c_int,
    grpColIdx: *mut AttrNumber,
    grpOperators: *mut Oid,
    grpCollations: *mut Oid,
    groupingSets: *mut List,
    chain: *mut List,
    numGroups: Cardinality,
    transitionSpace: Size,
    lefttree: *mut Plan,
) -> *mut Agg {
    let node: *mut Agg = makeNode::<Agg>(T_Agg);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*node).aggstrategy = aggstrategy;
    (*node).aggsplit = aggsplit;
    (*node).numCols = numGroupCols;
    (*node).grpColIdx = grpColIdx;
    (*node).grpOperators = grpOperators;
    (*node).grpCollations = grpCollations;
    (*node).numGroups = numGroups;
    (*node).transitionSpace = transitionSpace as uint64;
    (*node).aggParams = null_mut(); /* SS_finalize_plan() will fill this */
    (*node).groupingSets = groupingSets;
    (*node).chain = chain;

    (*plan).qual = qual;
    (*plan).targetlist = tlist;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();

    node
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_windowagg(
    tlist: *mut List,
    wc: *mut WindowClause,
    partNumCols: c_int,
    partColIdx: *mut AttrNumber,
    partOperators: *mut Oid,
    partCollations: *mut Oid,
    ordNumCols: c_int,
    ordColIdx: *mut AttrNumber,
    ordOperators: *mut Oid,
    ordCollations: *mut Oid,
    runCondition: *mut List,
    qual: *mut List,
    topWindow: bool,
    lefttree: *mut Plan,
) -> *mut WindowAgg {
    let node: *mut WindowAgg = makeNode::<WindowAgg>(T_WindowAgg);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*node).winname = (*wc).name;
    (*node).winref = (*wc).winref;
    (*node).partNumCols = partNumCols;
    (*node).partColIdx = partColIdx;
    (*node).partOperators = partOperators;
    (*node).partCollations = partCollations;
    (*node).ordNumCols = ordNumCols;
    (*node).ordColIdx = ordColIdx;
    (*node).ordOperators = ordOperators;
    (*node).ordCollations = ordCollations;
    (*node).frameOptions = (*wc).frameOptions;
    (*node).startOffset = (*wc).startOffset;
    (*node).endOffset = (*wc).endOffset;
    (*node).runCondition = runCondition;
    /* a duplicate of the above for EXPLAIN */
    (*node).runConditionOrig = runCondition;
    (*node).startInRangeFunc = (*wc).startInRangeFunc;
    (*node).endInRangeFunc = (*wc).endInRangeFunc;
    (*node).inRangeColl = (*wc).inRangeColl;
    (*node).inRangeAsc = (*wc).inRangeAsc;
    (*node).inRangeNullsFirst = (*wc).inRangeNullsFirst;
    (*node).topWindow = topWindow;

    (*plan).targetlist = tlist;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();
    (*plan).qual = qual;

    node
}

unsafe fn make_group(
    tlist: *mut List,
    qual: *mut List,
    numGroupCols: c_int,
    grpColIdx: *mut AttrNumber,
    grpOperators: *mut Oid,
    grpCollations: *mut Oid,
    lefttree: *mut Plan,
) -> *mut Group {
    let node: *mut Group = makeNode::<Group>(T_Group);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*node).numCols = numGroupCols;
    (*node).grpColIdx = grpColIdx;
    (*node).grpOperators = grpOperators;
    (*node).grpCollations = grpCollations;

    (*plan).qual = qual;
    (*plan).targetlist = tlist;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();

    node
}

/*
 * pathkeys is a list of PathKeys, identifying the sort columns and semantics.
 * The input plan must already be sorted accordingly.
 *
 * relids identifies the child relation being unique-ified, if any.
 */
unsafe fn make_unique_from_pathkeys(
    lefttree: *mut Plan,
    pathkeys: *mut List,
    numCols: c_int,
    relids: Relids,
) -> *mut Unique {
    pg_func!(make_unique_from_pathkeys);
    let node: *mut Unique = makeNode::<Unique>(T_Unique);
    let plan: *mut Plan = &raw mut (*node).plan;
    let mut keyno: c_int = 0;
    let uniqColIdx: *mut AttrNumber;
    let uniqOperators: *mut Oid;
    let uniqCollations: *mut Oid;
    let mut lc: *mut ListCell;

    (*plan).targetlist = (*lefttree).targetlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();

    /*
     * Convert pathkeys list into arrays of attr indexes and equality
     * operators, as wanted by executor.  This has a lot in common with
     * prepare_sort_from_pathkeys ... maybe unify sometime?
     */
    Assert!(numCols >= 0 && numCols <= list_length(pathkeys));
    uniqColIdx = palloc_array::<AttrNumber>(numCols as Size);
    uniqOperators = palloc_array::<Oid>(numCols as Size);
    uniqCollations = palloc_array::<Oid>(numCols as Size);

    foreach!(lc, pathkeys, {
        let pathkey: *mut PathKey = *lfirst(lc) as *mut PathKey;
        let ec: *mut EquivalenceClass = (*pathkey).pk_eclass;
        let mut em: *mut EquivalenceMember;
        let mut tle: *mut TargetEntry = null_mut();
        let mut pk_datatype: Oid = InvalidOid;
        let eqop: Oid;
        let mut j: *mut ListCell;

        /* Ignore pathkeys beyond the specified number of columns */
        if keyno >= numCols {
            break;
        }

        if (*ec).ec_has_volatile {
            /*
             * If the pathkey's EquivalenceClass is volatile, then it must
             * have come from an ORDER BY clause, and we have to match it to
             * that same targetlist entry.
             */
            if (*ec).ec_sortref == 0 {
                /* can't happen */
                elog!(ERROR, "volatile EquivalenceClass has no sortref");
            }
            tle = get_sortgroupref_tle((*ec).ec_sortref, (*plan).targetlist);
            Assert!(!tle.is_null());
            Assert!(list_length((*ec).ec_members) == 1);
            pk_datatype = (*(*linitial((*ec).ec_members) as *mut EquivalenceMember)).em_datatype;
        } else {
            /*
             * Otherwise, we can use any non-constant expression listed in the
             * pathkey's EquivalenceClass.  For now, we take the first tlist
             * item found in the EC.
             */
            foreach!(j, (*plan).targetlist, {
                tle = *lfirst(j) as *mut TargetEntry;
                em = find_ec_member_matching_expr(ec, (*tle).expr, relids);
                if !em.is_null() {
                    /* found expr already in tlist */
                    pk_datatype = (*em).em_datatype;
                    break;
                }
                tle = null_mut();
            });
        }

        if tle.is_null() {
            elog!(ERROR, "could not find pathkey item to sort");
        }

        /*
         * Look up the correct equality operator from the PathKey's slightly
         * abstracted representation.
         */
        eqop = get_opfamily_member_for_cmptype(
            (*pathkey).pk_opfamily,
            pk_datatype,
            pk_datatype,
            COMPARE_EQ,
        );
        if !OidIsValid(eqop) {
            /* should not happen */
            elog!(
                ERROR,
                "missing operator %d(%u,%u) in opfamily %u",
                COMPARE_EQ as c_int,
                pk_datatype,
                pk_datatype,
                (*pathkey).pk_opfamily
            );
        }

        *uniqColIdx.offset(keyno as isize) = (*tle).resno;
        *uniqOperators.offset(keyno as isize) = eqop;
        *uniqCollations.offset(keyno as isize) = (*ec).ec_collation;

        keyno += 1;
    });

    (*node).numCols = numCols;
    (*node).uniqColIdx = uniqColIdx;
    (*node).uniqOperators = uniqOperators;
    (*node).uniqCollations = uniqCollations;

    node
}

unsafe fn make_gather(
    qptlist: *mut List,
    qpqual: *mut List,
    nworkers: c_int,
    rescan_param: c_int,
    single_copy: bool,
    subplan: *mut Plan,
) -> *mut Gather {
    let node: *mut Gather = makeNode::<Gather>(T_Gather);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = qptlist;
    (*plan).qual = qpqual;
    (*plan).lefttree = subplan;
    (*plan).righttree = null_mut();
    (*node).num_workers = nworkers;
    (*node).rescan_param = rescan_param;
    (*node).single_copy = single_copy;
    (*node).invisible = false;
    (*node).initParam = null_mut();

    node
}

/*
 * groupList is a list of SortGroupClauses, identifying the targetlist
 * items that should be considered by the SetOp filter.  The input plans must
 * already be sorted accordingly, if we're doing SETOP_SORTED mode.
 */
unsafe fn make_setop(
    cmd: SetOpCmd,
    strategy: SetOpStrategy,
    tlist: *mut List,
    lefttree: *mut Plan,
    righttree: *mut Plan,
    groupList: *mut List,
    numGroups: Cardinality,
) -> *mut SetOp {
    let node: *mut SetOp = makeNode::<SetOp>(T_SetOp);
    let plan: *mut Plan = &raw mut (*node).plan;
    let numCols: c_int = list_length(groupList);
    let mut keyno: c_int = 0;
    let cmpColIdx: *mut AttrNumber;
    let cmpOperators: *mut Oid;
    let cmpCollations: *mut Oid;
    let cmpNullsFirst: *mut bool;
    let mut slitem: *mut ListCell;

    (*plan).targetlist = tlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = righttree;

    /*
     * convert SortGroupClause list into arrays of attr indexes and comparison
     * operators, as wanted by executor
     */
    cmpColIdx = palloc_array::<AttrNumber>(numCols as Size);
    cmpOperators = palloc_array::<Oid>(numCols as Size);
    cmpCollations = palloc_array::<Oid>(numCols as Size);
    cmpNullsFirst = palloc_array::<bool>(numCols as Size);

    foreach!(slitem, groupList, {
        let sortcl: *mut SortGroupClause = *lfirst(slitem) as *mut SortGroupClause;
        let tle: *mut TargetEntry = get_sortgroupclause_tle(sortcl, (*plan).targetlist);

        *cmpColIdx.offset(keyno as isize) = (*tle).resno;
        if strategy == SETOP_HASHED {
            *cmpOperators.offset(keyno as isize) = (*sortcl).eqop;
        } else {
            *cmpOperators.offset(keyno as isize) = (*sortcl).sortop;
        }
        Assert!(OidIsValid(*cmpOperators.offset(keyno as isize)));
        *cmpCollations.offset(keyno as isize) = exprCollation((*tle).expr as *const Node);
        *cmpNullsFirst.offset(keyno as isize) = (*sortcl).nulls_first;
        keyno += 1;
    });

    (*node).cmd = cmd;
    (*node).strategy = strategy;
    (*node).numCols = numCols;
    (*node).cmpColIdx = cmpColIdx;
    (*node).cmpOperators = cmpOperators;
    (*node).cmpCollations = cmpCollations;
    (*node).cmpNullsFirst = cmpNullsFirst;
    (*node).numGroups = numGroups;

    node
}

/*
 * make_lockrows
 *	  Build a LockRows plan node
 */
unsafe fn make_lockrows(
    lefttree: *mut Plan,
    rowMarks: *mut List,
    epqParam: c_int,
) -> *mut LockRows {
    let node: *mut LockRows = makeNode::<LockRows>(T_LockRows);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = (*lefttree).targetlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();

    (*node).rowMarks = rowMarks;
    (*node).epqParam = epqParam;

    node
}

/*
 * make_limit
 *	  Build a Limit plan node
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn make_limit(
    lefttree: *mut Plan,
    limitOffset: *mut Node,
    limitCount: *mut Node,
    limitOption: LimitOption,
    uniqNumCols: c_int,
    uniqColIdx: *mut AttrNumber,
    uniqOperators: *mut Oid,
    uniqCollations: *mut Oid,
) -> *mut Limit {
    let node: *mut Limit = makeNode::<Limit>(T_Limit);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = (*lefttree).targetlist;
    (*plan).qual = NIL;
    (*plan).lefttree = lefttree;
    (*plan).righttree = null_mut();

    (*node).limitOffset = limitOffset;
    (*node).limitCount = limitCount;
    (*node).limitOption = limitOption;
    (*node).uniqNumCols = uniqNumCols;
    (*node).uniqColIdx = uniqColIdx;
    (*node).uniqOperators = uniqOperators;
    (*node).uniqCollations = uniqCollations;

    node
}

/*
 * make_gating_result
 *	  Build a Result plan node that performs projection of a subplan, and/or
 *	  applies a one time filter (resconstantqual)
 */
unsafe fn make_gating_result(
    tlist: *mut List,
    resconstantqual: *mut Node,
    subplan: *mut Plan,
) -> *mut Result {
    let node: *mut Result = makeNode::<Result>(T_Result);
    let plan: *mut Plan = &raw mut (*node).plan;

    Assert!(!subplan.is_null());

    (*plan).targetlist = tlist;
    (*plan).qual = NIL;
    (*plan).lefttree = subplan;
    (*plan).righttree = null_mut();
    (*node).result_type = RESULT_TYPE_GATING;
    (*node).resconstantqual = resconstantqual;
    (*node).relids = null_mut();

    node
}

/*
 * make_one_row_result
 *	  Build a Result plan node that returns a single row (or possibly no rows,
 *	  if the one-time filtered defined by resconstantqual returns false)
 *
 * 'rel' should be this path's RelOptInfo. In essence, we're saying that this
 * Result node generates all the tuples for that RelOptInfo. Note that the same
 * consideration can never arise in make_gating_result(), because in that case
 * the tuples are always coming from some subordinate node.
 */
unsafe fn make_one_row_result(
    tlist: *mut List,
    resconstantqual: *mut Node,
    rel: *mut RelOptInfo,
) -> *mut Result {
    let node: *mut Result = makeNode::<Result>(T_Result);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = tlist;
    (*plan).qual = NIL;
    (*plan).lefttree = null_mut();
    (*plan).righttree = null_mut();
    (*node).result_type = if IS_UPPER_REL(rel) {
        RESULT_TYPE_UPPER
    } else if IS_JOIN_REL(rel) {
        RESULT_TYPE_JOIN
    } else {
        RESULT_TYPE_SCAN
    };
    (*node).resconstantqual = resconstantqual;
    (*node).relids = (*rel).relids;

    node
}

/*
 * make_project_set
 *	  Build a ProjectSet plan node
 */
unsafe fn make_project_set(tlist: *mut List, subplan: *mut Plan) -> *mut ProjectSet {
    let node: *mut ProjectSet = makeNode::<ProjectSet>(T_ProjectSet);
    let plan: *mut Plan = &raw mut (*node).plan;

    (*plan).targetlist = tlist;
    (*plan).qual = NIL;
    (*plan).lefttree = subplan;
    (*plan).righttree = null_mut();

    node
}

/*
 * make_modifytable
 *	  Build a ModifyTable plan node
 */
#[allow(clippy::too_many_arguments)]
unsafe fn make_modifytable(
    root: *mut PlannerInfo,
    subplan: *mut Plan,
    operation: CmdType,
    canSetTag: bool,
    nominalRelation: Index,
    rootRelation: Index,
    resultRelations: *mut List,
    updateColnosLists: *mut List,
    withCheckOptionLists: *mut List,
    returningLists: *mut List,
    rowMarks: *mut List,
    onconflict: *mut OnConflictExpr,
    mergeActionLists: *mut List,
    mergeJoinConditions: *mut List,
    epqParam: c_int,
) -> *mut ModifyTable {
    pg_func!(make_modifytable);
    let node: *mut ModifyTable = makeNode::<ModifyTable>(T_ModifyTable);
    let mut returning_old_or_new: bool = false;
    let mut returning_old_or_new_valid: bool = false;
    let mut transition_tables: bool = false;
    let mut transition_tables_valid: bool = false;
    let mut fdw_private_list: *mut List;
    let mut direct_modify_plans: *mut Bitmapset;
    let mut lc: *mut ListCell;
    let mut i: c_int;

    Assert!(
        operation == CMD_MERGE
            || (if operation == CMD_UPDATE {
                list_length(resultRelations) == list_length(updateColnosLists)
            } else {
                updateColnosLists.is_null()
            })
    );
    Assert!(
        withCheckOptionLists.is_null()
            || list_length(resultRelations) == list_length(withCheckOptionLists)
    );
    Assert!(
        returningLists.is_null() || list_length(resultRelations) == list_length(returningLists)
    );

    (*node).plan.lefttree = subplan;
    (*node).plan.righttree = null_mut();
    (*node).plan.qual = NIL;
    /* setrefs.c will fill in the targetlist, if needed */
    (*node).plan.targetlist = NIL;

    (*node).operation = operation;
    (*node).canSetTag = canSetTag;
    (*node).nominalRelation = nominalRelation;
    (*node).rootRelation = rootRelation;
    (*node).resultRelations = resultRelations;
    if onconflict.is_null() {
        (*node).onConflictAction = ONCONFLICT_NONE;
        (*node).onConflictLockStrength = LCS_NONE;
        (*node).onConflictSet = NIL;
        (*node).onConflictCols = NIL;
        (*node).onConflictWhere = null_mut();
        (*node).arbiterIndexes = NIL;
        (*node).exclRelRTI = 0;
        (*node).exclRelTlist = NIL;
    } else {
        (*node).onConflictAction = (*onconflict).action;

        /* Lock strength for ON CONFLICT DO SELECT [FOR UPDATE/SHARE] */
        (*node).onConflictLockStrength = (*onconflict).lockStrength;

        /*
         * Here we convert the ON CONFLICT UPDATE tlist, if any, to the
         * executor's convention of having consecutive resno's.  The actual
         * target column numbers are saved in node->onConflictCols.  (This
         * could be done earlier, but there seems no need to.)
         */
        (*node).onConflictSet = (*onconflict).onConflictSet;
        (*node).onConflictCols = extract_update_targetlist_colnos((*node).onConflictSet);
        (*node).onConflictWhere = (*onconflict).onConflictWhere;

        /*
         * If a set of unique index inference elements was provided (an
         * INSERT...ON CONFLICT "inference specification"), then infer
         * appropriate unique indexes (or throw an error if none are
         * available).
         */
        (*node).arbiterIndexes = infer_arbiter_indexes(root);

        (*node).exclRelRTI = (*onconflict).exclRelIndex as Index;
        (*node).exclRelTlist = (*onconflict).exclRelTlist;
    }
    (*node).updateColnosLists = updateColnosLists;
    (*node).withCheckOptionLists = withCheckOptionLists;
    (*node).returningOldAlias = (*(*root).parse).returningOldAlias;
    (*node).returningNewAlias = (*(*root).parse).returningNewAlias;
    (*node).returningLists = returningLists;
    (*node).rowMarks = rowMarks;
    (*node).mergeActionLists = mergeActionLists;
    (*node).mergeJoinConditions = mergeJoinConditions;
    (*node).epqParam = epqParam;

    /*
     * For each result relation that is a foreign table, allow the FDW to
     * construct private plan data, and accumulate it all into a list.
     */
    fdw_private_list = NIL;
    direct_modify_plans = null_mut();
    i = 0;
    foreach!(lc, resultRelations, {
        let rti: Index = *lfirst_int(lc) as Index;
        let fdwroutine: *mut FdwRoutine;
        let fdw_private: *mut List;
        let mut direct_modify: bool;

        /*
         * If possible, we want to get the FdwRoutine from our RelOptInfo for
         * the table.  But sometimes we don't have a RelOptInfo and must get
         * it the hard way.  (In INSERT, the target relation is not scanned,
         * so it's not a baserel; and there are also corner cases for
         * updatable views where the target rel isn't a baserel.)
         */
        if rti < (*root).simple_rel_array_size as Index
            && !(*(*root).simple_rel_array.add(rti as usize)).is_null()
        {
            let resultRel: *mut RelOptInfo = *(*root).simple_rel_array.add(rti as usize);

            fdwroutine = (*resultRel).fdwroutine;
        } else {
            let rte: *mut RangeTblEntry = planner_rt_fetch(rti, root);

            if (*rte).rtekind == RTE_RELATION && (*rte).relkind == RELKIND_FOREIGN_TABLE as c_char {
                /* Check if the access to foreign tables is restricted */
                if unlikely(
                    (restrict_nonsystem_relation_kind & RESTRICT_RELKIND_FOREIGN_TABLE) != 0,
                ) {
                    /* there must not be built-in foreign tables */
                    Assert!((*rte).relid >= FirstNormalObjectId as Oid);
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!("access to non-system foreign table is restricted")
                    );
                }

                fdwroutine = GetFdwRoutineByRelId((*rte).relid);
            } else {
                fdwroutine = null_mut();
            }
        }

        /*
         * MERGE is not currently supported for foreign tables.  We already
         * checked that when the table mentioned in the query is foreign; but
         * we can still get here if a partitioned table has a foreign table as
         * partition.  Disallow that now, to avoid an uglier error message
         * later.
         */
        if operation == CMD_MERGE && !fdwroutine.is_null() {
            let rte: *mut RangeTblEntry = planner_rt_fetch(rti, root);

            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot execute MERGE on relation \"%s\"",
                    get_rel_name((*rte).relid)
                ),
                errdetail_relkind_not_supported((*rte).relkind)
            );
        }

        /*
         * Try to modify the foreign table directly if (1) the FDW provides
         * callback functions needed for that and (2) there are no local
         * structures that need to be run for each modified row: row-level
         * triggers on the foreign table, stored generated columns, WITH CHECK
         * OPTIONs from parent views, Vars returning OLD/NEW in the RETURNING
         * list, or transition tables on the named relation.
         */
        direct_modify = false;
        if !fdwroutine.is_null()
            && (*fdwroutine).PlanDirectModify.is_some()
            && (*fdwroutine).BeginDirectModify.is_some()
            && (*fdwroutine).IterateDirectModify.is_some()
            && (*fdwroutine).EndDirectModify.is_some()
            && withCheckOptionLists.is_null()
            && !has_row_triggers(root, rti, operation)
            && !has_stored_generated_columns(root, rti)
        {
            /*
             * returning_old_or_new and transition_tables are the same for all
             * result relations, respectively
             */
            if !returning_old_or_new_valid {
                returning_old_or_new =
                    contain_vars_returning_old_or_new((*(*root).parse).returningList as *mut Node);
                returning_old_or_new_valid = true;
            }
            if !returning_old_or_new {
                if !transition_tables_valid {
                    transition_tables = has_transition_tables(root, nominalRelation, operation);
                    transition_tables_valid = true;
                }
                if !transition_tables {
                    direct_modify =
                        (*fdwroutine).PlanDirectModify.unwrap_unchecked()(root, node, rti, i);
                }
            }
        }
        if direct_modify {
            direct_modify_plans = bms_add_member(direct_modify_plans, i);
        }

        if !direct_modify && !fdwroutine.is_null() && (*fdwroutine).PlanForeignModify.is_some() {
            fdw_private = (*fdwroutine).PlanForeignModify.unwrap_unchecked()(root, node, rti, i);
        } else {
            fdw_private = NIL;
        }
        fdw_private_list = lappend(fdw_private_list, fdw_private as *mut c_void);
        i += 1;
    });
    (*node).fdwPrivLists = fdw_private_list;
    (*node).fdwDirectModifyPlans = direct_modify_plans;

    node
}

/*
 * is_projection_capable_path
 *		Check whether a given Path node is able to do projection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_projection_capable_path(path: *mut Path) -> bool {
    /* Most plan types can project, so just list the ones that can't */
    match (*path).pathtype {
        T_Hash | T_Material | T_Memoize | T_Sort | T_IncrementalSort | T_Unique | T_SetOp
        | T_LockRows | T_Limit | T_ModifyTable | T_MergeAppend | T_RecursiveUnion => {
            return false;
        }
        T_CustomScan => {
            if (*castNode::<CustomPath, Path>(T_CustomPath, path)).flags
                & CUSTOMPATH_SUPPORT_PROJECTION as uint32
                != 0
            {
                return true;
            }
            return false;
        }
        T_Append => {
            /*
             * Append can't project, but if an AppendPath is being used to
             * represent a dummy path, what will actually be generated is a
             * Result which can project.
             */
            return IS_DUMMY_APPEND(path);
        }
        T_ProjectSet => {
            /*
             * Although ProjectSet certainly projects, say "no" because we
             * don't want the planner to randomly replace its tlist with
             * something else; the SRFs have to stay at top level.  This might
             * get relaxed later.
             */
            return false;
        }
        _ => {}
    }
    true
}

/*
 * is_projection_capable_plan
 *		Check whether a given Plan node is able to do projection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn is_projection_capable_plan(plan: *mut Plan) -> bool {
    /* Most plan types can project, so just list the ones that can't */
    match nodeTag(plan) {
        T_Hash | T_Material | T_Memoize | T_Sort | T_Unique | T_SetOp | T_LockRows | T_Limit
        | T_ModifyTable | T_Append | T_MergeAppend | T_RecursiveUnion => {
            return false;
        }
        T_CustomScan => {
            if (*(plan as *mut CustomScan)).flags & CUSTOMPATH_SUPPORT_PROJECTION as uint32 != 0 {
                return true;
            }
            return false;
        }
        T_ProjectSet => {
            /*
             * Although ProjectSet certainly projects, say "no" because we
             * don't want the planner to randomly replace its tlist with
             * something else; the SRFs have to stay at top level.  This might
             * get relaxed later.
             */
            return false;
        }
        _ => {}
    }
    true
}
