/*-------------------------------------------------------------------------
 *
 * nodeForeignscan.rs
 *	  Routines to support scans of foreign tables
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeForeignscan.rs
 *
 * Ported from nodeForeignscan.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *
 *		ExecForeignScan			scans a foreign table.
 *		ExecInitForeignScan		creates and initializes state info.
 *		ExecReScanForeignScan	rescans the foreign relation.
 *		ExecEndForeignScan		releases any resources allocated.
 */

use core::ffi::{c_int, c_void};
use core::mem::transmute;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitForeignScan(_, _, _));
pg_check_decl!(ExecEndForeignScan(_));
pg_check_decl!(ExecReScanForeignScan(_));
pg_check_decl!(ExecForeignScanEstimate(_, _));
pg_check_decl!(ExecForeignScanInitializeDSM(_, _));
pg_check_decl!(ExecForeignScanReInitializeDSM(_, _));
pg_check_decl!(ExecForeignScanInitializeWorker(_, _));
pg_check_decl!(ExecShutdownForeignScan(_));
pg_check_decl!(ExecAsyncForeignScanRequest(_));
pg_check_decl!(ExecAsyncForeignScanConfigureWait(_));
pg_check_decl!(ExecAsyncForeignScanNotify(_));

/* (ExecScanAccessMtd) ForeignNext */
#[inline(always)]
unsafe fn ForeignNext_mtd() -> ExecScanAccessMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut ForeignScanState) -> *mut TupleTableSlot,
        unsafe extern "C" fn(*mut ScanState) -> *mut TupleTableSlot,
    >(ForeignNext))
}

/* (ExecScanRecheckMtd) ForeignRecheck */
#[inline(always)]
unsafe fn ForeignRecheck_mtd() -> ExecScanRecheckMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut ForeignScanState, *mut TupleTableSlot) -> bool,
        unsafe extern "C" fn(*mut ScanState, *mut TupleTableSlot) -> bool,
    >(ForeignRecheck))
}

/* ----------------------------------------------------------------
 *		ForeignNext
 *
 *		This is a workhorse for ExecForeignScan
 * ----------------------------------------------------------------
 */
/* the C ABI because its address is passed as an ExecScanAccessMtd */
unsafe extern "C" fn ForeignNext(node: *mut ForeignScanState) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot;
    let plan: *mut ForeignScan = (*node).ss.ps.plan as *mut ForeignScan;
    let econtext: *mut ExprContext = (*node).ss.ps.ps_ExprContext;
    let oldcontext: MemoryContext;

    /* Call the Iterate function in short-lived context */
    oldcontext = MemoryContextSwitchTo((*econtext).ecxt_per_tuple_memory);
    if (*plan).operation != CMD_SELECT {
        /*
         * direct modifications cannot be re-evaluated, so shouldn't get here
         * during EvalPlanQual processing
         */
        Assert!((*(*node).ss.ps.state).es_epq_active.is_null());

        slot = (*(*node).fdwroutine).IterateDirectModify.unwrap_unchecked()(node);
    } else {
        slot = (*(*node).fdwroutine).IterateForeignScan.unwrap_unchecked()(node);
    }
    MemoryContextSwitchTo(oldcontext);

    /*
     * Insert valid value into tableoid, the only actually-useful system
     * column.
     */
    if (*plan).fsSystemCol && !TupIsNull(slot) {
        (*slot).tts_tableOid = RelationGetRelid((*node).ss.ss_currentRelation);
    }

    slot
}

/*
 * ForeignRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
/* the C ABI because its address is passed as an ExecScanRecheckMtd */
unsafe extern "C" fn ForeignRecheck(
    node: *mut ForeignScanState,
    slot: *mut TupleTableSlot,
) -> bool {
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;
    let econtext: *mut ExprContext;

    /*
     * extract necessary information from foreign scan node
     */
    econtext = (*node).ss.ps.ps_ExprContext;

    /* Does the tuple meet the remote qual condition? */
    (*econtext).ecxt_scantuple = slot;

    ResetExprContext(econtext);

    /*
     * If an outer join is pushed down, RecheckForeignScan may need to store a
     * different tuple in the slot, because a different set of columns may go
     * to NULL upon recheck.  Otherwise, it shouldn't need to change the slot
     * contents, just return true or false to indicate whether the quals still
     * pass.  For simple cases, setting fdw_recheck_quals may be easier than
     * providing this callback.
     */
    if (*fdwroutine).RecheckForeignScan.is_some()
        && !(*fdwroutine).RecheckForeignScan.unwrap_unchecked()(node, slot)
    {
        return false;
    }

    ExecQual((*node).fdw_recheck_quals, econtext)
}

/* ----------------------------------------------------------------
 *		ExecForeignScan(node)
 *
 *		Fetches the next tuple from the FDW, checks local quals, and
 *		returns it.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecForeignScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut ForeignScanState = castNode::<ForeignScanState, _>(T_ForeignScanState, pstate);
    let plan: *mut ForeignScan = (*node).ss.ps.plan as *mut ForeignScan;
    let estate: *mut EState = (*node).ss.ps.state;

    /*
     * Ignore direct modifications when EvalPlanQual is active --- they are
     * irrelevant for EvalPlanQual rechecking
     */
    if !(*estate).es_epq_active.is_null() && (*plan).operation != CMD_SELECT {
        return null_mut();
    }

    ExecScan(&raw mut (*node).ss, ForeignNext_mtd(), ForeignRecheck_mtd())
}

/* ----------------------------------------------------------------
 *		ExecInitForeignScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitForeignScan(
    node: *mut ForeignScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut ForeignScanState {
    pg_func!(ExecInitForeignScan);
    let scanstate: *mut ForeignScanState;
    let mut currentRelation: Relation = null_mut();
    let scanrelid: Index = (*node).scan.scanrelid;
    let tlistvarno: c_int;
    let fdwroutine: *mut FdwRoutine;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) == 0);

    /*
     * create state structure
     */
    scanstate = makeNode::<ForeignScanState>(T_ForeignScanState);
    (*scanstate).ss.ps.plan = node as *mut Plan;
    (*scanstate).ss.ps.state = estate;
    (*scanstate).ss.ps.ExecProcNode = Some(ExecForeignScan);

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*scanstate).ss.ps);

    /*
     * open the scan relation, if any; also acquire function pointers from the
     * FDW's handler
     */
    if scanrelid > 0 {
        currentRelation = ExecOpenScanRelation(estate, scanrelid, eflags);
        (*scanstate).ss.ss_currentRelation = currentRelation;
        fdwroutine = GetFdwRoutineForRelation(currentRelation, true);
    } else {
        /* We can't use the relcache, so get fdwroutine the hard way */
        fdwroutine = GetFdwRoutineByServerId((*node).fs_server);
    }

    /*
     * Determine the scan tuple type.  If the FDW provided a targetlist
     * describing the scan tuples, use that; else use base relation's rowtype.
     */
    if (*node).fdw_scan_tlist != NIL || currentRelation.is_null() {
        let scan_tupdesc: TupleDesc;

        scan_tupdesc = ExecTypeFromTL((*node).fdw_scan_tlist);
        ExecInitScanTupleSlot(
            estate,
            &raw mut (*scanstate).ss,
            scan_tupdesc,
            &raw const TTSOpsHeapTuple,
            0,
        );
        /* Node's targetlist will contain Vars with varno = INDEX_VAR */
        tlistvarno = INDEX_VAR;
    } else {
        let scan_tupdesc: TupleDesc;

        /* don't trust FDWs to return tuples fulfilling NOT NULL constraints */
        scan_tupdesc = CreateTupleDescCopy(RelationGetDescr(currentRelation));
        ExecInitScanTupleSlot(
            estate,
            &raw mut (*scanstate).ss,
            scan_tupdesc,
            &raw const TTSOpsHeapTuple,
            0,
        );
        /* Node's targetlist will contain Vars with varno = scanrelid */
        tlistvarno = scanrelid as c_int;
    }

    /* Don't know what an FDW might return */
    (*scanstate).ss.ps.scanopsfixed = false;
    (*scanstate).ss.ps.scanopsset = true;

    /*
     * Initialize result slot, type and projection.
     */
    ExecInitResultTypeTL(&raw mut (*scanstate).ss.ps);
    ExecAssignScanProjectionInfoWithVarno(&raw mut (*scanstate).ss, tlistvarno);

    /*
     * initialize child expressions
     */
    (*scanstate).ss.ps.qual = ExecInitQual((*node).scan.plan.qual, scanstate as *mut PlanState);
    (*scanstate).fdw_recheck_quals =
        ExecInitQual((*node).fdw_recheck_quals, scanstate as *mut PlanState);

    /*
     * Determine whether to scan the foreign relation asynchronously or not;
     * this has to be kept in sync with the code in ExecInitAppend().
     */
    (*scanstate).ss.ps.async_capable =
        (*(node as *mut Plan)).async_capable && (*estate).es_epq_active.is_null();

    /*
     * Initialize FDW-related state.
     */
    (*scanstate).fdwroutine = fdwroutine;
    (*scanstate).fdw_state = null_mut();

    /*
     * For the FDW's convenience, look up the modification target relation's
     * ResultRelInfo.  The ModifyTable node should have initialized it for us,
     * see ExecInitModifyTable.
     *
     * Don't try to look up the ResultRelInfo when EvalPlanQual is active,
     * though.  Direct modifications cannot be re-evaluated as part of
     * EvalPlanQual.  The lookup wouldn't work anyway because during
     * EvalPlanQual processing, EvalPlanQual only initializes the subtree
     * under the ModifyTable, and doesn't run ExecInitModifyTable.
     */
    if (*node).resultRelation > 0 && (*estate).es_epq_active.is_null() {
        if (*estate).es_result_relations.is_null()
            || (*(*estate)
                .es_result_relations
                .add(((*node).resultRelation - 1) as usize))
            .is_null()
        {
            elog!(ERROR, "result relation not initialized");
        }
        (*scanstate).resultRelInfo = *(*estate)
            .es_result_relations
            .add(((*node).resultRelation - 1) as usize);
    }

    /* Initialize any outer plan. */
    if !outerPlan(node).is_null() {
        /* outerPlanState(scanstate) = ... */
        (*scanstate).ss.ps.lefttree = ExecInitNode(outerPlan(node), estate, eflags);
    }

    /*
     * Tell the FDW to initialize the scan.
     */
    if (*node).operation != CMD_SELECT {
        /*
         * Direct modifications cannot be re-evaluated by EvalPlanQual, so
         * don't bother preparing the FDW.
         *
         * In case of an inherited UPDATE/DELETE with foreign targets there
         * can be direct-modify ForeignScan nodes in the EvalPlanQual subtree,
         * so we need to ignore such ForeignScan nodes during EvalPlanQual
         * processing.  See also ExecForeignScan/ExecReScanForeignScan.
         */
        if (*estate).es_epq_active.is_null() {
            (*fdwroutine).BeginDirectModify.unwrap_unchecked()(scanstate, eflags);
        }
    } else {
        (*fdwroutine).BeginForeignScan.unwrap_unchecked()(scanstate, eflags);
    }

    scanstate
}

/* ----------------------------------------------------------------
 *		ExecEndForeignScan
 *
 *		frees any storage allocated through C routines.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndForeignScan(node: *mut ForeignScanState) {
    let plan: *mut ForeignScan = (*node).ss.ps.plan as *mut ForeignScan;
    let estate: *mut EState = (*node).ss.ps.state;

    /* Let the FDW shut down */
    if (*plan).operation != CMD_SELECT {
        if (*estate).es_epq_active.is_null() {
            (*(*node).fdwroutine).EndDirectModify.unwrap_unchecked()(node);
        }
    } else {
        (*(*node).fdwroutine).EndForeignScan.unwrap_unchecked()(node);
    }

    /* Shut down any outer plan. */
    if !outerPlanState(node).is_null() {
        ExecEndNode(outerPlanState(node));
    }
}

/* ----------------------------------------------------------------
 *		ExecReScanForeignScan
 *
 *		Rescans the relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanForeignScan(node: *mut ForeignScanState) {
    let plan: *mut ForeignScan = (*node).ss.ps.plan as *mut ForeignScan;
    let estate: *mut EState = (*node).ss.ps.state;
    let outerPlan: *mut PlanState = outerPlanState(node);

    /*
     * Ignore direct modifications when EvalPlanQual is active --- they are
     * irrelevant for EvalPlanQual rechecking
     */
    if !(*estate).es_epq_active.is_null() && (*plan).operation != CMD_SELECT {
        return;
    }

    (*(*node).fdwroutine).ReScanForeignScan.unwrap_unchecked()(node);

    /*
     * If chgParam of subnode is not null then plan will be re-scanned by
     * first ExecProcNode.  outerPlan may also be NULL, in which case there is
     * nothing to rescan at all.
     */
    if !outerPlan.is_null() && (*outerPlan).chgParam.is_null() {
        ExecReScan(outerPlan);
    }

    ExecScanReScan(&raw mut (*node).ss);
}

/* ----------------------------------------------------------------
 *		ExecForeignScanEstimate
 *
 *		Informs size of the parallel coordination information, if any
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecForeignScanEstimate(
    node: *mut ForeignScanState,
    pcxt: *mut ParallelContext,
) {
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;

    if (*fdwroutine).EstimateDSMForeignScan.is_some() {
        (*node).pscan_len = (*fdwroutine).EstimateDSMForeignScan.unwrap_unchecked()(node, pcxt);
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, (*node).pscan_len);
        shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
    }
}

/* ----------------------------------------------------------------
 *		ExecForeignScanInitializeDSM
 *
 *		Initialize the parallel coordination information
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecForeignScanInitializeDSM(
    node: *mut ForeignScanState,
    pcxt: *mut ParallelContext,
) {
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;

    if (*fdwroutine).InitializeDSMForeignScan.is_some() {
        let plan_node_id: c_int = (*(*node).ss.ps.plan).plan_node_id;
        let coordinate: *mut c_void;

        coordinate = shm_toc_allocate((*pcxt).toc, (*node).pscan_len);
        (*fdwroutine).InitializeDSMForeignScan.unwrap_unchecked()(node, pcxt, coordinate);
        shm_toc_insert((*pcxt).toc, plan_node_id as uint64, coordinate);
    }
}

/* ----------------------------------------------------------------
 *		ExecForeignScanReInitializeDSM
 *
 *		Reset shared state before beginning a fresh scan.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecForeignScanReInitializeDSM(
    node: *mut ForeignScanState,
    pcxt: *mut ParallelContext,
) {
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;

    if (*fdwroutine).ReInitializeDSMForeignScan.is_some() {
        let plan_node_id: c_int = (*(*node).ss.ps.plan).plan_node_id;
        let coordinate: *mut c_void;

        coordinate = shm_toc_lookup((*pcxt).toc, plan_node_id as uint64, false);
        (*fdwroutine).ReInitializeDSMForeignScan.unwrap_unchecked()(node, pcxt, coordinate);
    }
}

/* ----------------------------------------------------------------
 *		ExecForeignScanInitializeWorker
 *
 *		Initialization according to the parallel coordination information
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecForeignScanInitializeWorker(
    node: *mut ForeignScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;

    if (*fdwroutine).InitializeWorkerForeignScan.is_some() {
        let plan_node_id: c_int = (*(*node).ss.ps.plan).plan_node_id;
        let coordinate: *mut c_void;

        coordinate = shm_toc_lookup((*pwcxt).toc, plan_node_id as uint64, false);
        (*fdwroutine).InitializeWorkerForeignScan.unwrap_unchecked()(
            node,
            (*pwcxt).toc,
            coordinate,
        );
    }
}

/* ----------------------------------------------------------------
 *		ExecShutdownForeignScan
 *
 *		Gives FDW chance to stop asynchronous resource consumption
 *		and release any resources still held.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecShutdownForeignScan(node: *mut ForeignScanState) {
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;

    if (*fdwroutine).ShutdownForeignScan.is_some() {
        (*fdwroutine).ShutdownForeignScan.unwrap_unchecked()(node);
    }
}

/* ----------------------------------------------------------------
 *		ExecAsyncForeignScanRequest
 *
 *		Asynchronously request a tuple from a designed async-capable node
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncForeignScanRequest(areq: *mut AsyncRequest) {
    let node: *mut ForeignScanState = (*areq).requestee as *mut ForeignScanState;
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;

    Assert!((*fdwroutine).ForeignAsyncRequest.is_some());
    (*fdwroutine).ForeignAsyncRequest.unwrap_unchecked()(areq);
}

/* ----------------------------------------------------------------
 *		ExecAsyncForeignScanConfigureWait
 *
 *		In async mode, configure for a wait
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncForeignScanConfigureWait(areq: *mut AsyncRequest) {
    let node: *mut ForeignScanState = (*areq).requestee as *mut ForeignScanState;
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;

    Assert!((*fdwroutine).ForeignAsyncConfigureWait.is_some());
    (*fdwroutine).ForeignAsyncConfigureWait.unwrap_unchecked()(areq);
}

/* ----------------------------------------------------------------
 *		ExecAsyncForeignScanNotify
 *
 *		Callback invoked when a relevant event has occurred
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAsyncForeignScanNotify(areq: *mut AsyncRequest) {
    let node: *mut ForeignScanState = (*areq).requestee as *mut ForeignScanState;
    let fdwroutine: *mut FdwRoutine = (*node).fdwroutine;

    Assert!((*fdwroutine).ForeignAsyncNotify.is_some());
    (*fdwroutine).ForeignAsyncNotify.unwrap_unchecked()(areq);
}
