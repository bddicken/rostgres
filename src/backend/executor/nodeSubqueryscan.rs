/*-------------------------------------------------------------------------
 *
 * nodeSubqueryscan.rs
 *	  Support routines for scanning subqueries (subselects in rangetable).
 *
 * This is just enough different from sublinks (nodeSubplan.c) to mean that
 * we need two sets of code.  Ought to look at trying to unify the cases.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeSubqueryscan.rs
 *
 * Ported from nodeSubqueryscan.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		ExecSubqueryScan			scans a subquery.
 *		ExecSubqueryNext			retrieve next tuple in sequential order.
 *		ExecInitSubqueryScan		creates and initializes a subqueryscan node.
 *		ExecEndSubqueryScan			releases any storage allocated.
 *		ExecReScanSubqueryScan		rescans the relation
 *
 */
#![allow(non_snake_case)]

use core::ffi::c_int;
use core::mem::transmute;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitSubqueryScan(_, _, _));
pg_check_decl!(ExecEndSubqueryScan(_));
pg_check_decl!(ExecReScanSubqueryScan(_));

/* ----------------------------------------------------------------
 *						Scan Support
 * ----------------------------------------------------------------
 */
/* ----------------------------------------------------------------
 *		SubqueryNext
 *
 *		This is a workhorse for ExecSubqueryScan
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn SubqueryNext(node: *mut SubqueryScanState) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot;

    /*
     * Get the next tuple from the sub-query.
     */
    slot = ExecProcNode((*node).subplan);

    /*
     * We just return the subplan's result slot, rather than expending extra
     * cycles for ExecCopySlot().  (Our own ScanTupleSlot is used only for
     * EvalPlanQual rechecks.)
     */
    slot
}

/*
 * SubqueryRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
#[allow(unused_variables)]
unsafe extern "C" fn SubqueryRecheck(
    node: *mut SubqueryScanState,
    slot: *mut TupleTableSlot,
) -> bool {
    /* nothing to check */
    true
}

/* ----------------------------------------------------------------
 *		ExecSubqueryScan(node)
 *
 *		Scans the subquery sequentially and returns the next qualifying
 *		tuple.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecSubqueryScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut SubqueryScanState =
        castNode::<SubqueryScanState, PlanState>(T_SubqueryScanState, pstate);

    ExecScan(
        &raw mut (*node).ss,
        /* (ExecScanAccessMtd) SubqueryNext */
        transmute::<
            unsafe extern "C" fn(*mut SubqueryScanState) -> *mut TupleTableSlot,
            ExecScanAccessMtd,
        >(SubqueryNext),
        /* (ExecScanRecheckMtd) SubqueryRecheck */
        transmute::<
            unsafe extern "C" fn(*mut SubqueryScanState, *mut TupleTableSlot) -> bool,
            ExecScanRecheckMtd,
        >(SubqueryRecheck),
    )
}

/* ----------------------------------------------------------------
 *		ExecInitSubqueryScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitSubqueryScan(
    node: *mut SubqueryScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut SubqueryScanState {
    let subquerystate: *mut SubqueryScanState;

    /* check for unsupported flags */
    Assert!((eflags & EXEC_FLAG_MARK) == 0);

    /* SubqueryScan should not have any "normal" children */
    Assert!(outerPlan(node).is_null());
    Assert!(innerPlan(node).is_null());

    /*
     * create state structure
     */
    subquerystate = makeNode::<SubqueryScanState>(T_SubqueryScanState);
    (*subquerystate).ss.ps.plan = node as *mut Plan;
    (*subquerystate).ss.ps.state = estate;
    (*subquerystate).ss.ps.ExecProcNode = Some(ExecSubqueryScan);

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*subquerystate).ss.ps);

    /*
     * initialize subquery
     */
    (*subquerystate).subplan = ExecInitNode((*node).subplan, estate, eflags);

    /*
     * Initialize scan slot and type (needed by ExecAssignScanProjectionInfo)
     */
    ExecInitScanTupleSlot(
        estate,
        &raw mut (*subquerystate).ss,
        ExecGetResultType((*subquerystate).subplan),
        ExecGetResultSlotOps((*subquerystate).subplan, null_mut()),
        0,
    );

    /*
     * The slot used as the scantuple isn't the slot above (outside of EPQ),
     * but the one from the node below.
     */
    (*subquerystate).ss.ps.scanopsset = true;
    (*subquerystate).ss.ps.scanops = ExecGetResultSlotOps(
        (*subquerystate).subplan,
        &raw mut (*subquerystate).ss.ps.scanopsfixed,
    );
    (*subquerystate).ss.ps.resultopsset = true;
    (*subquerystate).ss.ps.resultops = (*subquerystate).ss.ps.scanops;
    (*subquerystate).ss.ps.resultopsfixed = (*subquerystate).ss.ps.scanopsfixed;

    /*
     * Initialize result type and projection.
     */
    ExecInitResultTypeTL(&raw mut (*subquerystate).ss.ps);
    ExecAssignScanProjectionInfo(&raw mut (*subquerystate).ss);

    /*
     * initialize child expressions
     */
    (*subquerystate).ss.ps.qual =
        ExecInitQual((*node).scan.plan.qual, subquerystate as *mut PlanState);

    subquerystate
}

/* ----------------------------------------------------------------
 *		ExecEndSubqueryScan
 *
 *		frees any storage allocated through C routines.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndSubqueryScan(node: *mut SubqueryScanState) {
    /*
     * close down subquery
     */
    ExecEndNode((*node).subplan);
}

/* ----------------------------------------------------------------
 *		ExecReScanSubqueryScan
 *
 *		Rescans the relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanSubqueryScan(node: *mut SubqueryScanState) {
    ExecScanReScan(&raw mut (*node).ss);

    /*
     * ExecReScan doesn't know about my subplan, so I have to do
     * changed-parameter signaling myself.  This is just as well, because the
     * subplan has its own memory context in which its chgParam state lives.
     */
    if !(*node).ss.ps.chgParam.is_null() {
        UpdateChangedParamSet((*node).subplan, (*node).ss.ps.chgParam);
    }

    /*
     * if chgParam of subnode is not null then plan will be re-scanned by
     * first ExecProcNode.
     */
    if (*(*node).subplan).chgParam.is_null() {
        ExecReScan((*node).subplan);
    }
}
