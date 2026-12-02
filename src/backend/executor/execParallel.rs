/*-------------------------------------------------------------------------
 *
 * execParallel.rs
 *	  Support routines for parallel execution.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * This file contains routines that are intended to support setting up,
 * using, and tearing down a ParallelContext from within the PostgreSQL
 * executor.  The ParallelContext machinery will handle starting the
 * workers and ensuring that their state generally matches that of the
 * leader; see src/backend/access/transam/README.parallel for details.
 * However, we must save and restore relevant executor state, such as
 * any ParamListInfo associated with the query, buffer/WAL usage info, and
 * the actual plan to be passed down to the worker.
 *
 * IDENTIFICATION
 *	  src/backend/executor/execParallel.rs
 *
 * Ported from execParallel.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(ExecInitParallelPlan(_, _, _, _, _));
pg_check_decl!(ExecParallelCreateReaders(_));
pg_check_decl!(ExecParallelReinitialize(_, _, _));
pg_check_decl!(ExecParallelFinish(_));
pg_check_decl!(ExecParallelCleanup(_));
pg_check_decl!(ParallelQueryMain(_, _));

/*
 * Magic numbers for parallel executor communication.  We use constants
 * greater than any 32-bit integer here so that values < 2^32 can be used
 * by individual parallel nodes to store their own state.
 */
const PARALLEL_KEY_EXECUTOR_FIXED: uint64 = UINT64CONST(0xE000000000000001);
const PARALLEL_KEY_PLANNEDSTMT: uint64 = UINT64CONST(0xE000000000000002);
const PARALLEL_KEY_PARAMLISTINFO: uint64 = UINT64CONST(0xE000000000000003);
const PARALLEL_KEY_BUFFER_USAGE: uint64 = UINT64CONST(0xE000000000000004);
const PARALLEL_KEY_TUPLE_QUEUE: uint64 = UINT64CONST(0xE000000000000005);
const PARALLEL_KEY_INSTRUMENTATION: uint64 = UINT64CONST(0xE000000000000006);
const PARALLEL_KEY_DSA: uint64 = UINT64CONST(0xE000000000000007);
const PARALLEL_KEY_QUERY_TEXT: uint64 = UINT64CONST(0xE000000000000008);
const PARALLEL_KEY_JIT_INSTRUMENTATION: uint64 = UINT64CONST(0xE000000000000009);
const PARALLEL_KEY_WAL_USAGE: uint64 = UINT64CONST(0xE00000000000000A);

/* #define PARALLEL_TUPLE_QUEUE_SIZE		65536 (a plain int) */
const PARALLEL_TUPLE_QUEUE_SIZE: c_int = 65536;

/*
 * Fixed-size random stuff that we need to pass to parallel workers.
 */
#[repr(C)]
struct FixedParallelExecutorState {
    tuples_needed: int64, /* tuple bound, see ExecSetTupleBound */
    param_exec: dsa_pointer,
    eflags: c_int,
    jit_flags: c_int,
}

/*
 * DSM structure for accumulating per-PlanState instrumentation.
 *
 * instrument_options: Same meaning here as in instrument.c.
 *
 * instrument_offset: Offset, relative to the start of this structure,
 * of the first NodeInstrumentation object.  This will depend on the length of
 * the plan_node_id array.
 *
 * num_workers: Number of workers.
 *
 * num_plan_nodes: Number of plan nodes.
 *
 * plan_node_id: Array of plan nodes for which we are gathering instrumentation
 * from parallel workers.  The length of this array is given by num_plan_nodes.
 *
 * (execParallel.h only declares the struct; this definition shadows the
 * opaque type of the bindings, and the pointer is converted where it is
 * stored in or read from ParallelExecutorInfo.)
 */
#[repr(C)]
struct SharedExecutorInstrumentation {
    instrument_options: c_int,
    instrument_offset: c_int,
    num_workers: c_int,
    num_plan_nodes: c_int,
    /* FLEXIBLE_ARRAY_MEMBER */
    plan_node_id: [c_int; 0],
    /*
     * Array of num_plan_nodes * num_workers NodeInstrumentation objects
     * follows.
     */
}

/*
 * #define GetInstrumentationArray(sei) \
 *	(StaticAssertVariableIsOfTypeMacro(sei, SharedExecutorInstrumentation *), \
 *	 (NodeInstrumentation *) (((char *) sei) + sei->instrument_offset))
 */
#[inline(always)]
unsafe fn GetInstrumentationArray(
    sei: *mut SharedExecutorInstrumentation,
) -> *mut NodeInstrumentation {
    (sei as *mut c_char).offset((*sei).instrument_offset as isize) as *mut NodeInstrumentation
}

/* Context object for ExecParallelEstimate. */
#[repr(C)]
struct ExecParallelEstimateContext {
    pcxt: *mut ParallelContext,
    nnodes: c_int,
}

/* Context object for ExecParallelInitializeDSM. */
#[repr(C)]
struct ExecParallelInitializeDSMContext {
    pcxt: *mut ParallelContext,
    instrumentation: *mut SharedExecutorInstrumentation,
    nnodes: c_int,
}

/* Layouts of the C structs, from a C program built against 19.0's headers. */
const _: () = assert!(size_of::<FixedParallelExecutorState>() == 24);
const _: () = assert!(align_of::<FixedParallelExecutorState>() == 8);
const _: () = assert!(offset_of!(FixedParallelExecutorState, tuples_needed) == 0);
const _: () = assert!(offset_of!(FixedParallelExecutorState, param_exec) == 8);
const _: () = assert!(offset_of!(FixedParallelExecutorState, eflags) == 16);
const _: () = assert!(offset_of!(FixedParallelExecutorState, jit_flags) == 20);
const _: () = assert!(size_of::<SharedExecutorInstrumentation>() == 16);
const _: () = assert!(align_of::<SharedExecutorInstrumentation>() == 4);
const _: () = assert!(offset_of!(SharedExecutorInstrumentation, instrument_options) == 0);
const _: () = assert!(offset_of!(SharedExecutorInstrumentation, instrument_offset) == 4);
const _: () = assert!(offset_of!(SharedExecutorInstrumentation, num_workers) == 8);
const _: () = assert!(offset_of!(SharedExecutorInstrumentation, num_plan_nodes) == 12);
const _: () = assert!(offset_of!(SharedExecutorInstrumentation, plan_node_id) == 16);
const _: () = assert!(size_of::<ExecParallelEstimateContext>() == 16);
const _: () = assert!(align_of::<ExecParallelEstimateContext>() == 8);
const _: () = assert!(offset_of!(ExecParallelEstimateContext, pcxt) == 0);
const _: () = assert!(offset_of!(ExecParallelEstimateContext, nnodes) == 8);
const _: () = assert!(size_of::<ExecParallelInitializeDSMContext>() == 24);
const _: () = assert!(align_of::<ExecParallelInitializeDSMContext>() == 8);
const _: () = assert!(offset_of!(ExecParallelInitializeDSMContext, pcxt) == 0);
const _: () = assert!(offset_of!(ExecParallelInitializeDSMContext, instrumentation) == 8);
const _: () = assert!(offset_of!(ExecParallelInitializeDSMContext, nnodes) == 16);

/*
 * Create a serialized representation of the plan to be sent to each worker.
 */
unsafe fn ExecSerializePlan(mut plan: *mut Plan, estate: *mut EState) -> *mut c_char {
    let pstmt: *mut PlannedStmt;
    let mut lc: *mut ListCell;

    /* We can't scribble on the original plan, so make a copy. */
    plan = copyObject(plan);

    /*
     * The worker will start its own copy of the executor, and that copy will
     * insert a junk filter if the toplevel node has any resjunk entries. We
     * don't want that to happen, because while resjunk columns shouldn't be
     * sent back to the user, here the tuples are coming back to another
     * backend which may very well need them.  So mutate the target list
     * accordingly.  This is sort of a hack; there might be better ways to do
     * this...
     */
    foreach!(lc, (*plan).targetlist, {
        let tle: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, lc);

        (*tle).resjunk = false;
    });

    /*
     * Create a dummy PlannedStmt.  Most of the fields don't need to be valid
     * for our purposes, but the worker will need at least a minimal
     * PlannedStmt to start the executor.
     */
    pstmt = makeNode::<PlannedStmt>(T_PlannedStmt);
    (*pstmt).commandType = CMD_SELECT;
    (*pstmt).queryId = pgstat_get_my_query_id();
    (*pstmt).planId = pgstat_get_my_plan_id();
    (*pstmt).hasReturning = false;
    (*pstmt).hasModifyingCTE = false;
    (*pstmt).canSetTag = true;
    (*pstmt).transientPlan = false;
    (*pstmt).dependsOnRole = false;
    (*pstmt).parallelModeNeeded = false;
    (*pstmt).planTree = plan;
    (*pstmt).partPruneInfos = (*estate).es_part_prune_infos;
    (*pstmt).rtable = (*estate).es_range_table;
    (*pstmt).unprunableRelids = (*estate).es_unpruned_relids;
    (*pstmt).permInfos = (*estate).es_rteperminfos;
    (*pstmt).appendRelations = NIL;
    (*pstmt).planOrigin = PLAN_STMT_INTERNAL;

    /*
     * Transfer only parallel-safe subplans, leaving a NULL "hole" in the list
     * for unsafe ones (so that the list indexes of the safe ones are
     * preserved).  This positively ensures that the worker won't try to run,
     * or even do ExecInitNode on, an unsafe subplan.  That's important to
     * protect, eg, non-parallel-aware FDWs from getting into trouble.
     */
    (*pstmt).subplans = NIL;
    foreach!(lc, (*(*estate).es_plannedstmt).subplans, {
        let mut subplan: *mut Plan = *lfirst(lc) as *mut Plan;

        if !subplan.is_null() && !(*subplan).parallel_safe {
            subplan = null_mut();
        }
        (*pstmt).subplans = lappend((*pstmt).subplans, subplan as *mut c_void);
    });

    (*pstmt).rewindPlanIDs = null_mut();
    (*pstmt).rowMarks = NIL;

    /*
     * Pass the row mark and result relation relids to parallel workers. They
     * may need to check them to inform heuristics.
     */
    (*pstmt).rowMarkRelids = (*(*estate).es_plannedstmt).rowMarkRelids;
    (*pstmt).resultRelationRelids = (*(*estate).es_plannedstmt).resultRelationRelids;
    (*pstmt).relationOids = NIL;
    (*pstmt).invalItems = NIL; /* workers can't replan anyway... */
    (*pstmt).paramExecTypes = (*(*estate).es_plannedstmt).paramExecTypes;
    (*pstmt).utilityStmt = null_mut();
    (*pstmt).stmt_location = -1;
    (*pstmt).stmt_len = -1;

    /* Return serialized copy of our dummy PlannedStmt. */
    nodeToString(pstmt as *const c_void)
}

/*
 * Parallel-aware plan nodes (and occasionally others) may need some state
 * which is shared across all parallel workers.  Before we size the DSM, give
 * them a chance to call shm_toc_estimate_chunk or shm_toc_estimate_keys on
 * &pcxt->estimator.
 *
 * While we're at it, count the number of PlanState nodes in the tree, so
 * we know how many Instrumentation structures we need.
 */
unsafe extern "C" fn ExecParallelEstimate(
    planstate: *mut PlanState,
    e: *mut ExecParallelEstimateContext,
) -> bool {
    if planstate.is_null() {
        return false;
    }

    /* Count this node. */
    (*e).nnodes = (*e).nnodes.wrapping_add(1);

    match nodeTag(planstate) {
        T_SeqScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecSeqScanEstimate(planstate as *mut SeqScanState, (*e).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecSeqScanInstrumentEstimate(planstate as *mut SeqScanState, (*e).pcxt);
        }
        T_IndexScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecIndexScanEstimate(planstate as *mut IndexScanState, (*e).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIndexScanInstrumentEstimate(planstate as *mut IndexScanState, (*e).pcxt);
        }
        T_IndexOnlyScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecIndexOnlyScanEstimate(planstate as *mut IndexOnlyScanState, (*e).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIndexOnlyScanInstrumentEstimate(planstate as *mut IndexOnlyScanState, (*e).pcxt);
        }
        T_BitmapIndexScanState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecBitmapIndexScanEstimate(planstate as *mut BitmapIndexScanState, (*e).pcxt);
        }
        T_ForeignScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecForeignScanEstimate(planstate as *mut ForeignScanState, (*e).pcxt);
            }
        }
        T_TidRangeScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecTidRangeScanEstimate(planstate as *mut TidRangeScanState, (*e).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecTidRangeScanInstrumentEstimate(planstate as *mut TidRangeScanState, (*e).pcxt);
        }
        T_AppendState => {
            if (*(*planstate).plan).parallel_aware {
                ExecAppendEstimate(planstate as *mut AppendState, (*e).pcxt);
            }
        }
        T_CustomScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecCustomScanEstimate(planstate as *mut CustomScanState, (*e).pcxt);
            }
        }
        T_BitmapHeapScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecBitmapHeapEstimate(planstate as *mut BitmapHeapScanState, (*e).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecBitmapHeapInstrumentEstimate(planstate as *mut BitmapHeapScanState, (*e).pcxt);
        }
        T_HashJoinState => {
            if (*(*planstate).plan).parallel_aware {
                ExecHashJoinEstimate(planstate as *mut HashJoinState, (*e).pcxt);
            }
        }
        T_HashState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecHashEstimate(planstate as *mut HashState, (*e).pcxt);
        }
        T_SortState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecSortEstimate(planstate as *mut SortState, (*e).pcxt);
        }
        T_IncrementalSortState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIncrementalSortEstimate(planstate as *mut IncrementalSortState, (*e).pcxt);
        }
        T_AggState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecAggEstimate(planstate as *mut AggState, (*e).pcxt);
        }
        T_MemoizeState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecMemoizeEstimate(planstate as *mut MemoizeState, (*e).pcxt);
        }
        _ => {}
    }

    planstate_tree_walker(planstate, ExecParallelEstimate, e)
}

/*
 * Estimate the amount of space required to serialize the indicated parameters.
 */
unsafe fn EstimateParamExecSpace(estate: *mut EState, params: *mut Bitmapset) -> Size {
    let mut paramid: c_int;
    let mut sz: Size = size_of::<c_int>();

    paramid = -1;
    loop {
        paramid = bms_next_member(params, paramid);
        if paramid < 0 {
            break;
        }
        let typeOid: Oid;
        let mut typLen: int16 = 0;
        let mut typByVal: bool = false;
        let prm: *mut ParamExecData;

        prm = (*estate).es_param_exec_vals.offset(paramid as isize);
        typeOid = list_nth_oid((*(*estate).es_plannedstmt).paramExecTypes, paramid);

        sz = add_size(sz, size_of::<c_int>()); /* space for paramid */

        /* space for datum/isnull */
        if OidIsValid(typeOid) {
            get_typlenbyval(typeOid, &raw mut typLen, &raw mut typByVal);
        } else {
            /* If no type OID, assume by-value, like copyParamList does. */
            typLen = size_of::<Datum>() as int16;
            typByVal = true;
        }
        sz = add_size(
            sz,
            datumEstimateSpace((*prm).value, (*prm).isnull, typByVal, typLen as c_int),
        );
    }
    sz
}

/*
 * Serialize specified PARAM_EXEC parameters.
 *
 * We write the number of parameters first, as a 4-byte integer, and then
 * write details for each parameter in turn.  The details for each parameter
 * consist of a 4-byte paramid (location of param in execution time internal
 * parameter array) and then the datum as serialized by datumSerialize().
 */
unsafe fn SerializeParamExecParams(
    estate: *mut EState,
    params: *mut Bitmapset,
    area: *mut dsa_area,
) -> dsa_pointer {
    let size: Size;
    let nparams: c_int;
    let mut paramid: c_int;
    let mut prm: *mut ParamExecData;
    let handle: dsa_pointer;
    let mut start_address: *mut c_char;

    /* Allocate enough space for the current parameter values. */
    size = EstimateParamExecSpace(estate, params);
    handle = dsa_allocate(area, size);
    start_address = dsa_get_address(area, handle) as *mut c_char;

    /* First write the number of parameters as a 4-byte integer. */
    nparams = bms_num_members(params);
    memcpy(
        start_address as *mut c_void,
        &raw const nparams as *const c_void,
        size_of::<c_int>(),
    );
    start_address = start_address.add(size_of::<c_int>());

    /* Write details for each parameter in turn. */
    paramid = -1;
    loop {
        paramid = bms_next_member(params, paramid);
        if paramid < 0 {
            break;
        }
        let typeOid: Oid;
        let mut typLen: int16 = 0;
        let mut typByVal: bool = false;

        prm = (*estate).es_param_exec_vals.offset(paramid as isize);
        typeOid = list_nth_oid((*(*estate).es_plannedstmt).paramExecTypes, paramid);

        /* Write paramid. */
        memcpy(
            start_address as *mut c_void,
            &raw const paramid as *const c_void,
            size_of::<c_int>(),
        );
        start_address = start_address.add(size_of::<c_int>());

        /* Write datum/isnull */
        if OidIsValid(typeOid) {
            get_typlenbyval(typeOid, &raw mut typLen, &raw mut typByVal);
        } else {
            /* If no type OID, assume by-value, like copyParamList does. */
            typLen = size_of::<Datum>() as int16;
            typByVal = true;
        }
        datumSerialize(
            (*prm).value,
            (*prm).isnull,
            typByVal,
            typLen as c_int,
            &raw mut start_address,
        );
    }

    handle
}

/*
 * Restore specified PARAM_EXEC parameters.
 */
unsafe fn RestoreParamExecParams(mut start_address: *mut c_char, estate: *mut EState) {
    let mut nparams: c_int = 0;
    let mut i: c_int;
    let mut paramid: c_int = 0;

    memcpy(
        &raw mut nparams as *mut c_void,
        start_address as *const c_void,
        size_of::<c_int>(),
    );
    start_address = start_address.add(size_of::<c_int>());

    i = 0;
    while i < nparams {
        let prm: *mut ParamExecData;

        /* Read paramid */
        memcpy(
            &raw mut paramid as *mut c_void,
            start_address as *const c_void,
            size_of::<c_int>(),
        );
        start_address = start_address.add(size_of::<c_int>());
        prm = (*estate).es_param_exec_vals.offset(paramid as isize);

        /* Read datum/isnull. */
        (*prm).value = datumRestore(&raw mut start_address, &raw mut (*prm).isnull);
        (*prm).execPlan = null_mut();
        i += 1;
    }
}

/*
 * Initialize the dynamic shared memory segment that will be used to control
 * parallel execution.
 */
unsafe extern "C" fn ExecParallelInitializeDSM(
    planstate: *mut PlanState,
    d: *mut ExecParallelInitializeDSMContext,
) -> bool {
    if planstate.is_null() {
        return false;
    }

    /* If instrumentation is enabled, initialize slot for this node. */
    if !(*d).instrumentation.is_null() {
        *(&raw mut (*(*d).instrumentation).plan_node_id as *mut c_int)
            .offset((*d).nnodes as isize) = (*(*planstate).plan).plan_node_id;
    }

    /* Count this node. */
    (*d).nnodes = (*d).nnodes.wrapping_add(1);

    /*
     * Call initializers for DSM-using plan nodes.
     *
     * Most plan nodes won't do anything here, but plan nodes that allocated
     * DSM may need to initialize shared state in the DSM before parallel
     * workers are launched.  They can allocate the space they previously
     * estimated using shm_toc_allocate, and add the keys they previously
     * estimated using shm_toc_insert, in each case targeting pcxt->toc.
     */
    match nodeTag(planstate) {
        T_SeqScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecSeqScanInitializeDSM(planstate as *mut SeqScanState, (*d).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecSeqScanInstrumentInitDSM(planstate as *mut SeqScanState, (*d).pcxt);
        }
        T_IndexScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecIndexScanInitializeDSM(planstate as *mut IndexScanState, (*d).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIndexScanInstrumentInitDSM(planstate as *mut IndexScanState, (*d).pcxt);
        }
        T_IndexOnlyScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecIndexOnlyScanInitializeDSM(planstate as *mut IndexOnlyScanState, (*d).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIndexOnlyScanInstrumentInitDSM(planstate as *mut IndexOnlyScanState, (*d).pcxt);
        }
        T_BitmapIndexScanState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecBitmapIndexScanInitializeDSM(planstate as *mut BitmapIndexScanState, (*d).pcxt);
        }
        T_ForeignScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecForeignScanInitializeDSM(planstate as *mut ForeignScanState, (*d).pcxt);
            }
        }
        T_TidRangeScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecTidRangeScanInitializeDSM(planstate as *mut TidRangeScanState, (*d).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecTidRangeScanInstrumentInitDSM(planstate as *mut TidRangeScanState, (*d).pcxt);
        }
        T_AppendState => {
            if (*(*planstate).plan).parallel_aware {
                ExecAppendInitializeDSM(planstate as *mut AppendState, (*d).pcxt);
            }
        }
        T_CustomScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecCustomScanInitializeDSM(planstate as *mut CustomScanState, (*d).pcxt);
            }
        }
        T_BitmapHeapScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecBitmapHeapInitializeDSM(planstate as *mut BitmapHeapScanState, (*d).pcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecBitmapHeapInstrumentInitDSM(planstate as *mut BitmapHeapScanState, (*d).pcxt);
        }
        T_HashJoinState => {
            if (*(*planstate).plan).parallel_aware {
                ExecHashJoinInitializeDSM(planstate as *mut HashJoinState, (*d).pcxt);
            }
        }
        T_HashState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecHashInitializeDSM(planstate as *mut HashState, (*d).pcxt);
        }
        T_SortState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecSortInitializeDSM(planstate as *mut SortState, (*d).pcxt);
        }
        T_IncrementalSortState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIncrementalSortInitializeDSM(planstate as *mut IncrementalSortState, (*d).pcxt);
        }
        T_AggState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecAggInitializeDSM(planstate as *mut AggState, (*d).pcxt);
        }
        T_MemoizeState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecMemoizeInitializeDSM(planstate as *mut MemoizeState, (*d).pcxt);
        }
        _ => {}
    }

    planstate_tree_walker(planstate, ExecParallelInitializeDSM, d)
}

/*
 * It sets up the response queues for backend workers to return tuples
 * to the main backend and start the workers.
 */
unsafe fn ExecParallelSetupTupleQueues(
    pcxt: *mut ParallelContext,
    reinitialize: bool,
) -> *mut *mut shm_mq_handle {
    let responseq: *mut *mut shm_mq_handle;
    let tqueuespace: *mut c_char;
    let mut i: c_int;

    /* Skip this if no workers. */
    if (*pcxt).nworkers == 0 {
        return null_mut();
    }

    /* Allocate memory for shared memory queue handles. */
    responseq = palloc(((*pcxt).nworkers as Size).wrapping_mul(size_of::<*mut shm_mq_handle>()))
        as *mut *mut shm_mq_handle;

    /*
     * If not reinitializing, allocate space from the DSM for the queues;
     * otherwise, find the already allocated space.
     */
    if !reinitialize {
        tqueuespace = shm_toc_allocate(
            (*pcxt).toc,
            mul_size(PARALLEL_TUPLE_QUEUE_SIZE as Size, (*pcxt).nworkers as Size),
        ) as *mut c_char;
    } else {
        tqueuespace = shm_toc_lookup((*pcxt).toc, PARALLEL_KEY_TUPLE_QUEUE, false) as *mut c_char;
    }

    /* Create the queues, and become the receiver for each. */
    i = 0;
    while i < (*pcxt).nworkers {
        let mq: *mut shm_mq;

        mq = shm_mq_create(
            tqueuespace.add((i as Size).wrapping_mul(PARALLEL_TUPLE_QUEUE_SIZE as Size))
                as *mut c_void,
            PARALLEL_TUPLE_QUEUE_SIZE as Size,
        );

        shm_mq_set_receiver(mq, MyProc);
        *responseq.offset(i as isize) = shm_mq_attach(mq, (*pcxt).seg, null_mut());
        i += 1;
    }

    /* Add array of queues to shm_toc, so others can find it. */
    if !reinitialize {
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_TUPLE_QUEUE,
            tqueuespace as *mut c_void,
        );
    }

    /* Return array of handles. */
    responseq
}

/*
 * Sets up the required infrastructure for backend workers to perform
 * execution and return results to the main backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitParallelPlan(
    planstate: *mut PlanState,
    estate: *mut EState,
    sendParams: *mut Bitmapset,
    nworkers: c_int,
    tuples_needed: int64,
) -> *mut ParallelExecutorInfo {
    pg_func!(ExecInitParallelPlan);
    let pei: *mut ParallelExecutorInfo;
    let pcxt: *mut ParallelContext;
    let mut e: ExecParallelEstimateContext = zeroed(); /* uninitialized in the C */
    let mut d: ExecParallelInitializeDSMContext = zeroed(); /* uninitialized in the C */
    let fpes: *mut FixedParallelExecutorState;
    let pstmt_data: *mut c_char;
    let pstmt_space: *mut c_char;
    let mut paramlistinfo_space: *mut c_char;
    let bufusage_space: *mut BufferUsage;
    let walusage_space: *mut WalUsage;
    let mut instrumentation: *mut SharedExecutorInstrumentation = null_mut();
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut jit_instrumentation: *mut SharedJitInstrumentation = null_mut();
    let pstmt_len: c_int;
    let paramlistinfo_len: c_int;
    let mut instrumentation_len: c_int = 0;
    let mut jit_instrumentation_len: c_int = 0;
    let mut instrument_offset: c_int = 0;
    let dsa_minsize: Size = dsa_minimum_size();
    let query_string: *mut c_char;
    let query_len: c_int;

    /*
     * Force any initplan outputs that we're going to pass to workers to be
     * evaluated, if they weren't already.
     *
     * For simplicity, we use the EState's per-output-tuple ExprContext here.
     * That risks intra-query memory leakage, since we might pass through here
     * many times before that ExprContext gets reset; but ExecSetParamPlan
     * doesn't normally leak any memory in the context (see its comments), so
     * it doesn't seem worth complicating this function's API to pass it a
     * shorter-lived ExprContext.  This might need to change someday.
     */
    ExecSetParamPlanMulti(sendParams, GetPerTupleExprContext(estate));

    /* Allocate object for return value. */
    pei = palloc0_object::<ParallelExecutorInfo>();
    (*pei).finished = false;
    (*pei).planstate = planstate;

    /* Fix up and serialize plan to be sent to workers. */
    pstmt_data = ExecSerializePlan((*planstate).plan, estate);

    /* Create a parallel context. */
    pcxt = CreateParallelContext(
        c"postgres".as_ptr(),
        c"ParallelQueryMain".as_ptr(),
        nworkers,
    );
    (*pei).pcxt = pcxt;

    /*
     * Before telling the parallel context to create a dynamic shared memory
     * segment, we need to figure out how big it should be.  Estimate space
     * for the various things we need to store.
     */

    /* Estimate space for fixed-size state. */
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        size_of::<FixedParallelExecutorState>(),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /* Estimate space for query text. */
    query_len = strlen((*estate).es_sourceText) as c_int;
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        query_len.wrapping_add(1) as usize,
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /* Estimate space for serialized PlannedStmt. */
    pstmt_len = strlen(pstmt_data).wrapping_add(1) as c_int;
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, pstmt_len as usize);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /* Estimate space for serialized ParamListInfo. */
    paramlistinfo_len = EstimateParamListSpace((*estate).es_param_list_info) as c_int;
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, paramlistinfo_len as usize);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /*
     * Estimate space for BufferUsage.
     *
     * If EXPLAIN is not in use and there are no extensions loaded that care,
     * we could skip this.  But we have no way of knowing whether anyone's
     * looking at pgBufferUsage, so do it unconditionally.
     */
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        mul_size(size_of::<BufferUsage>(), (*pcxt).nworkers as Size),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /*
     * Same thing for WalUsage.
     */
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        mul_size(size_of::<WalUsage>(), (*pcxt).nworkers as Size),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /* Estimate space for tuple queues. */
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        mul_size(PARALLEL_TUPLE_QUEUE_SIZE as Size, (*pcxt).nworkers as Size),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /*
     * Give parallel-aware nodes a chance to add to the estimates, and get a
     * count of how many PlanState nodes there are.
     */
    e.pcxt = pcxt;
    e.nnodes = 0;
    ExecParallelEstimate(planstate, &raw mut e);

    /* Estimate space for instrumentation, if required. */
    if (*estate).es_instrument != 0 {
        instrumentation_len = offset_of!(SharedExecutorInstrumentation, plan_node_id)
            .wrapping_add(size_of::<c_int>().wrapping_mul(e.nnodes as Size))
            as c_int;
        instrumentation_len = MAXALIGN(instrumentation_len as usize) as c_int;
        instrument_offset = instrumentation_len;
        instrumentation_len = (instrumentation_len as Size).wrapping_add(mul_size(
            size_of::<NodeInstrumentation>(),
            mul_size(e.nnodes as Size, nworkers as Size),
        )) as c_int;
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, instrumentation_len as usize);
        shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

        /* Estimate space for JIT instrumentation, if required. */
        if (*estate).es_jit_flags != PGJIT_NONE {
            jit_instrumentation_len = offset_of!(SharedJitInstrumentation, jit_instr)
                .wrapping_add(size_of::<JitInstrumentation>().wrapping_mul(nworkers as Size))
                as c_int;
            shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, jit_instrumentation_len as usize);
            shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
        }
    }

    /* Estimate space for DSA area. */
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, dsa_minsize);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /*
     * InitializeParallelDSM() passes the active snapshot to the parallel
     * worker, which uses it to set es_snapshot.  Make sure we don't set
     * es_snapshot differently in the child.
     */
    Assert!(GetActiveSnapshot() == (*estate).es_snapshot);

    /* Everyone's had a chance to ask for space, so now create the DSM. */
    InitializeParallelDSM(pcxt);

    /*
     * OK, now we have a dynamic shared memory segment, and it should be big
     * enough to store all of the data we estimated we would want to put into
     * it, plus whatever general stuff (not specifically executor-related) the
     * ParallelContext itself needs to store there.  None of the space we
     * asked for has been allocated or initialized yet, though, so do that.
     */

    /* Store fixed-size state. */
    fpes = shm_toc_allocate((*pcxt).toc, size_of::<FixedParallelExecutorState>())
        as *mut FixedParallelExecutorState;
    (*fpes).tuples_needed = tuples_needed;
    (*fpes).param_exec = InvalidDsaPointer;
    (*fpes).eflags = (*estate).es_top_eflags;
    (*fpes).jit_flags = (*estate).es_jit_flags;
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_EXECUTOR_FIXED,
        fpes as *mut c_void,
    );

    /* Store query string */
    query_string = shm_toc_allocate((*pcxt).toc, query_len.wrapping_add(1) as Size) as *mut c_char;
    memcpy(
        query_string as *mut c_void,
        (*estate).es_sourceText as *const c_void,
        query_len.wrapping_add(1) as usize,
    );
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_QUERY_TEXT,
        query_string as *mut c_void,
    );

    /* Store serialized PlannedStmt. */
    pstmt_space = shm_toc_allocate((*pcxt).toc, pstmt_len as Size) as *mut c_char;
    memcpy(
        pstmt_space as *mut c_void,
        pstmt_data as *const c_void,
        pstmt_len as usize,
    );
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_PLANNEDSTMT,
        pstmt_space as *mut c_void,
    );

    /* Store serialized ParamListInfo. */
    paramlistinfo_space = shm_toc_allocate((*pcxt).toc, paramlistinfo_len as Size) as *mut c_char;
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_PARAMLISTINFO,
        paramlistinfo_space as *mut c_void,
    );
    SerializeParamList((*estate).es_param_list_info, &raw mut paramlistinfo_space);

    /* Allocate space for each worker's BufferUsage; no need to initialize. */
    bufusage_space = shm_toc_allocate(
        (*pcxt).toc,
        mul_size(size_of::<BufferUsage>(), (*pcxt).nworkers as Size),
    ) as *mut BufferUsage;
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_BUFFER_USAGE,
        bufusage_space as *mut c_void,
    );
    (*pei).buffer_usage = bufusage_space;

    /* Same for WalUsage. */
    walusage_space = shm_toc_allocate(
        (*pcxt).toc,
        mul_size(size_of::<WalUsage>(), (*pcxt).nworkers as Size),
    ) as *mut WalUsage;
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_KEY_WAL_USAGE,
        walusage_space as *mut c_void,
    );
    (*pei).wal_usage = walusage_space;

    /* Set up the tuple queues that the workers will write into. */
    (*pei).tqueue = ExecParallelSetupTupleQueues(pcxt, false);

    /* We don't need the TupleQueueReaders yet, though. */
    (*pei).reader = null_mut();

    /*
     * If instrumentation options were supplied, allocate space for the data.
     * It only gets partially initialized here; the rest happens during
     * ExecParallelInitializeDSM.
     */
    if (*estate).es_instrument != 0 {
        let instrument: *mut NodeInstrumentation;
        let mut i: c_int;

        instrumentation = shm_toc_allocate((*pcxt).toc, instrumentation_len as Size)
            as *mut SharedExecutorInstrumentation;
        (*instrumentation).instrument_options = (*estate).es_instrument;
        (*instrumentation).instrument_offset = instrument_offset;
        (*instrumentation).num_workers = nworkers;
        (*instrumentation).num_plan_nodes = e.nnodes;
        instrument = GetInstrumentationArray(instrumentation);
        i = 0;
        while i < nworkers.wrapping_mul(e.nnodes) {
            InstrInitNode(
                instrument.offset(i as isize),
                (*estate).es_instrument,
                false,
            );
            i += 1;
        }
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_INSTRUMENTATION,
            instrumentation as *mut c_void,
        );
        (*pei).instrumentation = instrumentation as *mut pg_sys::SharedExecutorInstrumentation;

        if (*estate).es_jit_flags != PGJIT_NONE {
            jit_instrumentation = shm_toc_allocate((*pcxt).toc, jit_instrumentation_len as Size)
                as *mut SharedJitInstrumentation;
            (*jit_instrumentation).num_workers = nworkers;
            memset(
                &raw mut (*jit_instrumentation).jit_instr as *mut c_void,
                0,
                size_of::<JitInstrumentation>().wrapping_mul(nworkers as usize),
            );
            shm_toc_insert(
                (*pcxt).toc,
                PARALLEL_KEY_JIT_INSTRUMENTATION,
                jit_instrumentation as *mut c_void,
            );
            (*pei).jit_instrumentation = jit_instrumentation;
        }
    }

    /*
     * Create a DSA area that can be used by the leader and all workers.
     * (However, if we failed to create a DSM and are using private memory
     * instead, then skip this.)
     */
    if !(*pcxt).seg.is_null() {
        let area_space: *mut c_char;

        area_space = shm_toc_allocate((*pcxt).toc, dsa_minsize) as *mut c_char;
        shm_toc_insert((*pcxt).toc, PARALLEL_KEY_DSA, area_space as *mut c_void);
        (*pei).area = dsa_create_in_place(
            area_space as *mut c_void,
            dsa_minsize,
            LWTRANCHE_PARALLEL_QUERY_DSA as c_int,
            (*pcxt).seg,
        );

        /*
         * Serialize parameters, if any, using DSA storage.  We don't dare use
         * the main parallel query DSM for this because we might relaunch
         * workers after the values have changed (and thus the amount of
         * storage required has changed).
         */
        if !bms_is_empty(sendParams) {
            (*pei).param_exec = SerializeParamExecParams(estate, sendParams, (*pei).area);
            (*fpes).param_exec = (*pei).param_exec;
        }
    }

    /*
     * Give parallel-aware nodes a chance to initialize their shared data.
     * This also initializes the elements of instrumentation->ps_instrument,
     * if it exists.
     */
    d.pcxt = pcxt;
    d.instrumentation = instrumentation;
    d.nnodes = 0;

    /* Install our DSA area while initializing the plan. */
    (*estate).es_query_dsa = (*pei).area;
    ExecParallelInitializeDSM(planstate, &raw mut d);
    (*estate).es_query_dsa = null_mut();

    /*
     * Make sure that the world hasn't shifted under our feet.  This could
     * probably just be an Assert(), but let's be conservative for now.
     */
    if e.nnodes != d.nnodes {
        elog!(ERROR, "inconsistent count of PlanState nodes");
    }

    /* OK, we're ready to rock and roll. */
    pei
}

/*
 * Set up tuple queue readers to read the results of a parallel subplan.
 *
 * This is separate from ExecInitParallelPlan() because we can launch the
 * worker processes and let them start doing something before we do this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelCreateReaders(pei: *mut ParallelExecutorInfo) {
    let nworkers: c_int = (*(*pei).pcxt).nworkers_launched;
    let mut i: c_int;

    Assert!((*pei).reader.is_null());

    if nworkers > 0 {
        (*pei).reader = palloc((nworkers as Size).wrapping_mul(size_of::<*mut TupleQueueReader>()))
            as *mut *mut TupleQueueReader;

        i = 0;
        while i < nworkers {
            shm_mq_set_handle(
                *(*pei).tqueue.offset(i as isize),
                (*(*(*pei).pcxt).worker.offset(i as isize)).bgwhandle,
            );
            *(*pei).reader.offset(i as isize) =
                CreateTupleQueueReader(*(*pei).tqueue.offset(i as isize));
            i += 1;
        }
    }
}

/*
 * Re-initialize the parallel executor shared memory state before launching
 * a fresh batch of workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelReinitialize(
    planstate: *mut PlanState,
    pei: *mut ParallelExecutorInfo,
    sendParams: *mut Bitmapset,
) {
    let estate: *mut EState = (*planstate).state;
    let fpes: *mut FixedParallelExecutorState;

    /* Old workers must already be shut down */
    Assert!((*pei).finished);

    /*
     * Force any initplan outputs that we're going to pass to workers to be
     * evaluated, if they weren't already (see comments in
     * ExecInitParallelPlan).
     */
    ExecSetParamPlanMulti(sendParams, GetPerTupleExprContext(estate));

    ReinitializeParallelDSM((*pei).pcxt);
    (*pei).tqueue = ExecParallelSetupTupleQueues((*pei).pcxt, true);
    (*pei).reader = null_mut();
    (*pei).finished = false;

    fpes = shm_toc_lookup((*(*pei).pcxt).toc, PARALLEL_KEY_EXECUTOR_FIXED, false)
        as *mut FixedParallelExecutorState;

    /* Free any serialized parameters from the last round. */
    if DsaPointerIsValid((*fpes).param_exec) {
        dsa_free((*pei).area, (*fpes).param_exec);
        (*fpes).param_exec = InvalidDsaPointer;
    }

    /* Serialize current parameter values if required. */
    if !bms_is_empty(sendParams) {
        (*pei).param_exec = SerializeParamExecParams(estate, sendParams, (*pei).area);
        (*fpes).param_exec = (*pei).param_exec;
    }

    /* Traverse plan tree and let each child node reset associated state. */
    (*estate).es_query_dsa = (*pei).area;
    ExecParallelReInitializeDSM(planstate, (*pei).pcxt);
    (*estate).es_query_dsa = null_mut();
}

/*
 * Traverse plan tree to reinitialize per-node dynamic shared memory state
 */
unsafe extern "C" fn ExecParallelReInitializeDSM(
    planstate: *mut PlanState,
    pcxt: *mut ParallelContext,
) -> bool {
    if planstate.is_null() {
        return false;
    }

    /*
     * Call reinitializers for DSM-using plan nodes.
     */
    match nodeTag(planstate) {
        T_SeqScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecSeqScanReInitializeDSM(planstate as *mut SeqScanState, pcxt);
            }
        }
        T_IndexScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecIndexScanReInitializeDSM(planstate as *mut IndexScanState, pcxt);
            }
        }
        T_IndexOnlyScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecIndexOnlyScanReInitializeDSM(planstate as *mut IndexOnlyScanState, pcxt);
            }
        }
        T_ForeignScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecForeignScanReInitializeDSM(planstate as *mut ForeignScanState, pcxt);
            }
        }
        T_TidRangeScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecTidRangeScanReInitializeDSM(planstate as *mut TidRangeScanState, pcxt);
            }
        }
        T_AppendState => {
            if (*(*planstate).plan).parallel_aware {
                ExecAppendReInitializeDSM(planstate as *mut AppendState, pcxt);
            }
        }
        T_CustomScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecCustomScanReInitializeDSM(planstate as *mut CustomScanState, pcxt);
            }
        }
        T_BitmapHeapScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecBitmapHeapReInitializeDSM(planstate as *mut BitmapHeapScanState, pcxt);
            }
        }
        T_HashJoinState => {
            if (*(*planstate).plan).parallel_aware {
                ExecHashJoinReInitializeDSM(planstate as *mut HashJoinState, pcxt);
            }
        }
        T_BitmapIndexScanState
        | T_HashState
        | T_SortState
        | T_IncrementalSortState
        | T_MemoizeState => {
            /* these nodes have DSM state, but no reinitialization is required */
        }

        _ => {}
    }

    planstate_tree_walker(planstate, ExecParallelReInitializeDSM, pcxt)
}

/*
 * Copy instrumentation information about this node and its descendants from
 * dynamic shared memory.
 */
unsafe extern "C" fn ExecParallelRetrieveInstrumentation(
    planstate: *mut PlanState,
    instrumentation: *mut SharedExecutorInstrumentation,
) -> bool {
    pg_func!(ExecParallelRetrieveInstrumentation);
    let mut instrument: *mut NodeInstrumentation;
    let mut i: c_int;
    let mut n: c_int;
    let ibytes: c_int;
    let plan_node_id: c_int = (*(*planstate).plan).plan_node_id;
    let oldcontext: MemoryContext;

    /* Find the instrumentation for this node. */
    i = 0;
    while i < (*instrumentation).num_plan_nodes {
        if *(&raw mut (*instrumentation).plan_node_id as *mut c_int).offset(i as isize)
            == plan_node_id
        {
            break;
        }
        i += 1;
    }
    if i >= (*instrumentation).num_plan_nodes {
        elog!(ERROR, "plan node %d not found", plan_node_id);
    }

    /* Accumulate the statistics from all workers. */
    instrument = GetInstrumentationArray(instrumentation);
    instrument = instrument.offset(i.wrapping_mul((*instrumentation).num_workers) as isize);
    n = 0;
    while n < (*instrumentation).num_workers {
        InstrAggNode((*planstate).instrument, instrument.offset(n as isize));
        n += 1;
    }

    /*
     * Also store the per-worker detail.
     *
     * Worker instrumentation should be allocated in the same context as the
     * regular instrumentation information, which is the per-query context.
     * Switch into per-query memory context.
     */
    oldcontext = MemoryContextSwitchTo((*(*planstate).state).es_query_cxt);
    ibytes = mul_size(
        (*instrumentation).num_workers as Size,
        size_of::<NodeInstrumentation>(),
    ) as c_int;
    (*planstate).worker_instrument =
        palloc((ibytes as Size).wrapping_add(offset_of!(WorkerNodeInstrumentation, instrument)))
            as *mut WorkerNodeInstrumentation;
    MemoryContextSwitchTo(oldcontext);

    (*(*planstate).worker_instrument).num_workers = (*instrumentation).num_workers;
    memcpy(
        &raw mut (*(*planstate).worker_instrument).instrument as *mut c_void,
        instrument as *const c_void,
        ibytes as usize,
    );

    /* Perform any node-type-specific work that needs to be done. */
    match nodeTag(planstate) {
        T_IndexScanState => {
            ExecIndexScanRetrieveInstrumentation(planstate as *mut IndexScanState);
        }
        T_IndexOnlyScanState => {
            ExecIndexOnlyScanRetrieveInstrumentation(planstate as *mut IndexOnlyScanState);
        }
        T_BitmapIndexScanState => {
            ExecBitmapIndexScanRetrieveInstrumentation(planstate as *mut BitmapIndexScanState);
        }
        T_SortState => {
            ExecSortRetrieveInstrumentation(planstate as *mut SortState);
        }
        T_IncrementalSortState => {
            ExecIncrementalSortRetrieveInstrumentation(planstate as *mut IncrementalSortState);
        }
        T_HashState => {
            ExecHashRetrieveInstrumentation(planstate as *mut HashState);
        }
        T_AggState => {
            ExecAggRetrieveInstrumentation(planstate as *mut AggState);
        }
        T_MemoizeState => {
            ExecMemoizeRetrieveInstrumentation(planstate as *mut MemoizeState);
        }
        T_BitmapHeapScanState => {
            ExecBitmapHeapRetrieveInstrumentation(planstate as *mut BitmapHeapScanState);
        }
        T_SeqScanState => {
            ExecSeqScanRetrieveInstrumentation(planstate as *mut SeqScanState);
        }
        T_TidRangeScanState => {
            ExecTidRangeScanRetrieveInstrumentation(planstate as *mut TidRangeScanState);
        }
        _ => {}
    }

    planstate_tree_walker(
        planstate,
        ExecParallelRetrieveInstrumentation,
        instrumentation,
    )
}

/*
 * Add up the workers' JIT instrumentation from dynamic shared memory.
 */
unsafe fn ExecParallelRetrieveJitInstrumentation(
    planstate: *mut PlanState,
    shared_jit: *mut SharedJitInstrumentation,
) {
    let combined: *mut JitInstrumentation;
    let ibytes: c_int;

    let mut n: c_int;

    /*
     * Accumulate worker JIT instrumentation into the combined JIT
     * instrumentation, allocating it if required.
     */
    if (*(*planstate).state).es_jit_worker_instr.is_null() {
        (*(*planstate).state).es_jit_worker_instr = MemoryContextAllocZero(
            (*(*planstate).state).es_query_cxt,
            size_of::<JitInstrumentation>(),
        ) as *mut JitInstrumentation;
    }
    combined = (*(*planstate).state).es_jit_worker_instr;

    /* Accumulate all the workers' instrumentations. */
    n = 0;
    while n < (*shared_jit).num_workers {
        InstrJitAgg(
            combined,
            (&raw mut (*shared_jit).jit_instr as *mut JitInstrumentation).offset(n as isize),
        );
        n += 1;
    }

    /*
     * Store the per-worker detail.
     *
     * Similar to ExecParallelRetrieveInstrumentation(), allocate the
     * instrumentation in per-query context.
     */
    ibytes = offset_of!(SharedJitInstrumentation, jit_instr).wrapping_add(mul_size(
        (*shared_jit).num_workers as Size,
        size_of::<JitInstrumentation>(),
    )) as c_int;
    (*planstate).worker_jit_instrument =
        MemoryContextAlloc((*(*planstate).state).es_query_cxt, ibytes as Size)
            as *mut SharedJitInstrumentation;

    memcpy(
        (*planstate).worker_jit_instrument as *mut c_void,
        shared_jit as *const c_void,
        ibytes as usize,
    );
}

/*
 * Finish parallel execution.  We wait for parallel workers to finish, and
 * accumulate their buffer/WAL usage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelFinish(pei: *mut ParallelExecutorInfo) {
    let nworkers: c_int = (*(*pei).pcxt).nworkers_launched;
    let mut i: c_int;

    /* Make this be a no-op if called twice in a row. */
    if (*pei).finished {
        return;
    }

    /*
     * Detach from tuple queues ASAP, so that any still-active workers will
     * notice that no further results are wanted.
     */
    if !(*pei).tqueue.is_null() {
        i = 0;
        while i < nworkers {
            shm_mq_detach(*(*pei).tqueue.offset(i as isize));
            i += 1;
        }
        pfree((*pei).tqueue as *mut c_void);
        (*pei).tqueue = null_mut();
    }

    /*
     * While we're waiting for the workers to finish, let's get rid of the
     * tuple queue readers.  (Any other local cleanup could be done here too.)
     */
    if !(*pei).reader.is_null() {
        i = 0;
        while i < nworkers {
            DestroyTupleQueueReader(*(*pei).reader.offset(i as isize));
            i += 1;
        }
        pfree((*pei).reader as *mut c_void);
        (*pei).reader = null_mut();
    }

    /* Now wait for the workers to finish. */
    WaitForParallelWorkersToFinish((*pei).pcxt);

    /*
     * Next, accumulate buffer/WAL usage.  (This must wait for the workers to
     * finish, or we might get incomplete data.)
     */
    i = 0;
    while i < nworkers {
        InstrAccumParallelQuery(
            (*pei).buffer_usage.offset(i as isize),
            (*pei).wal_usage.offset(i as isize),
        );
        i += 1;
    }

    (*pei).finished = true;
}

/*
 * Accumulate instrumentation, and then clean up whatever ParallelExecutorInfo
 * resources still exist after ExecParallelFinish.  We separate these
 * routines because someone might want to examine the contents of the DSM
 * after ExecParallelFinish and before calling this routine.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelCleanup(pei: *mut ParallelExecutorInfo) {
    /* Accumulate instrumentation, if any. */
    if !(*pei).instrumentation.is_null() {
        ExecParallelRetrieveInstrumentation(
            (*pei).planstate,
            (*pei).instrumentation as *mut SharedExecutorInstrumentation,
        );
    }

    /* Accumulate JIT instrumentation, if any. */
    if !(*pei).jit_instrumentation.is_null() {
        ExecParallelRetrieveJitInstrumentation((*pei).planstate, (*pei).jit_instrumentation);
    }

    /* Free any serialized parameters. */
    if DsaPointerIsValid((*pei).param_exec) {
        dsa_free((*pei).area, (*pei).param_exec);
        (*pei).param_exec = InvalidDsaPointer;
    }
    if !(*pei).area.is_null() {
        dsa_detach((*pei).area);
        (*pei).area = null_mut();
    }
    if !(*pei).pcxt.is_null() {
        DestroyParallelContext((*pei).pcxt);
        (*pei).pcxt = null_mut();
    }
    pfree(pei as *mut c_void);
}

/*
 * Create a DestReceiver to write tuples we produce to the shm_mq designated
 * for that purpose.
 */
unsafe fn ExecParallelGetReceiver(seg: *mut dsm_segment, toc: *mut shm_toc) -> *mut DestReceiver {
    let mut mqspace: *mut c_char;
    let mq: *mut shm_mq;

    mqspace = shm_toc_lookup(toc, PARALLEL_KEY_TUPLE_QUEUE, false) as *mut c_char;
    mqspace = mqspace.offset(ParallelWorkerNumber.wrapping_mul(PARALLEL_TUPLE_QUEUE_SIZE) as isize);
    mq = mqspace as *mut shm_mq;
    shm_mq_set_sender(mq, MyProc);
    CreateTupleQueueDestReceiver(shm_mq_attach(mq, seg, null_mut()))
}

/*
 * Create a QueryDesc for the PlannedStmt we are to execute, and return it.
 */
unsafe fn ExecParallelGetQueryDesc(
    toc: *mut shm_toc,
    receiver: *mut DestReceiver,
    instrument_options: c_int,
) -> *mut QueryDesc {
    let pstmtspace: *mut c_char;
    let mut paramspace: *mut c_char;
    let pstmt: *mut PlannedStmt;
    let paramLI: ParamListInfo;
    let queryString: *mut c_char;

    /* Get the query string from shared memory */
    queryString = shm_toc_lookup(toc, PARALLEL_KEY_QUERY_TEXT, false) as *mut c_char;

    /* Reconstruct leader-supplied PlannedStmt. */
    pstmtspace = shm_toc_lookup(toc, PARALLEL_KEY_PLANNEDSTMT, false) as *mut c_char;
    pstmt = stringToNode(pstmtspace) as *mut PlannedStmt;

    /* Reconstruct ParamListInfo. */
    paramspace = shm_toc_lookup(toc, PARALLEL_KEY_PARAMLISTINFO, false) as *mut c_char;
    paramLI = RestoreParamList(&raw mut paramspace);

    /* Create a QueryDesc for the query. */
    CreateQueryDesc(
        pstmt,
        queryString,
        GetActiveSnapshot(),
        InvalidSnapshot,
        receiver,
        paramLI,
        null_mut(),
        instrument_options,
    )
}

/*
 * Copy instrumentation information from this node and its descendants into
 * dynamic shared memory, so that the parallel leader can retrieve it.
 */
unsafe extern "C" fn ExecParallelReportInstrumentation(
    planstate: *mut PlanState,
    instrumentation: *mut SharedExecutorInstrumentation,
) -> bool {
    pg_func!(ExecParallelReportInstrumentation);
    let mut i: c_int;
    let plan_node_id: c_int = (*(*planstate).plan).plan_node_id;
    let mut instrument: *mut NodeInstrumentation;

    InstrEndLoop((*planstate).instrument);

    /*
     * If we shuffled the plan_node_id values in ps_instrument into sorted
     * order, we could use binary search here.  This might matter someday if
     * we're pushing down sufficiently large plan trees.  For now, do it the
     * slow, dumb way.
     */
    i = 0;
    while i < (*instrumentation).num_plan_nodes {
        if *(&raw mut (*instrumentation).plan_node_id as *mut c_int).offset(i as isize)
            == plan_node_id
        {
            break;
        }
        i += 1;
    }
    if i >= (*instrumentation).num_plan_nodes {
        elog!(ERROR, "plan node %d not found", plan_node_id);
    }

    /*
     * Add our statistics to the per-node, per-worker totals.  It's possible
     * that this could happen more than once if we relaunched workers.
     */
    instrument = GetInstrumentationArray(instrumentation);
    instrument = instrument.offset(i.wrapping_mul((*instrumentation).num_workers) as isize);
    Assert!(IsParallelWorker());
    Assert!(ParallelWorkerNumber < (*instrumentation).num_workers);
    InstrAggNode(
        instrument.offset(ParallelWorkerNumber as isize),
        (*planstate).instrument,
    );

    planstate_tree_walker(
        planstate,
        ExecParallelReportInstrumentation,
        instrumentation,
    )
}

/*
 * Initialize the PlanState and its descendants with the information
 * retrieved from shared memory.  This has to be done once the PlanState
 * is allocated and initialized by executor; that is, after ExecutorStart().
 */
unsafe extern "C" fn ExecParallelInitializeWorker(
    planstate: *mut PlanState,
    pwcxt: *mut ParallelWorkerContext,
) -> bool {
    if planstate.is_null() {
        return false;
    }

    match nodeTag(planstate) {
        T_SeqScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecSeqScanInitializeWorker(planstate as *mut SeqScanState, pwcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecSeqScanInstrumentInitWorker(planstate as *mut SeqScanState, pwcxt);
        }
        T_IndexScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecIndexScanInitializeWorker(planstate as *mut IndexScanState, pwcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIndexScanInstrumentInitWorker(planstate as *mut IndexScanState, pwcxt);
        }
        T_IndexOnlyScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecIndexOnlyScanInitializeWorker(planstate as *mut IndexOnlyScanState, pwcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIndexOnlyScanInstrumentInitWorker(planstate as *mut IndexOnlyScanState, pwcxt);
        }
        T_BitmapIndexScanState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecBitmapIndexScanInitializeWorker(planstate as *mut BitmapIndexScanState, pwcxt);
        }
        T_ForeignScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecForeignScanInitializeWorker(planstate as *mut ForeignScanState, pwcxt);
            }
        }
        T_TidRangeScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecTidRangeScanInitializeWorker(planstate as *mut TidRangeScanState, pwcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecTidRangeScanInstrumentInitWorker(planstate as *mut TidRangeScanState, pwcxt);
        }
        T_AppendState => {
            if (*(*planstate).plan).parallel_aware {
                ExecAppendInitializeWorker(planstate as *mut AppendState, pwcxt);
            }
        }
        T_CustomScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecCustomScanInitializeWorker(planstate as *mut CustomScanState, pwcxt);
            }
        }
        T_BitmapHeapScanState => {
            if (*(*planstate).plan).parallel_aware {
                ExecBitmapHeapInitializeWorker(planstate as *mut BitmapHeapScanState, pwcxt);
            }
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecBitmapHeapInstrumentInitWorker(planstate as *mut BitmapHeapScanState, pwcxt);
        }
        T_HashJoinState => {
            if (*(*planstate).plan).parallel_aware {
                ExecHashJoinInitializeWorker(planstate as *mut HashJoinState, pwcxt);
            }
        }
        T_HashState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecHashInitializeWorker(planstate as *mut HashState, pwcxt);
        }
        T_SortState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecSortInitializeWorker(planstate as *mut SortState, pwcxt);
        }
        T_IncrementalSortState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecIncrementalSortInitializeWorker(planstate as *mut IncrementalSortState, pwcxt);
        }
        T_AggState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecAggInitializeWorker(planstate as *mut AggState, pwcxt);
        }
        T_MemoizeState => {
            /* even when not parallel-aware, for EXPLAIN ANALYZE */
            ExecMemoizeInitializeWorker(planstate as *mut MemoizeState, pwcxt);
        }
        _ => {}
    }

    planstate_tree_walker(planstate, ExecParallelInitializeWorker, pwcxt)
}

/*
 * Main entrypoint for parallel query worker processes.
 *
 * We reach this function from ParallelWorkerMain, so the setup necessary to
 * create a sensible parallel environment has already been done;
 * ParallelWorkerMain worries about stuff like the transaction state, combo
 * CID mappings, and GUC values, so we don't need to deal with any of that
 * here.
 *
 * Our job is to deal with concerns specific to the executor.  The parallel
 * group leader will have stored a serialized PlannedStmt, and it's our job
 * to execute that plan and write the resulting tuples to the appropriate
 * tuple queue.  Various bits of supporting information that we need in order
 * to do this are also stored in the dsm_segment and can be accessed through
 * the shm_toc.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParallelQueryMain(seg: *mut dsm_segment, toc: *mut shm_toc) {
    let fpes: *mut FixedParallelExecutorState;
    let buffer_usage: *mut BufferUsage;
    let wal_usage: *mut WalUsage;
    let receiver: *mut DestReceiver;
    let queryDesc: *mut QueryDesc;
    let instrumentation: *mut SharedExecutorInstrumentation;
    let jit_instrumentation: *mut SharedJitInstrumentation;
    let mut instrument_options: c_int = 0;
    let area_space: *mut c_void;
    let area: *mut dsa_area;
    let mut pwcxt: ParallelWorkerContext = zeroed(); /* uninitialized in the C */

    /* Get fixed-size state. */
    fpes =
        shm_toc_lookup(toc, PARALLEL_KEY_EXECUTOR_FIXED, false) as *mut FixedParallelExecutorState;

    /* Set up DestReceiver, SharedExecutorInstrumentation, and QueryDesc. */
    receiver = ExecParallelGetReceiver(seg, toc);
    instrumentation = shm_toc_lookup(toc, PARALLEL_KEY_INSTRUMENTATION, true)
        as *mut SharedExecutorInstrumentation;
    if !instrumentation.is_null() {
        instrument_options = (*instrumentation).instrument_options;
    }
    jit_instrumentation = shm_toc_lookup(toc, PARALLEL_KEY_JIT_INSTRUMENTATION, true)
        as *mut SharedJitInstrumentation;
    queryDesc = ExecParallelGetQueryDesc(toc, receiver, instrument_options);

    /* Setting debug_query_string for individual workers */
    debug_query_string = (*queryDesc).sourceText;

    /* Report workers' query for monitoring purposes */
    pgstat_report_activity(STATE_RUNNING, debug_query_string);

    /* Attach to the dynamic shared memory area. */
    area_space = shm_toc_lookup(toc, PARALLEL_KEY_DSA, false);
    area = dsa_attach_in_place(area_space, seg);

    /* Start up the executor */
    (*(*queryDesc).plannedstmt).jitFlags = (*fpes).jit_flags;
    ExecutorStart(queryDesc, (*fpes).eflags);

    /* Special executor initialization steps for parallel workers */
    (*(*(*queryDesc).planstate).state).es_query_dsa = area;
    if DsaPointerIsValid((*fpes).param_exec) {
        let paramexec_space: *mut c_char;

        paramexec_space = dsa_get_address(area, (*fpes).param_exec) as *mut c_char;
        RestoreParamExecParams(paramexec_space, (*queryDesc).estate);
    }
    pwcxt.toc = toc;
    pwcxt.seg = seg;
    ExecParallelInitializeWorker((*queryDesc).planstate, &raw mut pwcxt);

    /* Pass down any tuple bound */
    ExecSetTupleBound((*fpes).tuples_needed, (*queryDesc).planstate);

    /*
     * Prepare to track buffer/WAL usage during query execution.
     *
     * We do this after starting up the executor to match what happens in the
     * leader, which also doesn't count buffer accesses and WAL activity that
     * occur during executor startup.
     */
    InstrStartParallelQuery();

    /*
     * Run the plan.  If we specified a tuple bound, be careful not to demand
     * more tuples than that.
     */
    ExecutorRun(
        queryDesc,
        ForwardScanDirection,
        (if (*fpes).tuples_needed < 0 {
            0 as int64
        } else {
            (*fpes).tuples_needed
        }) as uint64,
    );

    /* Shut down the executor */
    ExecutorFinish(queryDesc);

    /* Report buffer/WAL usage during parallel execution. */
    buffer_usage = shm_toc_lookup(toc, PARALLEL_KEY_BUFFER_USAGE, false) as *mut BufferUsage;
    wal_usage = shm_toc_lookup(toc, PARALLEL_KEY_WAL_USAGE, false) as *mut WalUsage;
    InstrEndParallelQuery(
        buffer_usage.offset(ParallelWorkerNumber as isize),
        wal_usage.offset(ParallelWorkerNumber as isize),
    );

    /* Report instrumentation data if any instrumentation options are set. */
    if !instrumentation.is_null() {
        ExecParallelReportInstrumentation((*queryDesc).planstate, instrumentation);
    }

    /* Report JIT instrumentation data if any */
    if !(*(*queryDesc).estate).es_jit.is_null() && !jit_instrumentation.is_null() {
        Assert!(ParallelWorkerNumber < (*jit_instrumentation).num_workers);
        *(&raw mut (*jit_instrumentation).jit_instr as *mut JitInstrumentation)
            .offset(ParallelWorkerNumber as isize) = (*(*(*queryDesc).estate).es_jit).instr;
    }

    /* Must do this after capturing instrumentation. */
    ExecutorEnd(queryDesc);

    /* Cleanup. */
    dsa_detach(area);
    FreeQueryDesc(queryDesc);
    (*receiver).rDestroy.unwrap_unchecked()(receiver);
}
