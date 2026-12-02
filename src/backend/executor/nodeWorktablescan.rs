/*-------------------------------------------------------------------------
 *
 * nodeWorktablescan.rs
 *	  routines to handle WorkTableScan nodes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeWorktablescan.rs
 *
 * Ported from nodeWorktablescan.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_int, c_void};
use core::mem::transmute;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitWorkTableScan(_, _, _));
pg_check_decl!(ExecReScanWorkTableScan(_));

/* ----------------------------------------------------------------
 *		WorkTableScanNext
 *
 *		This is a workhorse for ExecWorkTableScan
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn WorkTableScanNext(node: *mut WorkTableScanState) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot;
    let tuplestorestate: *mut Tuplestorestate;

    /*
     * get information from the estate and scan state
     *
     * Note: we intentionally do not support backward scan.  Although it would
     * take only a couple more lines here, it would force nodeRecursiveunion.c
     * to create the tuplestore with backward scan enabled, which has a
     * performance cost.  In practice backward scan is never useful for a
     * worktable plan node, since it cannot appear high enough in the plan
     * tree of a scrollable cursor to be exposed to a backward-scan
     * requirement.  So it's not worth expending effort to support it.
     *
     * Note: we are also assuming that this node is the only reader of the
     * worktable.  Therefore, we don't need a private read pointer for the
     * tuplestore, nor do we need to tell tuplestore_gettupleslot to copy.
     */
    Assert!(ScanDirectionIsForward((*(*node).ss.ps.state).es_direction));

    tuplestorestate = (*(*node).rustate).working_table;

    /*
     * Get the next tuple from tuplestore. Return NULL if no more tuples.
     */
    slot = (*node).ss.ss_ScanTupleSlot;
    let _ = tuplestore_gettupleslot(tuplestorestate, true, false, slot);
    slot
}

/*
 * WorkTableScanRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
#[allow(unused_variables)]
unsafe extern "C" fn WorkTableScanRecheck(
    node: *mut WorkTableScanState,
    slot: *mut TupleTableSlot,
) -> bool {
    /* nothing to check */
    true
}

/* ----------------------------------------------------------------
 *		ExecWorkTableScan(node)
 *
 *		Scans the worktable sequentially and returns the next qualifying tuple.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecWorkTableScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut WorkTableScanState =
        castNode::<WorkTableScanState, PlanState>(T_WorkTableScanState, pstate);

    /*
     * On the first call, find the ancestor RecursiveUnion's state via the
     * Param slot reserved for it.  (We can't do this during node init because
     * there are corner cases where we'll get the init call before the
     * RecursiveUnion does.)
     */
    if (*node).rustate.is_null() {
        let plan: *mut WorkTableScan = (*node).ss.ps.plan as *mut WorkTableScan;
        let estate: *mut EState = (*node).ss.ps.state;
        let param: *mut ParamExecData;

        param = (*estate)
            .es_param_exec_vals
            .offset((*plan).wtParam as isize);
        Assert!((*param).execPlan.is_null());
        Assert!(!(*param).isnull);
        (*node).rustate = castNode::<RecursiveUnionState, c_void>(
            T_RecursiveUnionState,
            DatumGetPointer((*param).value),
        );
        Assert!(!(*node).rustate.is_null());

        /*
         * The scan tuple type (ie, the rowtype we expect to find in the work
         * table) is the same as the result rowtype of the ancestor
         * RecursiveUnion node.  Note this depends on the assumption that
         * RecursiveUnion doesn't allow projection.
         */
        ExecAssignScanType(
            &raw mut (*node).ss,
            ExecGetResultType(&raw mut (*(*node).rustate).ps),
        );

        /*
         * Now we can initialize the projection info.  This must be completed
         * before we can call ExecScan().
         */
        ExecAssignScanProjectionInfo(&raw mut (*node).ss);
    }

    ExecScan(
        &raw mut (*node).ss,
        /* (ExecScanAccessMtd) WorkTableScanNext */
        transmute::<
            unsafe extern "C" fn(*mut WorkTableScanState) -> *mut TupleTableSlot,
            ExecScanAccessMtd,
        >(WorkTableScanNext),
        /* (ExecScanRecheckMtd) WorkTableScanRecheck */
        transmute::<
            unsafe extern "C" fn(*mut WorkTableScanState, *mut TupleTableSlot) -> bool,
            ExecScanRecheckMtd,
        >(WorkTableScanRecheck),
    )
}

/* ----------------------------------------------------------------
 *		ExecInitWorkTableScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitWorkTableScan(
    node: *mut WorkTableScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut WorkTableScanState {
    let scanstate: *mut WorkTableScanState;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) == 0);

    /*
     * WorkTableScan should not have any children.
     */
    Assert!(outerPlan(node).is_null());
    Assert!(innerPlan(node).is_null());

    /*
     * create new WorkTableScanState for node
     */
    scanstate = makeNode::<WorkTableScanState>(T_WorkTableScanState);
    (*scanstate).ss.ps.plan = node as *mut Plan;
    (*scanstate).ss.ps.state = estate;
    (*scanstate).ss.ps.ExecProcNode = Some(ExecWorkTableScan);
    (*scanstate).rustate = null_mut(); /* we'll set this later */

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*scanstate).ss.ps);

    /*
     * tuple table initialization
     */
    ExecInitResultTypeTL(&raw mut (*scanstate).ss.ps);

    /* signal that return type is not yet known */
    (*scanstate).ss.ps.resultopsset = true;
    (*scanstate).ss.ps.resultopsfixed = false;

    ExecInitScanTupleSlot(
        estate,
        &raw mut (*scanstate).ss,
        null_mut(),
        &raw const TTSOpsMinimalTuple,
        0,
    );

    /*
     * initialize child expressions
     */
    (*scanstate).ss.ps.qual = ExecInitQual((*node).scan.plan.qual, scanstate as *mut PlanState);

    /*
     * Do not yet initialize projection info, see ExecWorkTableScan() for
     * details.
     */

    scanstate
}

/* ----------------------------------------------------------------
 *		ExecReScanWorkTableScan
 *
 *		Rescans the relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanWorkTableScan(node: *mut WorkTableScanState) {
    if !(*node).ss.ps.ps_ResultTupleSlot.is_null() {
        ExecClearTuple((*node).ss.ps.ps_ResultTupleSlot);
    }

    ExecScanReScan(&raw mut (*node).ss);

    /* No need (or way) to rescan if ExecWorkTableScan not called yet */
    if !(*node).rustate.is_null() {
        tuplestore_rescan((*(*node).rustate).working_table);
    }
}
