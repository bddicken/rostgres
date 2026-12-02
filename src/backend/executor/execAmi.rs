/*-------------------------------------------------------------------------
 *
 * execAmi.rs
 *	  miscellaneous executor access method routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *	src/backend/executor/execAmi.rs
 *
 * Ported from execAmi.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::*;

use pg_sys::*;

pg_check_decl!(ExecReScan(_));
pg_check_decl!(ExecMarkPos(_));
pg_check_decl!(ExecRestrPos(_));
pg_check_decl!(ExecSupportsMarkRestore(_));
pg_check_decl!(ExecSupportsBackwardScan(_));
pg_check_decl!(ExecMaterializesOutput(_));

/*
 * ExecReScan
 *		Reset a plan node so that its output can be re-scanned.
 *
 * Note that if the plan node has parameters that have changed value,
 * the output might be different from last time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScan(node: *mut PlanState) {
    pg_func!(ExecReScan);

    /* If collecting timing stats, update them */
    if !(*node).instrument.is_null() {
        InstrEndLoop((*node).instrument);
    }

    /*
     * If we have changed parameters, propagate that info.
     *
     * Note: ExecReScanSetParamPlan() can add bits to node->chgParam,
     * corresponding to the output param(s) that the InitPlan will update.
     * Since we make only one pass over the list, that means that an InitPlan
     * can depend on the output param(s) of a sibling InitPlan only if that
     * sibling appears earlier in the list.  This is workable for now given
     * the limited ways in which one InitPlan could depend on another, but
     * eventually we might need to work harder (or else make the planner
     * enlarge the extParam/allParam sets to include the params of depended-on
     * InitPlans).
     */
    if !(*node).chgParam.is_null() {
        let mut l: *mut ListCell;

        foreach!(l, (*node).initPlan, {
            let sstate: *mut SubPlanState = *lfirst(l) as *mut SubPlanState;
            let splan: *mut PlanState = (*sstate).planstate;

            if !(*(*splan).plan).extParam.is_null() {
                /* don't care about child
                 * local Params */
                UpdateChangedParamSet(splan, (*node).chgParam);
            }
            if !(*splan).chgParam.is_null() {
                ExecReScanSetParamPlan(sstate, node);
            }
        });
        foreach!(l, (*node).subPlan, {
            let sstate: *mut SubPlanState = *lfirst(l) as *mut SubPlanState;
            let splan: *mut PlanState = (*sstate).planstate;

            if !(*(*splan).plan).extParam.is_null() {
                UpdateChangedParamSet(splan, (*node).chgParam);
            }

            /*
             * Mark the hash table stale.  This is tracked per SubPlanState,
             * since several of them can share one subplan PlanState.
             */
            if !(*splan).chgParam.is_null() {
                (*sstate).hashtablestale = true;
            }
        });
        /* Well. Now set chgParam for child trees. */
        if !outerPlanState(node).is_null() {
            UpdateChangedParamSet(outerPlanState(node), (*node).chgParam);
        }
        if !innerPlanState(node).is_null() {
            UpdateChangedParamSet(innerPlanState(node), (*node).chgParam);
        }
    }

    /* Call expression callbacks */
    if !(*node).ps_ExprContext.is_null() {
        ReScanExprContext((*node).ps_ExprContext);
    }

    /* And do node-type-specific processing */
    match nodeTag(node) {
        T_ResultState => {
            ExecReScanResult(node as *mut ResultState);
        }

        T_ProjectSetState => {
            ExecReScanProjectSet(node as *mut ProjectSetState);
        }

        T_ModifyTableState => {
            ExecReScanModifyTable(node as *mut ModifyTableState);
        }

        T_AppendState => {
            ExecReScanAppend(node as *mut AppendState);
        }

        T_MergeAppendState => {
            ExecReScanMergeAppend(node as *mut MergeAppendState);
        }

        T_RecursiveUnionState => {
            ExecReScanRecursiveUnion(node as *mut RecursiveUnionState);
        }

        T_BitmapAndState => {
            ExecReScanBitmapAnd(node as *mut BitmapAndState);
        }

        T_BitmapOrState => {
            ExecReScanBitmapOr(node as *mut BitmapOrState);
        }

        T_SeqScanState => {
            ExecReScanSeqScan(node as *mut SeqScanState);
        }

        T_SampleScanState => {
            ExecReScanSampleScan(node as *mut SampleScanState);
        }

        T_GatherState => {
            ExecReScanGather(node as *mut GatherState);
        }

        T_GatherMergeState => {
            ExecReScanGatherMerge(node as *mut GatherMergeState);
        }

        T_IndexScanState => {
            ExecReScanIndexScan(node as *mut IndexScanState);
        }

        T_IndexOnlyScanState => {
            ExecReScanIndexOnlyScan(node as *mut IndexOnlyScanState);
        }

        T_BitmapIndexScanState => {
            ExecReScanBitmapIndexScan(node as *mut BitmapIndexScanState);
        }

        T_BitmapHeapScanState => {
            ExecReScanBitmapHeapScan(node as *mut BitmapHeapScanState);
        }

        T_TidScanState => {
            ExecReScanTidScan(node as *mut TidScanState);
        }

        T_TidRangeScanState => {
            ExecReScanTidRangeScan(node as *mut TidRangeScanState);
        }

        T_SubqueryScanState => {
            ExecReScanSubqueryScan(node as *mut SubqueryScanState);
        }

        T_FunctionScanState => {
            ExecReScanFunctionScan(node as *mut FunctionScanState);
        }

        T_TableFuncScanState => {
            ExecReScanTableFuncScan(node as *mut TableFuncScanState);
        }

        T_ValuesScanState => {
            ExecReScanValuesScan(node as *mut ValuesScanState);
        }

        T_CteScanState => {
            ExecReScanCteScan(node as *mut CteScanState);
        }

        T_NamedTuplestoreScanState => {
            ExecReScanNamedTuplestoreScan(node as *mut NamedTuplestoreScanState);
        }

        T_WorkTableScanState => {
            ExecReScanWorkTableScan(node as *mut WorkTableScanState);
        }

        T_ForeignScanState => {
            ExecReScanForeignScan(node as *mut ForeignScanState);
        }

        T_CustomScanState => {
            ExecReScanCustomScan(node as *mut CustomScanState);
        }

        T_NestLoopState => {
            ExecReScanNestLoop(node as *mut NestLoopState);
        }

        T_MergeJoinState => {
            ExecReScanMergeJoin(node as *mut MergeJoinState);
        }

        T_HashJoinState => {
            ExecReScanHashJoin(node as *mut HashJoinState);
        }

        T_MaterialState => {
            ExecReScanMaterial(node as *mut MaterialState);
        }

        T_MemoizeState => {
            ExecReScanMemoize(node as *mut MemoizeState);
        }

        T_SortState => {
            ExecReScanSort(node as *mut SortState);
        }

        T_IncrementalSortState => {
            ExecReScanIncrementalSort(node as *mut IncrementalSortState);
        }

        T_GroupState => {
            ExecReScanGroup(node as *mut GroupState);
        }

        T_AggState => {
            ExecReScanAgg(node as *mut AggState);
        }

        T_WindowAggState => {
            ExecReScanWindowAgg(node as *mut WindowAggState);
        }

        T_UniqueState => {
            ExecReScanUnique(node as *mut UniqueState);
        }

        T_HashState => {
            ExecReScanHash(node as *mut HashState);
        }

        T_SetOpState => {
            ExecReScanSetOp(node as *mut SetOpState);
        }

        T_LockRowsState => {
            ExecReScanLockRows(node as *mut LockRowsState);
        }

        T_LimitState => {
            ExecReScanLimit(node as *mut LimitState);
        }

        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }

    if !(*node).chgParam.is_null() {
        bms_free((*node).chgParam);
        (*node).chgParam = core::ptr::null_mut();
    }
}

/*
 * ExecMarkPos
 *
 * Marks the current scan position.
 *
 * NOTE: mark/restore capability is currently needed only for plan nodes
 * that are the immediate inner child of a MergeJoin node.  Since MergeJoin
 * requires sorted input, there is never any need to support mark/restore in
 * node types that cannot produce sorted output.  There are some cases in
 * which a node can pass through sorted data from its child; if we don't
 * implement mark/restore for such a node type, the planner compensates by
 * inserting a Material node above that node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecMarkPos(node: *mut PlanState) {
    pg_func!(ExecMarkPos);

    match nodeTag(node) {
        T_IndexScanState => {
            ExecIndexMarkPos(node as *mut IndexScanState);
        }

        T_IndexOnlyScanState => {
            ExecIndexOnlyMarkPos(node as *mut IndexOnlyScanState);
        }

        T_CustomScanState => {
            ExecCustomMarkPos(node as *mut CustomScanState);
        }

        T_MaterialState => {
            ExecMaterialMarkPos(node as *mut MaterialState);
        }

        T_SortState => {
            ExecSortMarkPos(node as *mut SortState);
        }

        T_ResultState => {
            ExecResultMarkPos(node as *mut ResultState);
        }

        _ => {
            /* don't make hard error unless caller asks to restore... */
            elog!(DEBUG2, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
}

/*
 * ExecRestrPos
 *
 * restores the scan position previously saved with ExecMarkPos()
 *
 * NOTE: the semantics of this are that the first ExecProcNode following
 * the restore operation will yield the same tuple as the first one following
 * the mark operation.  It is unspecified what happens to the plan node's
 * result TupleTableSlot.  (In most cases the result slot is unchanged by
 * a restore, but the node may choose to clear it or to load it with the
 * restored-to tuple.)	Hence the caller should discard any previously
 * returned TupleTableSlot after doing a restore.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecRestrPos(node: *mut PlanState) {
    pg_func!(ExecRestrPos);

    match nodeTag(node) {
        T_IndexScanState => {
            ExecIndexRestrPos(node as *mut IndexScanState);
        }

        T_IndexOnlyScanState => {
            ExecIndexOnlyRestrPos(node as *mut IndexOnlyScanState);
        }

        T_CustomScanState => {
            ExecCustomRestrPos(node as *mut CustomScanState);
        }

        T_MaterialState => {
            ExecMaterialRestrPos(node as *mut MaterialState);
        }

        T_SortState => {
            ExecSortRestrPos(node as *mut SortState);
        }

        T_ResultState => {
            ExecResultRestrPos(node as *mut ResultState);
        }

        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
}

/*
 * ExecSupportsMarkRestore - does a Path support mark/restore?
 *
 * This is used during planning and so must accept a Path, not a Plan.
 * We keep it here to be adjacent to the routines above, which also must
 * know which plan types support mark/restore.
 */
#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)]
pub unsafe extern "C" fn ExecSupportsMarkRestore(pathnode: *mut Path) -> bool {
    /*
     * For consistency with the routines above, we do not examine the nodeTag
     * but rather the pathtype, which is the Plan node type the Path would
     * produce.
     */
    match (*pathnode).pathtype {
        T_IndexScan | T_IndexOnlyScan => {
            /*
             * Not all index types support mark/restore.
             */
            return (*(*castNode::<IndexPath, Path>(T_IndexPath, pathnode)).indexinfo).amcanmarkpos;
        }

        T_Material | T_Sort => {
            return true;
        }

        T_CustomScan => {
            if ((*castNode::<CustomPath, Path>(T_CustomPath, pathnode)).flags
                & CUSTOMPATH_SUPPORT_MARK_RESTORE as uint32)
                != 0
            {
                return true;
            }
            return false;
        }

        T_Result => {
            /*
             * Result supports mark/restore iff it has a child plan that does.
             *
             * We have to be careful here because there is more than one Path
             * type that can produce a Result plan node.
             */
            if IsA(pathnode, T_ProjectionPath) {
                return ExecSupportsMarkRestore((*(pathnode as *mut ProjectionPath)).subpath);
            } else if IsA(pathnode, T_MinMaxAggPath) {
                return false; /* childless Result */
            } else if IsA(pathnode, T_GroupResultPath) {
                return false; /* childless Result */
            } else {
                /* Simple RTE_RESULT base relation */
                Assert!(IsA(pathnode, T_Path));
                return false; /* childless Result */
            }
        }

        T_Append => {
            let appendPath: *mut AppendPath = castNode::<AppendPath, Path>(T_AppendPath, pathnode);

            /*
             * If there's exactly one child, then there will be no Append
             * in the final plan, so we can handle mark/restore if the
             * child plan node can.
             */
            if list_length((*appendPath).subpaths) == 1 {
                return ExecSupportsMarkRestore(*linitial((*appendPath).subpaths) as *mut Path);
            }
            /* Otherwise, Append can't handle it */
            return false;
        }

        T_MergeAppend => {
            let mapath: *mut MergeAppendPath =
                castNode::<MergeAppendPath, Path>(T_MergeAppendPath, pathnode);

            /*
             * Like the Append case above, single-subpath MergeAppends
             * won't be in the final plan, so just return the child's
             * mark/restore ability.
             */
            if list_length((*mapath).subpaths) == 1 {
                return ExecSupportsMarkRestore(*linitial((*mapath).subpaths) as *mut Path);
            }
            /* Otherwise, MergeAppend can't handle it */
            return false;
        }

        _ => {}
    }

    false
}

/*
 * ExecSupportsBackwardScan - does a plan type support backwards scanning?
 *
 * Ideally, all plan types would support backwards scan, but that seems
 * unlikely to happen soon.  In some cases, a plan node passes the backwards
 * scan down to its children, and so supports backwards scan only if its
 * children do.  Therefore, this routine must be passed a complete plan tree.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)]
pub unsafe extern "C" fn ExecSupportsBackwardScan(node: *mut Plan) -> bool {
    if node.is_null() {
        return false;
    }

    /*
     * Parallel-aware nodes return a subset of the tuples in each worker, and
     * in general we can't expect to have enough bookkeeping state to know
     * which ones we returned in this worker as opposed to some other worker.
     */
    if (*node).parallel_aware {
        return false;
    }

    match nodeTag(node) {
        T_Result => {
            if !outerPlan(node).is_null() {
                ExecSupportsBackwardScan(outerPlan(node))
            } else {
                false
            }
        }

        T_Append => {
            let mut l: *mut ListCell;

            /* With async, tuples may be interleaved, so can't back up. */
            if (*(node as *mut Append)).nasyncplans > 0 {
                return false;
            }

            foreach!(l, (*(node as *mut Append)).appendplans, {
                if !ExecSupportsBackwardScan(*lfirst(l) as *mut Plan) {
                    return false;
                }
            });
            /* need not check tlist because Append doesn't evaluate it */
            true
        }

        T_SampleScan => {
            /* Simplify life for tablesample methods by disallowing this */
            false
        }

        T_Gather => false,

        T_IndexScan => IndexSupportsBackwardScan((*(node as *mut IndexScan)).indexid),

        T_IndexOnlyScan => IndexSupportsBackwardScan((*(node as *mut IndexOnlyScan)).indexid),

        T_SubqueryScan => ExecSupportsBackwardScan((*(node as *mut SubqueryScan)).subplan),

        T_CustomScan => {
            if ((*(node as *mut CustomScan)).flags & CUSTOMPATH_SUPPORT_BACKWARD_SCAN as uint32)
                != 0
            {
                return true;
            }
            false
        }

        T_SeqScan | T_TidScan | T_TidRangeScan | T_FunctionScan | T_ValuesScan | T_CteScan
        | T_Material | T_Sort => {
            /* these don't evaluate tlist */
            true
        }

        T_IncrementalSort => {
            /*
             * Unlike full sort, incremental sort keeps only a single group of
             * tuples in memory, so it can't scan backwards.
             */
            false
        }

        T_LockRows | T_Limit => ExecSupportsBackwardScan(outerPlan(node)),

        _ => false,
    }
}

/*
 * An IndexScan or IndexOnlyScan node supports backward scan only if the
 * index's AM does.
 */
unsafe fn IndexSupportsBackwardScan(indexid: Oid) -> bool {
    pg_func!(IndexSupportsBackwardScan);
    let result: bool;
    let ht_idxrel: HeapTuple;
    let idxrelrec: Form_pg_class;
    let amroutine: *const IndexAmRoutine;

    /* Fetch the pg_class tuple of the index relation */
    ht_idxrel = SearchSysCache1(RELOID, ObjectIdGetDatum(indexid));
    if !HeapTupleIsValid(ht_idxrel) {
        elog!(ERROR, "cache lookup failed for relation %u", indexid);
    }
    idxrelrec = GETSTRUCT(ht_idxrel) as Form_pg_class;

    /* Fetch the index AM's API struct */
    amroutine = GetIndexAmRoutineByAmId((*idxrelrec).relam, false);

    result = (*amroutine).amcanbackward;

    ReleaseSysCache(ht_idxrel);

    result
}

/*
 * ExecMaterializesOutput - does a plan type materialize its output?
 *
 * Returns true if the plan node type is one that automatically materializes
 * its output (typically by keeping it in a tuplestore).  For such plans,
 * a rescan without any parameter change will have zero startup cost and
 * very low per-tuple cost.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecMaterializesOutput(plantype: NodeTag) -> bool {
    match plantype {
        T_Material
        | T_FunctionScan
        | T_TableFuncScan
        | T_CteScan
        | T_NamedTuplestoreScan
        | T_WorkTableScan
        | T_Sort => {
            return true;
        }

        _ => {}
    }

    false
}
