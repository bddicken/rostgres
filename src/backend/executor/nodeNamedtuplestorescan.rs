/*-------------------------------------------------------------------------
 *
 * nodeNamedtuplestorescan.rs
 *	  routines to handle NamedTuplestoreScan nodes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeNamedtuplestorescan.rs
 *
 * Ported from nodeNamedtuplestorescan.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::c_int;
use core::mem::transmute;

use pg_sys::*;

pg_check_decl!(ExecInitNamedTuplestoreScan(_, _, _));
pg_check_decl!(ExecReScanNamedTuplestoreScan(_));

/* ----------------------------------------------------------------
 *		NamedTuplestoreScanNext
 *
 *		This is a workhorse for ExecNamedTuplestoreScan
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn NamedTuplestoreScanNext(
    node: *mut NamedTuplestoreScanState,
) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot;

    /* We intentionally do not support backward scan. */
    Assert!(ScanDirectionIsForward((*(*node).ss.ps.state).es_direction));

    /*
     * Get the next tuple from tuplestore. Return NULL if no more tuples.
     */
    slot = (*node).ss.ss_ScanTupleSlot;
    tuplestore_select_read_pointer((*node).relation, (*node).readptr);
    let _ = tuplestore_gettupleslot((*node).relation, true, false, slot);
    slot
}

/*
 * NamedTuplestoreScanRecheck -- access method routine to recheck a tuple in
 * EvalPlanQual
 */
#[allow(unused_variables)]
unsafe extern "C" fn NamedTuplestoreScanRecheck(
    node: *mut NamedTuplestoreScanState,
    slot: *mut TupleTableSlot,
) -> bool {
    /* nothing to check */
    true
}

/* ----------------------------------------------------------------
 *		ExecNamedTuplestoreScan(node)
 *
 *		Scans the CTE sequentially and returns the next qualifying tuple.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecNamedTuplestoreScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut NamedTuplestoreScanState =
        castNode::<NamedTuplestoreScanState, PlanState>(T_NamedTuplestoreScanState, pstate);

    ExecScan(
        &raw mut (*node).ss,
        /* (ExecScanAccessMtd) NamedTuplestoreScanNext */
        transmute::<
            unsafe extern "C" fn(*mut NamedTuplestoreScanState) -> *mut TupleTableSlot,
            ExecScanAccessMtd,
        >(NamedTuplestoreScanNext),
        /* (ExecScanRecheckMtd) NamedTuplestoreScanRecheck */
        transmute::<
            unsafe extern "C" fn(*mut NamedTuplestoreScanState, *mut TupleTableSlot) -> bool,
            ExecScanRecheckMtd,
        >(NamedTuplestoreScanRecheck),
    )
}

/* ----------------------------------------------------------------
 *		ExecInitNamedTuplestoreScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitNamedTuplestoreScan(
    node: *mut NamedTuplestoreScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut NamedTuplestoreScanState {
    pg_func!(ExecInitNamedTuplestoreScan);
    let scanstate: *mut NamedTuplestoreScanState;
    let enr: EphemeralNamedRelation;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) == 0);

    /*
     * NamedTuplestoreScan should not have any children.
     */
    Assert!(outerPlan(node).is_null());
    Assert!(innerPlan(node).is_null());

    /*
     * create new NamedTuplestoreScanState for node
     */
    scanstate = makeNode::<NamedTuplestoreScanState>(T_NamedTuplestoreScanState);
    (*scanstate).ss.ps.plan = node as *mut Plan;
    (*scanstate).ss.ps.state = estate;
    (*scanstate).ss.ps.ExecProcNode = Some(ExecNamedTuplestoreScan);

    enr = get_ENR((*estate).es_queryEnv, (*node).enrname);
    if enr.is_null() {
        elog!(
            ERROR,
            "executor could not find named tuplestore \"%s\"",
            (*node).enrname
        );
    }

    Assert!(!(*enr).reldata.is_null());
    (*scanstate).relation = (*enr).reldata as *mut Tuplestorestate;
    (*scanstate).tupdesc = ENRMetadataGetTupDesc(&raw mut (*enr).md);
    (*scanstate).readptr = tuplestore_alloc_read_pointer((*scanstate).relation, EXEC_FLAG_REWIND);

    /*
     * The new read pointer copies its position from read pointer 0, which
     * could be anywhere, so explicitly rewind it.
     */
    tuplestore_select_read_pointer((*scanstate).relation, (*scanstate).readptr);
    tuplestore_rescan((*scanstate).relation);

    /*
     * XXX: Should we add a function to free that read pointer when done?
     *
     * This was attempted, but it did not improve performance or memory usage
     * in any tested cases.
     */

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*scanstate).ss.ps);

    /*
     * The scan tuple type is specified for the tuplestore.
     */
    ExecInitScanTupleSlot(
        estate,
        &raw mut (*scanstate).ss,
        (*scanstate).tupdesc,
        &raw const TTSOpsMinimalTuple,
        0,
    );

    /*
     * Initialize result type and projection.
     */
    ExecInitResultTypeTL(&raw mut (*scanstate).ss.ps);
    ExecAssignScanProjectionInfo(&raw mut (*scanstate).ss);

    /*
     * initialize child expressions
     */
    (*scanstate).ss.ps.qual = ExecInitQual((*node).scan.plan.qual, scanstate as *mut PlanState);

    scanstate
}

/* ----------------------------------------------------------------
 *		ExecReScanNamedTuplestoreScan
 *
 *		Rescans the relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanNamedTuplestoreScan(node: *mut NamedTuplestoreScanState) {
    let tuplestorestate: *mut Tuplestorestate = (*node).relation;

    if !(*node).ss.ps.ps_ResultTupleSlot.is_null() {
        ExecClearTuple((*node).ss.ps.ps_ResultTupleSlot);
    }

    ExecScanReScan(&raw mut (*node).ss);

    /*
     * Rewind my own pointer.
     */
    tuplestore_select_read_pointer(tuplestorestate, (*node).readptr);
    tuplestore_rescan(tuplestorestate);
}
