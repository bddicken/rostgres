/*-------------------------------------------------------------------------
 *
 * nodeSamplescan.rs
 *	  Support routines for sample scans of relations (table sampling).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeSamplescan.rs
 *
 * Ported from nodeSamplescan.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_int, c_void};
use core::mem::transmute;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ExecInitSampleScan(_, _, _));
pg_check_decl!(ExecEndSampleScan(_));
pg_check_decl!(ExecReScanSampleScan(_));

/* ----------------------------------------------------------------
 *						Scan Support
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		SampleNext
 *
 *		This is a workhorse for ExecSampleScan
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn SampleNext(node: *mut SampleScanState) -> *mut TupleTableSlot {
    /*
     * if this is first call within a scan, initialize
     */
    if !(*node).begun {
        tablesample_init(node);
    }

    /*
     * get the next tuple, and store it in our result slot
     */
    tablesample_getnext(node)
}

/*
 * SampleRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
#[allow(unused_variables)]
unsafe extern "C" fn SampleRecheck(node: *mut SampleScanState, slot: *mut TupleTableSlot) -> bool {
    /*
     * No need to recheck for SampleScan, since like SeqScan we don't pass any
     * checkable keys to heap_beginscan.
     */
    true
}

/* ----------------------------------------------------------------
 *		ExecSampleScan(node)
 *
 *		Scans the relation using the sampling method and returns
 *		the next qualifying tuple.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecSampleScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut SampleScanState = castNode::<SampleScanState, _>(T_SampleScanState, pstate);

    ExecScan(
        &raw mut (*node).ss,
        /* (ExecScanAccessMtd) SampleNext */
        Some(transmute::<
            unsafe extern "C" fn(*mut SampleScanState) -> *mut TupleTableSlot,
            unsafe extern "C" fn(*mut ScanState) -> *mut TupleTableSlot,
        >(SampleNext)),
        /* (ExecScanRecheckMtd) SampleRecheck */
        Some(transmute::<
            unsafe extern "C" fn(*mut SampleScanState, *mut TupleTableSlot) -> bool,
            unsafe extern "C" fn(*mut ScanState, *mut TupleTableSlot) -> bool,
        >(SampleRecheck)),
    )
}

/* ----------------------------------------------------------------
 *		ExecInitSampleScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitSampleScan(
    node: *mut SampleScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut SampleScanState {
    let scanstate: *mut SampleScanState;
    let tsc: *mut TableSampleClause = (*node).tablesample;
    let tsm: *mut TsmRoutine;

    Assert!(outerPlan(node).is_null());
    Assert!(innerPlan(node).is_null());

    /*
     * create state structure
     */
    scanstate = makeNode::<SampleScanState>(T_SampleScanState);
    (*scanstate).ss.ps.plan = node as *mut Plan;
    (*scanstate).ss.ps.state = estate;
    (*scanstate).ss.ps.ExecProcNode = Some(ExecSampleScan);

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*scanstate).ss.ps);

    /*
     * open the scan relation
     */
    (*scanstate).ss.ss_currentRelation =
        ExecOpenScanRelation(estate, (*node).scan.scanrelid, eflags);

    /* we won't set up the HeapScanDesc till later */
    (*scanstate).ss.ss_currentScanDesc = null_mut();

    /* and create slot with appropriate rowtype */
    ExecInitScanTupleSlot(
        estate,
        &raw mut (*scanstate).ss,
        RelationGetDescr((*scanstate).ss.ss_currentRelation),
        table_slot_callbacks((*scanstate).ss.ss_currentRelation),
        TTS_FLAG_OBEYS_NOT_NULL_CONSTRAINTS as uint16,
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

    (*scanstate).args = ExecInitExprList((*tsc).args, scanstate as *mut PlanState);
    (*scanstate).repeatable = ExecInitExpr((*tsc).repeatable, scanstate as *mut PlanState);

    /*
     * If we don't have a REPEATABLE clause, select a random seed.  We want to
     * do this just once, since the seed shouldn't change over rescans.
     */
    if (*tsc).repeatable.is_null() {
        (*scanstate).seed = pg_prng_uint32(&raw mut pg_global_prng_state);
    }

    /*
     * Finally, initialize the TABLESAMPLE method handler.
     */
    tsm = GetTsmRoutine((*tsc).tsmhandler);
    (*scanstate).tsmroutine = tsm;
    (*scanstate).tsm_state = null_mut();

    if (*tsm).InitSampleScan.is_some() {
        (*tsm).InitSampleScan.unwrap_unchecked()(scanstate, eflags);
    }

    /* We'll do BeginSampleScan later; we can't evaluate params yet */
    (*scanstate).begun = false;

    scanstate
}

/* ----------------------------------------------------------------
 *		ExecEndSampleScan
 *
 *		frees any storage allocated through C routines.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndSampleScan(node: *mut SampleScanState) {
    /*
     * Tell sampling function that we finished the scan.
     */
    if (*(*node).tsmroutine).EndSampleScan.is_some() {
        (*(*node).tsmroutine).EndSampleScan.unwrap_unchecked()(node);
    }

    /*
     * close heap scan
     */
    if !(*node).ss.ss_currentScanDesc.is_null() {
        table_endscan((*node).ss.ss_currentScanDesc);
    }
}

/* ----------------------------------------------------------------
 *		ExecReScanSampleScan
 *
 *		Rescans the relation.
 *
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanSampleScan(node: *mut SampleScanState) {
    /* Remember we need to do BeginSampleScan again (if we did it at all) */
    (*node).begun = false;
    (*node).done = false;
    (*node).haveblock = false;
    (*node).donetuples = 0;

    ExecScanReScan(&raw mut (*node).ss);
}

/*
 * Initialize the TABLESAMPLE method: evaluate params and call BeginSampleScan.
 */
unsafe fn tablesample_init(scanstate: *mut SampleScanState) {
    pg_func!(tablesample_init);
    let tsm: *mut TsmRoutine = (*scanstate).tsmroutine;
    let econtext: *mut ExprContext = (*scanstate).ss.ps.ps_ExprContext;
    let params: *mut Datum;
    let datum: Datum;
    let mut isnull: bool = false; /* uninitialized in the C */
    let seed: uint32;
    let allow_sync: bool;
    let mut i: c_int;
    let mut arg: *mut ListCell;

    (*scanstate).donetuples = 0;
    params = palloc_array::<Datum>(list_length((*scanstate).args) as Size);

    i = 0;
    foreach!(arg, (*scanstate).args, {
        let argstate: *mut ExprState = *lfirst(arg) as *mut ExprState;

        *params.offset(i as isize) = ExecEvalExprSwitchContext(argstate, econtext, &raw mut isnull);
        if isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLESAMPLE_ARGUMENT),
                errmsg!("TABLESAMPLE parameter cannot be null")
            );
        }
        i += 1;
    });

    if !(*scanstate).repeatable.is_null() {
        datum = ExecEvalExprSwitchContext((*scanstate).repeatable, econtext, &raw mut isnull);
        if isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLESAMPLE_REPEAT),
                errmsg!("TABLESAMPLE REPEATABLE parameter cannot be null")
            );
        }

        /*
         * The REPEATABLE parameter has been coerced to float8 by the parser.
         * The reason for using float8 at the SQL level is that it will
         * produce unsurprising results both for users used to databases that
         * accept only integers in the REPEATABLE clause and for those who
         * might expect that REPEATABLE works like setseed() (a float in the
         * range from -1 to 1).
         *
         * We use hashfloat8() to convert the supplied value into a suitable
         * seed.  For regression-testing purposes, that has the convenient
         * property that REPEATABLE(0) gives a machine-independent result.
         */
        seed = DatumGetUInt32(DirectFunctionCall1(hashfloat8, datum));
    } else {
        /* Use the seed selected by ExecInitSampleScan */
        seed = (*scanstate).seed;
    }

    /* Set default values for params that BeginSampleScan can adjust */
    (*scanstate).use_bulkread = true;
    (*scanstate).use_pagemode = true;

    /* Let tablesample method do its thing */
    (*tsm).BeginSampleScan.unwrap_unchecked()(
        scanstate,
        params,
        list_length((*scanstate).args),
        seed,
    );

    /* We'll use syncscan if there's no NextSampleBlock function */
    allow_sync = (*tsm).NextSampleBlock.is_none();

    /* Now we can create or reset the HeapScanDesc */
    if (*scanstate).ss.ss_currentScanDesc.is_null() {
        (*scanstate).ss.ss_currentScanDesc = table_beginscan_sampling(
            (*scanstate).ss.ss_currentRelation,
            (*(*scanstate).ss.ps.state).es_snapshot,
            0,
            null_mut(),
            (*scanstate).use_bulkread,
            allow_sync,
            (*scanstate).use_pagemode,
            (if ScanRelIsReadOnly(&raw mut (*scanstate).ss) {
                SO_HINT_REL_READ_ONLY
            } else {
                SO_NONE
            }) as uint32,
        );
    } else {
        table_rescan_set_params(
            (*scanstate).ss.ss_currentScanDesc,
            null_mut(),
            (*scanstate).use_bulkread,
            allow_sync,
            (*scanstate).use_pagemode,
        );
    }

    pfree(params as *mut c_void);

    /* And we're initialized. */
    (*scanstate).begun = true;
}

/*
 * Get next tuple from TABLESAMPLE method.
 */
unsafe fn tablesample_getnext(scanstate: *mut SampleScanState) -> *mut TupleTableSlot {
    let scan: TableScanDesc = (*scanstate).ss.ss_currentScanDesc;
    let slot: *mut TupleTableSlot = (*scanstate).ss.ss_ScanTupleSlot;

    ExecClearTuple(slot);

    if (*scanstate).done {
        return null_mut();
    }

    loop {
        if !(*scanstate).haveblock {
            if !table_scan_sample_next_block(scan, scanstate) {
                (*scanstate).haveblock = false;
                (*scanstate).done = true;

                /* exhausted relation */
                return null_mut();
            }

            (*scanstate).haveblock = true;
        }

        if !table_scan_sample_next_tuple(scan, scanstate, slot) {
            /*
             * If we get here, it means we've exhausted the items on this page
             * and it's time to move to the next.
             */
            (*scanstate).haveblock = false;
            continue;
        }

        /* Found visible tuple, return it. */
        break;
    }

    (*scanstate).donetuples += 1;

    slot
}
