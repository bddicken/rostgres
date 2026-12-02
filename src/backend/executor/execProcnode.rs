/*-------------------------------------------------------------------------
 *
 * execProcnode.c
 *	 contains dispatch functions which call the appropriate "initialize",
 *	 "get a tuple", and "cleanup" routines for the given node type.
 *	 If the node has children, then it will presumably call ExecInitNode,
 *	 ExecProcNode, or ExecEndNode on its subnodes and do the appropriate
 *	 processing.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execProcnode.rs
 *
 * Ported from execProcnode.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 *	 NOTES
 *		This used to be three files.  It is now all combined into
 *		one file so that it is easier to keep the dispatch routines
 *		in sync when new nodes are added.
 *
 *	 EXAMPLE
 *		Suppose we want the age of the manager of the shoe department and
 *		the number of employees in that department.  So we have the query:
 *
 *				select DEPT.no_emps, EMP.age
 *				from DEPT, EMP
 *				where EMP.name = DEPT.mgr and
 *					  DEPT.name = "shoe"
 *
 *		Suppose the planner gives us the following plan:
 *
 *						Nest Loop (DEPT.mgr = EMP.name)
 *						/		\
 *					   /		 \
 *				   Seq Scan		Seq Scan
 *					DEPT		  EMP
 *				(name = "shoe")
 *
 *		ExecutorStart() is called first.
 *		It calls InitPlan() which calls ExecInitNode() on
 *		the root of the plan -- the nest loop node.
 *
 *	  * ExecInitNode() notices that it is looking at a nest loop and
 *		as the code below demonstrates, it calls ExecInitNestLoop().
 *		Eventually this calls ExecInitNode() on the right and left subplans
 *		and so forth until the entire plan is initialized.  The result
 *		of ExecInitNode() is a plan state tree built with the same structure
 *		as the underlying plan tree.
 *
 *	  * Then when ExecutorRun() is called, it calls ExecutePlan() which calls
 *		ExecProcNode() repeatedly on the top node of the plan state tree.
 *		Each time this happens, ExecProcNode() will end up calling
 *		ExecNestLoop(), which calls ExecProcNode() on its subplans.
 *		Each of these subplans is a sequential scan so ExecSeqScan() is
 *		called.  The slots returned by ExecSeqScan() may contain
 *		tuples which contain the attributes ExecNestLoop() uses to
 *		form the tuples it returns.
 *
 *	  * Eventually ExecSeqScan() stops returning tuples and the nest
 *		loop join ends.  Lastly, ExecutorEnd() calls ExecEndNode() which
 *		calls ExecEndNestLoop() which in turn calls ExecEndNode() on
 *		its subplans which result in ExecEndSeqScan().
 *
 *		This should show how the executor works by having
 *		ExecInitNode(), ExecProcNode() and ExecEndNode() dispatch
 *		their work to the appropriate node support routines which may
 *		in turn call these routines themselves on their subplans.
 */

#![allow(non_snake_case)]

use core::ffi::{c_int, c_void};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitNode(_, _, _));
pg_check_decl!(ExecSetExecProcNode(_, _));
pg_check_decl!(MultiExecProcNode(_));
pg_check_decl!(ExecEndNode(_));
pg_check_decl!(ExecShutdownNode(_));
pg_check_decl!(ExecSetTupleBound(_, _));

/* ------------------------------------------------------------------------
 *		ExecInitNode
 *
 *		Recursively initializes all the nodes in the plan tree rooted
 *		at 'node'.
 *
 *		Inputs:
 *		  'node' is the current node of the plan produced by the query planner
 *		  'estate' is the shared execution state for the plan tree
 *		  'eflags' is a bitwise OR of flag bits described in executor.h
 *
 *		Returns a PlanState node corresponding to the given Plan node.
 * ------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitNode(
    node: *mut Plan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut PlanState {
    pg_func!(ExecInitNode);
    let result: *mut PlanState;
    let mut subps: *mut List;
    let mut l: *mut ListCell;

    /*
     * do nothing when we get to the end of a leaf on tree.
     */
    if node.is_null() {
        return null_mut();
    }

    /*
     * Make sure there's enough stack available. Need to check here, in
     * addition to ExecProcNode() (via ExecProcNodeFirst()), to ensure the
     * stack isn't overrun while initializing the node tree.
     */
    check_stack_depth();

    match nodeTag(node) {
        /*
         * control nodes
         */
        T_Result => {
            result = ExecInitResult(node as *mut Result, estate, eflags) as *mut PlanState;
        }
        T_ProjectSet => {
            result = ExecInitProjectSet(node as *mut ProjectSet, estate, eflags) as *mut PlanState;
        }
        T_ModifyTable => {
            result =
                ExecInitModifyTable(node as *mut ModifyTable, estate, eflags) as *mut PlanState;
        }
        T_Append => {
            result = ExecInitAppend(node as *mut Append, estate, eflags) as *mut PlanState;
        }
        T_MergeAppend => {
            result =
                ExecInitMergeAppend(node as *mut MergeAppend, estate, eflags) as *mut PlanState;
        }
        T_RecursiveUnion => {
            result = ExecInitRecursiveUnion(node as *mut RecursiveUnion, estate, eflags)
                as *mut PlanState;
        }
        T_BitmapAnd => {
            result = ExecInitBitmapAnd(node as *mut BitmapAnd, estate, eflags) as *mut PlanState;
        }
        T_BitmapOr => {
            result = ExecInitBitmapOr(node as *mut BitmapOr, estate, eflags) as *mut PlanState;
        }
        /*
         * scan nodes
         */
        T_SeqScan => {
            result = ExecInitSeqScan(node as *mut SeqScan, estate, eflags) as *mut PlanState;
        }
        T_SampleScan => {
            result = ExecInitSampleScan(node as *mut SampleScan, estate, eflags) as *mut PlanState;
        }
        T_IndexScan => {
            result = ExecInitIndexScan(node as *mut IndexScan, estate, eflags) as *mut PlanState;
        }
        T_IndexOnlyScan => {
            result =
                ExecInitIndexOnlyScan(node as *mut IndexOnlyScan, estate, eflags) as *mut PlanState;
        }
        T_BitmapIndexScan => {
            result = ExecInitBitmapIndexScan(node as *mut BitmapIndexScan, estate, eflags)
                as *mut PlanState;
        }
        T_BitmapHeapScan => {
            result = ExecInitBitmapHeapScan(node as *mut BitmapHeapScan, estate, eflags)
                as *mut PlanState;
        }
        T_TidScan => {
            result = ExecInitTidScan(node as *mut TidScan, estate, eflags) as *mut PlanState;
        }
        T_TidRangeScan => {
            result =
                ExecInitTidRangeScan(node as *mut TidRangeScan, estate, eflags) as *mut PlanState;
        }
        T_SubqueryScan => {
            result =
                ExecInitSubqueryScan(node as *mut SubqueryScan, estate, eflags) as *mut PlanState;
        }
        T_FunctionScan => {
            result =
                ExecInitFunctionScan(node as *mut FunctionScan, estate, eflags) as *mut PlanState;
        }
        T_TableFuncScan => {
            result =
                ExecInitTableFuncScan(node as *mut TableFuncScan, estate, eflags) as *mut PlanState;
        }
        T_ValuesScan => {
            result = ExecInitValuesScan(node as *mut ValuesScan, estate, eflags) as *mut PlanState;
        }
        T_CteScan => {
            result = ExecInitCteScan(node as *mut CteScan, estate, eflags) as *mut PlanState;
        }
        T_NamedTuplestoreScan => {
            result = ExecInitNamedTuplestoreScan(node as *mut NamedTuplestoreScan, estate, eflags)
                as *mut PlanState;
        }
        T_WorkTableScan => {
            result =
                ExecInitWorkTableScan(node as *mut WorkTableScan, estate, eflags) as *mut PlanState;
        }
        T_ForeignScan => {
            result =
                ExecInitForeignScan(node as *mut ForeignScan, estate, eflags) as *mut PlanState;
        }
        T_CustomScan => {
            result = ExecInitCustomScan(node as *mut CustomScan, estate, eflags) as *mut PlanState;
        }
        /*
         * join nodes
         */
        T_NestLoop => {
            result = ExecInitNestLoop(node as *mut NestLoop, estate, eflags) as *mut PlanState;
        }
        T_MergeJoin => {
            result = ExecInitMergeJoin(node as *mut MergeJoin, estate, eflags) as *mut PlanState;
        }
        T_HashJoin => {
            result = ExecInitHashJoin(node as *mut HashJoin, estate, eflags) as *mut PlanState;
        }
        /*
         * materialization nodes
         */
        T_Material => {
            result = ExecInitMaterial(node as *mut Material, estate, eflags) as *mut PlanState;
        }
        T_Sort => {
            result = ExecInitSort(node as *mut Sort, estate, eflags) as *mut PlanState;
        }
        T_IncrementalSort => {
            result = ExecInitIncrementalSort(node as *mut IncrementalSort, estate, eflags)
                as *mut PlanState;
        }
        T_Memoize => {
            result = ExecInitMemoize(node as *mut Memoize, estate, eflags) as *mut PlanState;
        }
        T_Group => {
            result = ExecInitGroup(node as *mut Group, estate, eflags) as *mut PlanState;
        }
        T_Agg => {
            result = ExecInitAgg(node as *mut Agg, estate, eflags) as *mut PlanState;
        }
        T_WindowAgg => {
            result = ExecInitWindowAgg(node as *mut WindowAgg, estate, eflags) as *mut PlanState;
        }
        T_Unique => {
            result = ExecInitUnique(node as *mut Unique, estate, eflags) as *mut PlanState;
        }
        T_Gather => {
            result = ExecInitGather(node as *mut Gather, estate, eflags) as *mut PlanState;
        }
        T_GatherMerge => {
            result =
                ExecInitGatherMerge(node as *mut GatherMerge, estate, eflags) as *mut PlanState;
        }
        T_Hash => {
            result = ExecInitHash(node as *mut Hash, estate, eflags) as *mut PlanState;
        }
        T_SetOp => {
            result = ExecInitSetOp(node as *mut SetOp, estate, eflags) as *mut PlanState;
        }
        T_LockRows => {
            result = ExecInitLockRows(node as *mut LockRows, estate, eflags) as *mut PlanState;
        }
        T_Limit => {
            result = ExecInitLimit(node as *mut Limit, estate, eflags) as *mut PlanState;
        }
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
            /* result = NULL;		keep compiler quiet */
        }
    }

    ExecSetExecProcNode(result, (*result).ExecProcNode);

    /*
     * Initialize any initPlans present in this node.  The planner put them in
     * a separate list for us.
     *
     * The defining characteristic of initplans is that they don't have
     * arguments, so we don't need to evaluate them (in contrast to
     * ExecInitSubPlanExpr()).
     */
    subps = NIL;
    foreach!(l, (*node).initPlan, {
        let subplan: *mut SubPlan = *lfirst(l) as *mut SubPlan;
        let sstate: *mut SubPlanState;

        Assert!(IsA(subplan, T_SubPlan));
        Assert!((*subplan).args == NIL);
        sstate = ExecInitSubPlan(subplan, result);
        subps = lappend(subps, sstate as *mut c_void);
    });
    (*result).initPlan = subps;

    /* Set up instrumentation for this node if requested */
    if (*estate).es_instrument != 0 {
        (*result).instrument = InstrAllocNode((*estate).es_instrument, (*result).async_capable);
    }

    result
}

/*
 * If a node wants to change its ExecProcNode function after ExecInitNode()
 * has finished, it should do so with this function.  That way any wrapper
 * functions can be reinstalled, without the node having to know how that
 * works.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSetExecProcNode(node: *mut PlanState, function: ExecProcNodeMtd) {
    /*
     * Add a wrapper around the ExecProcNode callback that checks stack depth
     * during the first execution and maybe adds an instrumentation wrapper.
     * When the callback is changed after execution has already begun that
     * means we'll superfluously execute ExecProcNodeFirst, but that seems ok.
     */
    (*node).ExecProcNodeReal = function;
    (*node).ExecProcNode = Some(ExecProcNodeFirst);
}

/*
 * ExecProcNode wrapper that performs some one-time checks, before calling
 * the relevant node method (possibly via an instrumentation wrapper).
 */
unsafe extern "C" fn ExecProcNodeFirst(node: *mut PlanState) -> *mut TupleTableSlot {
    /*
     * Perform stack depth check during the first execution of the node.  We
     * only do so the first time round because it turns out to not be cheap on
     * some common architectures (eg. x86).  This relies on the assumption
     * that ExecProcNode calls for a given plan node will always be made at
     * roughly the same stack depth.
     */
    check_stack_depth();

    /*
     * If instrumentation is required, change the wrapper to one that just
     * does instrumentation.  Otherwise we can dispense with all wrappers and
     * have ExecProcNode() directly call the relevant function from now on.
     */
    if !(*node).instrument.is_null() {
        (*node).ExecProcNode = Some(ExecProcNodeInstr);
    } else {
        (*node).ExecProcNode = (*node).ExecProcNodeReal;
    }

    (*node).ExecProcNode.unwrap_unchecked()(node)
}

/* ----------------------------------------------------------------
 *		MultiExecProcNode
 *
 *		Execute a node that doesn't return individual tuples
 *		(it might return a hashtable, bitmap, etc).  Caller should
 *		check it got back the expected kind of Node.
 *
 * This has essentially the same responsibilities as ExecProcNode,
 * but it does not do InstrStartNode/InstrStopNode (mainly because
 * it can't tell how many returned tuples to count).  Each per-node
 * function must provide its own instrumentation support.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiExecProcNode(node: *mut PlanState) -> *mut Node {
    pg_func!(MultiExecProcNode);
    let result: *mut Node;

    check_stack_depth();

    CHECK_FOR_INTERRUPTS();

    if !(*node).chgParam.is_null() {
        /* something changed */
        ExecReScan(node); /* let ReScan handle this */
    }

    match nodeTag(node) {
        /*
         * Only node types that actually support multiexec will be listed
         */
        T_HashState => {
            result = MultiExecHash(node as *mut HashState);
        }

        T_BitmapIndexScanState => {
            result = MultiExecBitmapIndexScan(node as *mut BitmapIndexScanState);
        }

        T_BitmapAndState => {
            result = MultiExecBitmapAnd(node as *mut BitmapAndState);
        }

        T_BitmapOrState => {
            result = MultiExecBitmapOr(node as *mut BitmapOrState);
        }

        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
            /* result = NULL; */
        }
    }

    result
}

/* ----------------------------------------------------------------
 *		ExecEndNode
 *
 *		Recursively cleans up all the nodes in the plan rooted
 *		at 'node'.
 *
 *		After this operation, the query plan will not be able to be
 *		processed any further.  This should be called only after
 *		the query plan has been fully executed.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndNode(node: *mut PlanState) {
    pg_func!(ExecEndNode);
    /*
     * do nothing when we get to the end of a leaf on tree.
     */
    if node.is_null() {
        return;
    }

    /*
     * Make sure there's enough stack available. Need to check here, in
     * addition to ExecProcNode() (via ExecProcNodeFirst()), because it's not
     * guaranteed that ExecProcNode() is reached for all nodes.
     */
    check_stack_depth();

    if !(*node).chgParam.is_null() {
        bms_free((*node).chgParam);
        (*node).chgParam = null_mut();
    }

    match nodeTag(node) {
        /*
         * Make sure there's enough stack available. Need to check here, in
         * addition to ExecProcNode() (via ExecProcNodeFirst()), because it's not
         * guaranteed that ExecProcNode() is reached for all nodes.
         */
        /*
         * control nodes
         */
        T_ResultState => {
            ExecEndResult(node as *mut ResultState);
        }
        T_ProjectSetState => {
            ExecEndProjectSet(node as *mut ProjectSetState);
        }
        T_ModifyTableState => {
            ExecEndModifyTable(node as *mut ModifyTableState);
        }
        T_AppendState => {
            ExecEndAppend(node as *mut AppendState);
        }
        T_MergeAppendState => {
            ExecEndMergeAppend(node as *mut MergeAppendState);
        }
        T_RecursiveUnionState => {
            ExecEndRecursiveUnion(node as *mut RecursiveUnionState);
        }
        T_BitmapAndState => {
            ExecEndBitmapAnd(node as *mut BitmapAndState);
        }
        T_BitmapOrState => {
            ExecEndBitmapOr(node as *mut BitmapOrState);
        }
        /*
         * scan nodes
         */
        T_SeqScanState => {
            ExecEndSeqScan(node as *mut SeqScanState);
        }
        T_SampleScanState => {
            ExecEndSampleScan(node as *mut SampleScanState);
        }
        T_GatherState => {
            ExecEndGather(node as *mut GatherState);
        }
        T_GatherMergeState => {
            ExecEndGatherMerge(node as *mut GatherMergeState);
        }
        T_IndexScanState => {
            ExecEndIndexScan(node as *mut IndexScanState);
        }
        T_IndexOnlyScanState => {
            ExecEndIndexOnlyScan(node as *mut IndexOnlyScanState);
        }
        T_BitmapIndexScanState => {
            ExecEndBitmapIndexScan(node as *mut BitmapIndexScanState);
        }
        T_BitmapHeapScanState => {
            ExecEndBitmapHeapScan(node as *mut BitmapHeapScanState);
        }
        T_TidScanState => {
            ExecEndTidScan(node as *mut TidScanState);
        }
        T_TidRangeScanState => {
            ExecEndTidRangeScan(node as *mut TidRangeScanState);
        }
        T_SubqueryScanState => {
            ExecEndSubqueryScan(node as *mut SubqueryScanState);
        }
        T_FunctionScanState => {
            ExecEndFunctionScan(node as *mut FunctionScanState);
        }
        T_TableFuncScanState => {
            ExecEndTableFuncScan(node as *mut TableFuncScanState);
        }
        T_CteScanState => {
            ExecEndCteScan(node as *mut CteScanState);
        }
        T_ForeignScanState => {
            ExecEndForeignScan(node as *mut ForeignScanState);
        }
        T_CustomScanState => {
            ExecEndCustomScan(node as *mut CustomScanState);
        }
        /*
         * join nodes
         */
        T_NestLoopState => {
            ExecEndNestLoop(node as *mut NestLoopState);
        }
        T_MergeJoinState => {
            ExecEndMergeJoin(node as *mut MergeJoinState);
        }
        T_HashJoinState => {
            ExecEndHashJoin(node as *mut HashJoinState);
        }
        /*
         * materialization nodes
         */
        T_MaterialState => {
            ExecEndMaterial(node as *mut MaterialState);
        }
        T_SortState => {
            ExecEndSort(node as *mut SortState);
        }
        T_IncrementalSortState => {
            ExecEndIncrementalSort(node as *mut IncrementalSortState);
        }
        T_MemoizeState => {
            ExecEndMemoize(node as *mut MemoizeState);
        }
        T_GroupState => {
            ExecEndGroup(node as *mut GroupState);
        }
        T_AggState => {
            ExecEndAgg(node as *mut AggState);
        }
        T_WindowAggState => {
            ExecEndWindowAgg(node as *mut WindowAggState);
        }
        T_UniqueState => {
            ExecEndUnique(node as *mut UniqueState);
        }
        T_HashState => {
            ExecEndHash(node as *mut HashState);
        }
        T_SetOpState => {
            ExecEndSetOp(node as *mut SetOpState);
        }
        T_LockRowsState => {
            ExecEndLockRows(node as *mut LockRowsState);
        }
        T_LimitState => {
            ExecEndLimit(node as *mut LimitState);
        }
        /* No clean up actions for these nodes. */
        T_ValuesScanState | T_NamedTuplestoreScanState | T_WorkTableScanState => {}
        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
}

/*
 * ExecShutdownNode
 *
 * Give execution nodes a chance to stop asynchronous resource consumption
 * and release any resources still held.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecShutdownNode(node: *mut PlanState) {
    let _ = ExecShutdownNode_walker(node, null_mut());
}

unsafe extern "C" fn ExecShutdownNode_walker(node: *mut PlanState, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }

    check_stack_depth();

    /*
     * Treat the node as running while we shut it down, but only if it's run
     * at least once already.  We don't expect much CPU consumption during
     * node shutdown, but in the case of Gather or Gather Merge, we may shut
     * down workers at this stage.  If so, their buffer usage will get
     * propagated into pgBufferUsage at this point, and we want to make sure
     * that it gets associated with the Gather node.  We skip this if the node
     * has never been executed, so as to avoid incorrectly making it appear
     * that it has.
     */
    if !(*node).instrument.is_null() && (*(*node).instrument).running {
        InstrStartNode((*node).instrument);
    }

    planstate_tree_walker(node, ExecShutdownNode_walker, context);

    match nodeTag(node) {
        T_GatherState => {
            ExecShutdownGather(node as *mut GatherState);
        }
        T_ForeignScanState => {
            ExecShutdownForeignScan(node as *mut ForeignScanState);
        }
        T_CustomScanState => {
            ExecShutdownCustomScan(node as *mut CustomScanState);
        }
        T_GatherMergeState => {
            ExecShutdownGatherMerge(node as *mut GatherMergeState);
        }
        T_HashState => {
            ExecShutdownHash(node as *mut HashState);
        }
        T_HashJoinState => {
            ExecShutdownHashJoin(node as *mut HashJoinState);
        }
        _ => {}
    }

    /* Stop the node if we started it above, reporting 0 tuples. */
    if !(*node).instrument.is_null() && (*(*node).instrument).running {
        InstrStopNode((*node).instrument, 0.0);
    }

    false
}

/*
 * ExecSetTupleBound
 *
 * Set a tuple bound for a planstate node.  This lets child plan nodes
 * optimize based on the knowledge that the maximum number of tuples that
 * their parent will demand is limited.  The tuple bound for a node may
 * only be changed between scans (i.e., after node initialization or just
 * before an ExecReScan call).
 *
 * Any negative tuples_needed value means "no limit", which should be the
 * default assumption when this is not called at all for a particular node.
 *
 * Note: if this is called repeatedly on a plan tree, the exact same set
 * of nodes must be updated with the new limit each time; be careful that
 * only unchanging conditions are tested here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSetTupleBound(tuples_needed: int64, child_node: *mut PlanState) {
    /*
     * Since this function recurses, in principle we should check stack depth
     * here.  In practice, it's probably pointless since the earlier node
     * initialization tree traversal would surely have consumed more stack.
     */
    if IsA(child_node, T_SortState) {
        /*
         * If it is a Sort node, notify it that it can use bounded sort.
         *
         * Note: it is the responsibility of nodeSort.c to react properly to
         * changes of these parameters.  If we ever redesign this, it'd be a
         * good idea to integrate this signaling with the parameter-change
         * mechanism.
         */
        let sortState: *mut SortState = child_node as *mut SortState;

        if tuples_needed < 0 {
            /* make sure flag gets reset if needed upon rescan */
            (*sortState).bounded = false;
        } else {
            (*sortState).bounded = true;
            (*sortState).bound = tuples_needed;
        }
    } else if IsA(child_node, T_IncrementalSortState) {
        /*
         * If it is an IncrementalSort node, notify it that it can use bounded
         * sort.
         *
         * Note: it is the responsibility of nodeIncrementalSort.c to react
         * properly to changes of these parameters.  If we ever redesign this,
         * it'd be a good idea to integrate this signaling with the
         * parameter-change mechanism.
         */
        let sortState: *mut IncrementalSortState = child_node as *mut IncrementalSortState;

        if tuples_needed < 0 {
            /* make sure flag gets reset if needed upon rescan */
            (*sortState).bounded = false;
        } else {
            (*sortState).bounded = true;
            (*sortState).bound = tuples_needed;
        }
    } else if IsA(child_node, T_AppendState) {
        /*
         * If it is an Append, we can apply the bound to any nodes that are
         * children of the Append, since the Append surely need read no more
         * than that many tuples from any one input.
         */
        let aState: *mut AppendState = child_node as *mut AppendState;
        let mut i: c_int;

        i = 0;
        while i < (*aState).as_nplans {
            ExecSetTupleBound(tuples_needed, *(*aState).appendplans.add(i as usize));
            i += 1;
        }
    } else if IsA(child_node, T_MergeAppendState) {
        /*
         * If it is a MergeAppend, we can apply the bound to any nodes that
         * are children of the MergeAppend, since the MergeAppend surely need
         * read no more than that many tuples from any one input.
         */
        let maState: *mut MergeAppendState = child_node as *mut MergeAppendState;
        let mut i: c_int;

        i = 0;
        while i < (*maState).ms_nplans {
            ExecSetTupleBound(tuples_needed, *(*maState).mergeplans.add(i as usize));
            i += 1;
        }
    } else if IsA(child_node, T_ResultState) {
        /*
         * Similarly, for a projecting Result, we can apply the bound to its
         * child node.
         *
         * If Result supported qual checking, we'd have to punt on seeing a
         * qual.  Note that having a resconstantqual is not a showstopper: if
         * that condition succeeds it affects nothing, while if it fails, no
         * rows will be demanded from the Result child anyway.
         */
        if !outerPlanState(child_node).is_null() {
            ExecSetTupleBound(tuples_needed, outerPlanState(child_node));
        }
    } else if IsA(child_node, T_SubqueryScanState) {
        /*
         * We can also descend through SubqueryScan, but only if it has no
         * qual (otherwise it might discard rows).
         */
        let subqueryState: *mut SubqueryScanState = child_node as *mut SubqueryScanState;

        if (*subqueryState).ss.ps.qual.is_null() {
            ExecSetTupleBound(tuples_needed, (*subqueryState).subplan);
        }
    } else if IsA(child_node, T_GatherState) {
        /*
         * A Gather node can propagate the bound to its workers.  As with
         * MergeAppend, no one worker could possibly need to return more
         * tuples than the Gather itself needs to.
         *
         * Note: As with Sort, the Gather node is responsible for reacting
         * properly to changes to this parameter.
         */
        let gstate: *mut GatherState = child_node as *mut GatherState;

        (*gstate).tuples_needed = tuples_needed;

        /* Also pass down the bound to our own copy of the child plan */
        ExecSetTupleBound(tuples_needed, outerPlanState(child_node));
    } else if IsA(child_node, T_GatherMergeState) {
        /* Same comments as for Gather */
        let gstate: *mut GatherMergeState = child_node as *mut GatherMergeState;

        (*gstate).tuples_needed = tuples_needed;

        ExecSetTupleBound(tuples_needed, outerPlanState(child_node));
    }

    /*
     * In principle we could descend through any plan node type that is
     * certain not to discard or combine input rows; but on seeing a node that
     * can do that, we can't propagate the bound any further.  For the moment
     * it's unclear that any other cases are worth checking here.
     */
}
