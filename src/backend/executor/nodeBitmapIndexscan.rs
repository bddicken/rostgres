/*-------------------------------------------------------------------------
 *
 * nodeBitmapIndexscan.rs
 *	  Routines to support bitmapped index scans of relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeBitmapIndexscan.rs
 *
 * Ported from nodeBitmapIndexscan.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		MultiExecBitmapIndexScan	scans a relation using index.
 *		ExecInitBitmapIndexScan		creates and initializes state info.
 *		ExecReScanBitmapIndexScan	prepares to rescan the plan.
 *		ExecEndBitmapIndexScan		releases all storage.
 */

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(MultiExecBitmapIndexScan(_));
pg_check_decl!(ExecReScanBitmapIndexScan(_));
pg_check_decl!(ExecEndBitmapIndexScan(_));
pg_check_decl!(ExecInitBitmapIndexScan(_, _, _));
pg_check_decl!(ExecBitmapIndexScanEstimate(_, _));
pg_check_decl!(ExecBitmapIndexScanInitializeDSM(_, _));
pg_check_decl!(ExecBitmapIndexScanInitializeWorker(_, _));
pg_check_decl!(ExecBitmapIndexScanRetrieveInstrumentation(_));

/* ----------------------------------------------------------------
 *		ExecBitmapIndexScan
 *
 *		stub for pro forma compliance
 * ----------------------------------------------------------------
 */
#[allow(unused_variables)]
unsafe extern "C" fn ExecBitmapIndexScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    pg_func!(ExecBitmapIndexScan);
    elog!(
        ERROR,
        "BitmapIndexScan node does not support ExecProcNode call convention"
    );
    /* return NULL; is unreachable: elog(ERROR) does not return */
}

/* ----------------------------------------------------------------
 *		MultiExecBitmapIndexScan(node)
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiExecBitmapIndexScan(node: *mut BitmapIndexScanState) -> *mut Node {
    let tbm: *mut TIDBitmap;
    let scandesc: IndexScanDesc;
    let mut nTuples: f64 = 0 as f64;
    let mut doscan: bool;

    /* must provide our own instrumentation support */
    if !(*node).ss.ps.instrument.is_null() {
        InstrStartNode((*node).ss.ps.instrument);
    }

    /*
     * extract necessary information from index scan node
     */
    scandesc = (*node).biss_ScanDesc;

    /*
     * If we have runtime keys and they've not already been set up, do it now.
     * Array keys are also treated as runtime keys; note that if ExecReScan
     * returns with biss_RuntimeKeysReady still false, then there is an empty
     * array key so we should do nothing.
     */
    if !(*node).biss_RuntimeKeysReady
        && ((*node).biss_NumRuntimeKeys != 0 || (*node).biss_NumArrayKeys != 0)
    {
        ExecReScan(node as *mut PlanState);
        doscan = (*node).biss_RuntimeKeysReady;
    } else {
        doscan = true;
    }

    /*
     * Prepare the result bitmap.  Normally we just create a new one to pass
     * back; however, our parent node is allowed to store a pre-made one into
     * node->biss_result, in which case we just OR our tuple IDs into the
     * existing bitmap.  (This saves needing explicit UNION steps.)
     */
    if !(*node).biss_result.is_null() {
        tbm = (*node).biss_result;
        (*node).biss_result = null_mut(); /* reset for next time */
    } else {
        /* XXX should we use less than work_mem for this? */
        tbm = tbm_create(
            (work_mem as Size).wrapping_mul(1024 as Size),
            if (*((*node).ss.ps.plan as *mut BitmapIndexScan)).isshared {
                (*(*node).ss.ps.state).es_query_dsa
            } else {
                null_mut()
            },
        );
    }

    /*
     * Get TIDs from index and insert into bitmap
     */
    while doscan {
        nTuples += index_getbitmap(scandesc, tbm) as f64;

        CHECK_FOR_INTERRUPTS();

        doscan = ExecIndexAdvanceArrayKeys((*node).biss_ArrayKeys, (*node).biss_NumArrayKeys);
        if doscan {
            /* reset index scan */
            index_rescan(
                (*node).biss_ScanDesc,
                (*node).biss_ScanKeys,
                (*node).biss_NumScanKeys,
                null_mut(),
                0,
            );
        }
    }

    /* must provide our own instrumentation support */
    if !(*node).ss.ps.instrument.is_null() {
        InstrStopNode((*node).ss.ps.instrument, nTuples);
    }

    tbm as *mut Node
}

/* ----------------------------------------------------------------
 *		ExecReScanBitmapIndexScan(node)
 *
 *		Recalculates the values of any scan keys whose value depends on
 *		information known at runtime, then rescans the indexed relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanBitmapIndexScan(node: *mut BitmapIndexScanState) {
    let econtext: *mut ExprContext = (*node).biss_RuntimeContext;

    /*
     * Reset the runtime-key context so we don't leak memory as each outer
     * tuple is scanned.  Note this assumes that we will recalculate *all*
     * runtime keys on each call.
     */
    if !econtext.is_null() {
        ResetExprContext(econtext);
    }

    /*
     * If we are doing runtime key calculations (ie, any of the index key
     * values weren't simple Consts), compute the new key values.
     *
     * Array keys are also treated as runtime keys; note that if we return
     * with biss_RuntimeKeysReady still false, then there is an empty array
     * key so no index scan is needed.
     */
    if (*node).biss_NumRuntimeKeys != 0 {
        ExecIndexEvalRuntimeKeys(
            econtext,
            (*node).biss_RuntimeKeys,
            (*node).biss_NumRuntimeKeys,
        );
    }
    if (*node).biss_NumArrayKeys != 0 {
        (*node).biss_RuntimeKeysReady =
            ExecIndexEvalArrayKeys(econtext, (*node).biss_ArrayKeys, (*node).biss_NumArrayKeys);
    } else {
        (*node).biss_RuntimeKeysReady = true;
    }

    /* reset index scan */
    if (*node).biss_RuntimeKeysReady {
        index_rescan(
            (*node).biss_ScanDesc,
            (*node).biss_ScanKeys,
            (*node).biss_NumScanKeys,
            null_mut(),
            0,
        );
    }
}

/* ----------------------------------------------------------------
 *		ExecEndBitmapIndexScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndBitmapIndexScan(node: *mut BitmapIndexScanState) {
    let indexRelationDesc: Relation;
    let indexScanDesc: IndexScanDesc;

    /*
     * extract information from the node
     */
    indexRelationDesc = (*node).biss_RelationDesc;
    indexScanDesc = (*node).biss_ScanDesc;

    /*
     * When ending a parallel worker, copy the statistics gathered by the
     * worker back into shared memory so that it can be picked up by the main
     * process to report in EXPLAIN ANALYZE
     */
    if !(*node).biss_SharedInfo.is_null() && IsParallelWorker() {
        let winstrument: *mut IndexScanInstrumentation;

        Assert!(ParallelWorkerNumber < (*(*node).biss_SharedInfo).num_workers);
        /* &node->biss_SharedInfo->winstrument[ParallelWorkerNumber], through the flexible array member */
        winstrument = (&raw mut (*(*node).biss_SharedInfo).winstrument)
            .cast::<IndexScanInstrumentation>()
            .offset(ParallelWorkerNumber as isize);

        /*
         * We have to accumulate the stats rather than performing a memcpy.
         * When a Gather/GatherMerge node finishes it will perform planner
         * shutdown on the workers.  On rescan it will spin up new workers
         * which will have a new BitmapIndexScanState and zeroed stats.
         */
        (*winstrument).nsearches = (*winstrument)
            .nsearches
            .wrapping_add((*(*node).biss_Instrument).nsearches);
    }

    /*
     * close the index relation (no-op if we didn't open it)
     */
    if !indexScanDesc.is_null() {
        index_endscan(indexScanDesc);
    }
    if !indexRelationDesc.is_null() {
        index_close(indexRelationDesc, NoLock as LOCKMODE);
    }
}

/* ----------------------------------------------------------------
 *		ExecInitBitmapIndexScan
 *
 *		Initializes the index scan's state information.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitBitmapIndexScan(
    node: *mut BitmapIndexScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut BitmapIndexScanState {
    let indexstate: *mut BitmapIndexScanState;
    let lockmode: LOCKMODE;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) == 0);

    /*
     * create state structure
     */
    indexstate = makeNode::<BitmapIndexScanState>(T_BitmapIndexScanState);
    (*indexstate).ss.ps.plan = node as *mut Plan;
    (*indexstate).ss.ps.state = estate;
    (*indexstate).ss.ps.ExecProcNode = Some(ExecBitmapIndexScan);

    /* normally we don't make the result bitmap till runtime */
    (*indexstate).biss_result = null_mut();

    /*
     * We do not open or lock the base relation here.  We assume that an
     * ancestor BitmapHeapScan node is holding AccessShareLock (or better) on
     * the heap relation throughout the execution of the plan tree.
     */

    (*indexstate).ss.ss_currentRelation = null_mut();
    (*indexstate).ss.ss_currentScanDesc = null_mut();

    /*
     * Miscellaneous initialization
     *
     * We do not need a standard exprcontext for this node, though we may
     * decide below to create a runtime-key exprcontext
     */

    /*
     * initialize child expressions
     *
     * We don't need to initialize targetlist or qual since neither are used.
     *
     * Note: we don't initialize all of the indexqual expression, only the
     * sub-parts corresponding to runtime keys (see below).
     */

    /*
     * If we are just doing EXPLAIN (ie, aren't going to run the plan), stop
     * here.  This allows an index-advisor plugin to EXPLAIN a plan containing
     * references to nonexistent indexes.
     */
    if (eflags & EXEC_FLAG_EXPLAIN_ONLY) != 0 {
        return indexstate;
    }

    /* Set up instrumentation of bitmap index scans if requested */
    if (*estate).es_instrument != 0 {
        (*indexstate).biss_Instrument = palloc0_object::<IndexScanInstrumentation>();
    }

    /* Open the index relation. */
    lockmode = (*exec_rt_fetch((*node).scan.scanrelid, estate)).rellockmode;
    (*indexstate).biss_RelationDesc = index_open((*node).indexid, lockmode);

    /*
     * Initialize index-specific scan state
     */
    (*indexstate).biss_RuntimeKeysReady = false;
    (*indexstate).biss_RuntimeKeys = null_mut();
    (*indexstate).biss_NumRuntimeKeys = 0;

    /*
     * build the index scan keys from the index qualification
     */
    ExecIndexBuildScanKeys(
        indexstate as *mut PlanState,
        (*indexstate).biss_RelationDesc,
        (*node).indexqual,
        false,
        &raw mut (*indexstate).biss_ScanKeys,
        &raw mut (*indexstate).biss_NumScanKeys,
        &raw mut (*indexstate).biss_RuntimeKeys,
        &raw mut (*indexstate).biss_NumRuntimeKeys,
        &raw mut (*indexstate).biss_ArrayKeys,
        &raw mut (*indexstate).biss_NumArrayKeys,
    );

    /*
     * If we have runtime keys or array keys, we need an ExprContext to
     * evaluate them. We could just create a "standard" plan node exprcontext,
     * but to keep the code looking similar to nodeIndexscan.c, it seems
     * better to stick with the approach of using a separate ExprContext.
     */
    if (*indexstate).biss_NumRuntimeKeys != 0 || (*indexstate).biss_NumArrayKeys != 0 {
        let stdecontext: *mut ExprContext = (*indexstate).ss.ps.ps_ExprContext;

        ExecAssignExprContext(estate, &raw mut (*indexstate).ss.ps);
        (*indexstate).biss_RuntimeContext = (*indexstate).ss.ps.ps_ExprContext;
        (*indexstate).ss.ps.ps_ExprContext = stdecontext;
    } else {
        (*indexstate).biss_RuntimeContext = null_mut();
    }

    /*
     * Initialize scan descriptor.
     */
    (*indexstate).biss_ScanDesc = index_beginscan_bitmap(
        (*indexstate).biss_RelationDesc,
        (*estate).es_snapshot,
        (*indexstate).biss_Instrument,
        (*indexstate).biss_NumScanKeys,
    );

    /*
     * If no run-time keys to calculate, go ahead and pass the scankeys to the
     * index AM.
     */
    if (*indexstate).biss_NumRuntimeKeys == 0 && (*indexstate).biss_NumArrayKeys == 0 {
        index_rescan(
            (*indexstate).biss_ScanDesc,
            (*indexstate).biss_ScanKeys,
            (*indexstate).biss_NumScanKeys,
            null_mut(),
            0,
        );
    }

    /*
     * all done.
     */
    indexstate
}

/* ----------------------------------------------------------------
 *		ExecBitmapIndexScanEstimate
 *
 *		Compute the amount of space we'll need in the parallel
 *		query DSM, and inform pcxt->estimator about our needs.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapIndexScanEstimate(
    node: *mut BitmapIndexScanState,
    pcxt: *mut ParallelContext,
) {
    let size: Size;

    /*
     * Parallel bitmap index scans are not supported, but we still need to
     * store the scan's instrumentation in DSM during parallel query
     */
    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = offset_of!(SharedIndexScanInstrumentation, winstrument).wrapping_add(
        ((*pcxt).nworkers as Size).wrapping_mul(size_of::<IndexScanInstrumentation>()),
    );
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/* ----------------------------------------------------------------
 *		ExecBitmapIndexScanInitializeDSM
 *
 *		Set up bitmap index scan shared instrumentation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapIndexScanInitializeDSM(
    node: *mut BitmapIndexScanState,
    pcxt: *mut ParallelContext,
) {
    let size: Size;

    /* don't need this if not instrumenting or no workers */
    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = offset_of!(SharedIndexScanInstrumentation, winstrument).wrapping_add(
        ((*pcxt).nworkers as Size).wrapping_mul(size_of::<IndexScanInstrumentation>()),
    );
    (*node).biss_SharedInfo =
        shm_toc_allocate((*pcxt).toc, size) as *mut SharedIndexScanInstrumentation;
    shm_toc_insert(
        (*pcxt).toc,
        ((*(*node).ss.ps.plan).plan_node_id as uint64)
            .wrapping_add(PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET),
        (*node).biss_SharedInfo as *mut c_void,
    );

    /* Each per-worker area must start out as zeroes */
    memset((*node).biss_SharedInfo as *mut c_void, 0, size);
    (*(*node).biss_SharedInfo).num_workers = (*pcxt).nworkers;
}

/* ----------------------------------------------------------------
 *		ExecBitmapIndexScanInitializeWorker
 *
 *		Copy relevant information from TOC into planstate.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapIndexScanInitializeWorker(
    node: *mut BitmapIndexScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    /* don't need this if not instrumenting */
    if (*node).ss.ps.instrument.is_null() {
        return;
    }

    (*node).biss_SharedInfo = shm_toc_lookup(
        (*pwcxt).toc,
        ((*(*node).ss.ps.plan).plan_node_id as uint64)
            .wrapping_add(PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET),
        false,
    ) as *mut SharedIndexScanInstrumentation;
}

/* ----------------------------------------------------------------
 * ExecBitmapIndexScanRetrieveInstrumentation
 *
 *		Transfer bitmap index scan statistics from DSM to private memory.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapIndexScanRetrieveInstrumentation(
    node: *mut BitmapIndexScanState,
) {
    let SharedInfo: *mut SharedIndexScanInstrumentation = (*node).biss_SharedInfo;
    let size: usize;

    if SharedInfo.is_null() {
        return;
    }

    /* Create a copy of SharedInfo in backend-local memory */
    size = offset_of!(SharedIndexScanInstrumentation, winstrument).wrapping_add(
        ((*SharedInfo).num_workers as Size).wrapping_mul(size_of::<IndexScanInstrumentation>()),
    );
    (*node).biss_SharedInfo = palloc(size) as *mut SharedIndexScanInstrumentation;
    memcpy(
        (*node).biss_SharedInfo as *mut c_void,
        SharedInfo as *const c_void,
        size,
    );
}
