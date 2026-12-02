/* ------------------------------------------------------------------------
 *
 * nodeCustom.rs
 *		Routines to handle execution of custom scan node
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * Ported from nodeCustom.c.
 *
 * ------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_int, c_void};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitCustomScan(_, _, _));
pg_check_decl!(ExecEndCustomScan(_));
pg_check_decl!(ExecReScanCustomScan(_));
pg_check_decl!(ExecCustomMarkPos(_));
pg_check_decl!(ExecCustomRestrPos(_));
pg_check_decl!(ExecCustomScanEstimate(_, _));
pg_check_decl!(ExecCustomScanInitializeDSM(_, _));
pg_check_decl!(ExecCustomScanReInitializeDSM(_, _));
pg_check_decl!(ExecCustomScanInitializeWorker(_, _));
pg_check_decl!(ExecShutdownCustomScan(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitCustomScan(
    cscan: *mut CustomScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut CustomScanState {
    let css: *mut CustomScanState;
    let mut slotOps: *const TupleTableSlotOps;
    let mut scan_rel: Relation = null_mut();
    let scanrelid: Index = (*cscan).scan.scanrelid;
    let tlistvarno: c_int;

    /*
     * Allocate the CustomScanState object.  We let the custom scan provider
     * do the palloc, in case it wants to make a larger object that embeds
     * CustomScanState as the first field.  It must set the node tag and the
     * methods field correctly at this time.  Other standard fields should be
     * set to zero.
     */
    css = castNode::<CustomScanState, Node>(
        T_CustomScanState,
        (*(*cscan).methods).CreateCustomScanState.unwrap_unchecked()(cscan),
    );

    /* ensure flags is filled correctly */
    (*css).flags = (*cscan).flags;

    /* fill up fields of ScanState */
    (*css).ss.ps.plan = &raw mut (*cscan).scan.plan;
    (*css).ss.ps.state = estate;
    (*css).ss.ps.ExecProcNode = Some(ExecCustomScan);

    /* create expression context for node */
    ExecAssignExprContext(estate, &raw mut (*css).ss.ps);

    /*
     * open the scan relation, if any
     */
    if scanrelid > 0 {
        scan_rel = ExecOpenScanRelation(estate, scanrelid, eflags);
        (*css).ss.ss_currentRelation = scan_rel;
    }

    /*
     * Use a custom slot if specified in CustomScanState or use virtual slot
     * otherwise.
     */
    slotOps = (*css).slotOps;
    if slotOps.is_null() {
        slotOps = &raw const TTSOpsVirtual;
    }

    /*
     * Determine the scan tuple type.  If the custom scan provider provided a
     * targetlist describing the scan tuples, use that; else use base
     * relation's rowtype.
     */
    if !(*cscan).custom_scan_tlist.is_null() || scan_rel.is_null() {
        let scan_tupdesc: TupleDesc;

        scan_tupdesc = ExecTypeFromTL((*cscan).custom_scan_tlist);
        ExecInitScanTupleSlot(estate, &raw mut (*css).ss, scan_tupdesc, slotOps, 0);
        /* Node's targetlist will contain Vars with varno = INDEX_VAR */
        tlistvarno = INDEX_VAR;
    } else {
        ExecInitScanTupleSlot(
            estate,
            &raw mut (*css).ss,
            RelationGetDescr(scan_rel),
            slotOps,
            0,
        );
        /* Node's targetlist will contain Vars with varno = scanrelid */
        tlistvarno = scanrelid as c_int;
    }

    /*
     * Initialize result slot, type and projection.
     */
    ExecInitResultTupleSlotTL(&raw mut (*css).ss.ps, &raw const TTSOpsVirtual);
    ExecAssignScanProjectionInfoWithVarno(&raw mut (*css).ss, tlistvarno);

    /* initialize child expressions */
    (*css).ss.ps.qual = ExecInitQual((*cscan).scan.plan.qual, css as *mut PlanState);

    /*
     * The callback of custom-scan provider applies the final initialization
     * of the custom-scan-state node according to its logic.
     */
    (*(*css).methods).BeginCustomScan.unwrap_unchecked()(css, estate, eflags);

    css
}

unsafe extern "C" fn ExecCustomScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut CustomScanState =
        castNode::<CustomScanState, PlanState>(T_CustomScanState, pstate);

    CHECK_FOR_INTERRUPTS();

    Assert!((*(*node).methods).ExecCustomScan.is_some());
    (*(*node).methods).ExecCustomScan.unwrap_unchecked()(node)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndCustomScan(node: *mut CustomScanState) {
    Assert!((*(*node).methods).EndCustomScan.is_some());
    (*(*node).methods).EndCustomScan.unwrap_unchecked()(node);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanCustomScan(node: *mut CustomScanState) {
    Assert!((*(*node).methods).ReScanCustomScan.is_some());
    (*(*node).methods).ReScanCustomScan.unwrap_unchecked()(node);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCustomMarkPos(node: *mut CustomScanState) {
    pg_func!(ExecCustomMarkPos);
    if (*(*node).methods).MarkPosCustomScan.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "custom scan \"%s\" does not support MarkPos",
                (*(*node).methods).CustomName
            )
        );
    }
    (*(*node).methods).MarkPosCustomScan.unwrap_unchecked()(node);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCustomRestrPos(node: *mut CustomScanState) {
    pg_func!(ExecCustomRestrPos);
    if (*(*node).methods).RestrPosCustomScan.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "custom scan \"%s\" does not support MarkPos",
                (*(*node).methods).CustomName
            )
        );
    }
    (*(*node).methods).RestrPosCustomScan.unwrap_unchecked()(node);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCustomScanEstimate(
    node: *mut CustomScanState,
    pcxt: *mut ParallelContext,
) {
    let methods: *const CustomExecMethods = (*node).methods;

    if (*methods).EstimateDSMCustomScan.is_some() {
        (*node).pscan_len = (*methods).EstimateDSMCustomScan.unwrap_unchecked()(node, pcxt);
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, (*node).pscan_len);
        shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCustomScanInitializeDSM(
    node: *mut CustomScanState,
    pcxt: *mut ParallelContext,
) {
    let methods: *const CustomExecMethods = (*node).methods;

    if (*methods).InitializeDSMCustomScan.is_some() {
        let plan_node_id: c_int = (*(*node).ss.ps.plan).plan_node_id;
        let coordinate: *mut c_void;

        coordinate = shm_toc_allocate((*pcxt).toc, (*node).pscan_len);
        (*methods).InitializeDSMCustomScan.unwrap_unchecked()(node, pcxt, coordinate);
        shm_toc_insert((*pcxt).toc, plan_node_id as uint64, coordinate);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCustomScanReInitializeDSM(
    node: *mut CustomScanState,
    pcxt: *mut ParallelContext,
) {
    let methods: *const CustomExecMethods = (*node).methods;

    if (*methods).ReInitializeDSMCustomScan.is_some() {
        let plan_node_id: c_int = (*(*node).ss.ps.plan).plan_node_id;
        let coordinate: *mut c_void;

        coordinate = shm_toc_lookup((*pcxt).toc, plan_node_id as uint64, false);
        (*methods).ReInitializeDSMCustomScan.unwrap_unchecked()(node, pcxt, coordinate);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecCustomScanInitializeWorker(
    node: *mut CustomScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    let methods: *const CustomExecMethods = (*node).methods;

    if (*methods).InitializeWorkerCustomScan.is_some() {
        let plan_node_id: c_int = (*(*node).ss.ps.plan).plan_node_id;
        let coordinate: *mut c_void;

        coordinate = shm_toc_lookup((*pwcxt).toc, plan_node_id as uint64, false);
        (*methods).InitializeWorkerCustomScan.unwrap_unchecked()(node, (*pwcxt).toc, coordinate);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecShutdownCustomScan(node: *mut CustomScanState) {
    let methods: *const CustomExecMethods = (*node).methods;

    if (*methods).ShutdownCustomScan.is_some() {
        (*methods).ShutdownCustomScan.unwrap_unchecked()(node);
    }
}
