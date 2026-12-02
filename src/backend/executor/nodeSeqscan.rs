/*-------------------------------------------------------------------------
 *
 * nodeSeqscan.rs
 *	  Support routines for sequential scans of relations.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeSeqscan.rs
 *
 * Ported from nodeSeqscan.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		ExecSeqScan				sequentially scans a relation.
 *		ExecSeqNext				retrieve next tuple in sequential order.
 *		ExecInitSeqScan			creates and initializes a seqscan node.
 *		ExecEndSeqScan			releases any storage allocated.
 *		ExecReScanSeqScan		rescans the relation
 *
 *		ExecSeqScanEstimate		estimates DSM space needed for parallel scan
 *		ExecSeqScanInitializeDSM initialize DSM for parallel scan
 *		ExecSeqScanReInitializeDSM reinitialize DSM for fresh parallel scan
 *		ExecSeqScanInitializeWorker attach to DSM info in parallel worker
 */

use core::ffi::{c_int, c_uint, c_void};
use core::mem::{offset_of, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ExecInitSeqScan(_, _, _));
pg_check_decl!(ExecEndSeqScan(_));
pg_check_decl!(ExecReScanSeqScan(_));
pg_check_decl!(ExecSeqScanEstimate(_, _));
pg_check_decl!(ExecSeqScanInitializeDSM(_, _));
pg_check_decl!(ExecSeqScanReInitializeDSM(_, _));
pg_check_decl!(ExecSeqScanInitializeWorker(_, _));
pg_check_decl!(ExecSeqScanInstrumentEstimate(_, _));
pg_check_decl!(ExecSeqScanInstrumentInitDSM(_, _));
pg_check_decl!(ExecSeqScanInstrumentInitWorker(_, _));
pg_check_decl!(ExecSeqScanRetrieveInstrumentation(_));

/* (ExecScanAccessMtd) SeqNext */
#[inline(always)]
unsafe fn SeqNext_mtd() -> ExecScanAccessMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut SeqScanState) -> *mut TupleTableSlot,
        unsafe extern "C" fn(*mut ScanState) -> *mut TupleTableSlot,
    >(SeqNext))
}

/* (ExecScanRecheckMtd) SeqRecheck */
#[inline(always)]
unsafe fn SeqRecheck_mtd() -> ExecScanRecheckMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut SeqScanState, *mut TupleTableSlot) -> bool,
        unsafe extern "C" fn(*mut ScanState, *mut TupleTableSlot) -> bool,
    >(SeqRecheck))
}

/* ----------------------------------------------------------------
 *						Scan Support
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		SeqNext
 *
 *		This is a workhorse for ExecSeqScan
 * ----------------------------------------------------------------
 */
/* pg_always_inline in the C; the C ABI because its address is passed as an ExecScanAccessMtd */
#[inline(always)]
unsafe extern "C" fn SeqNext(node: *mut SeqScanState) -> *mut TupleTableSlot {
    let mut scandesc: TableScanDesc;
    let estate: *mut EState;
    let direction: ScanDirection;
    let slot: *mut TupleTableSlot;

    /*
     * get information from the estate and scan state
     */
    scandesc = (*node).ss.ss_currentScanDesc;
    estate = (*node).ss.ps.state;
    direction = (*estate).es_direction;
    slot = (*node).ss.ss_ScanTupleSlot;

    if scandesc.is_null() {
        let mut flags: uint32 = SO_NONE as uint32;

        if ScanRelIsReadOnly(&raw mut (*node).ss) {
            flags |= SO_HINT_REL_READ_ONLY as uint32;
        }

        if ((*estate).es_instrument as c_uint & INSTRUMENT_IO) != 0 {
            flags |= SO_SCAN_INSTRUMENT as uint32;
        }

        /*
         * We reach here if the scan is not parallel, or if we're serially
         * executing a scan that was planned to be parallel.
         */
        scandesc = table_beginscan(
            (*node).ss.ss_currentRelation,
            (*estate).es_snapshot,
            0,
            null_mut(),
            flags,
        );
        (*node).ss.ss_currentScanDesc = scandesc;
    }

    /*
     * get the next tuple from the table
     */
    if table_scan_getnextslot(scandesc, direction, slot) {
        return slot;
    }
    null_mut()
}

/*
 * SeqRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
/* pg_always_inline in the C; the C ABI because its address is passed as an ExecScanRecheckMtd */
#[inline(always)]
#[allow(unused_variables)]
unsafe extern "C" fn SeqRecheck(node: *mut SeqScanState, slot: *mut TupleTableSlot) -> bool {
    /*
     * Note that unlike IndexScan, SeqScan never use keys in heap_beginscan
     * (and this is very bad) - so, here we do not check are keys ok or not.
     */
    true
}

/* ----------------------------------------------------------------
 *		ExecSeqScan(node)
 *
 *		Scans the relation sequentially and returns the next qualifying
 *		tuple. This variant is used when there is no es_epq_active, no qual
 *		and no projection.  Passing const-NULLs for these to ExecScanExtended
 *		allows the compiler to eliminate the additional code that would
 *		ordinarily be required for the evaluation of these.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecSeqScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut SeqScanState = castNode::<SeqScanState, _>(T_SeqScanState, pstate);

    Assert!((*(*pstate).state).es_epq_active.is_null());
    Assert!((*pstate).qual.is_null());
    Assert!((*pstate).ps_ProjInfo.is_null());

    ExecScanExtended(
        &raw mut (*node).ss,
        SeqNext_mtd(),
        SeqRecheck_mtd(),
        null_mut(),
        null_mut(),
        null_mut(),
    )
}

/*
 * Variant of ExecSeqScan() but when qual evaluation is required.
 */
unsafe extern "C" fn ExecSeqScanWithQual(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut SeqScanState = castNode::<SeqScanState, _>(T_SeqScanState, pstate);

    /*
     * Use pg_assume() for != NULL tests to make the compiler realize no
     * runtime check for the field is needed in ExecScanExtended().
     */
    Assert!((*(*pstate).state).es_epq_active.is_null());
    pg_assume!(!(*pstate).qual.is_null());
    Assert!((*pstate).ps_ProjInfo.is_null());

    ExecScanExtended(
        &raw mut (*node).ss,
        SeqNext_mtd(),
        SeqRecheck_mtd(),
        null_mut(),
        (*pstate).qual,
        null_mut(),
    )
}

/*
 * Variant of ExecSeqScan() but when projection is required.
 */
unsafe extern "C" fn ExecSeqScanWithProject(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut SeqScanState = castNode::<SeqScanState, _>(T_SeqScanState, pstate);

    Assert!((*(*pstate).state).es_epq_active.is_null());
    Assert!((*pstate).qual.is_null());
    pg_assume!(!(*pstate).ps_ProjInfo.is_null());

    ExecScanExtended(
        &raw mut (*node).ss,
        SeqNext_mtd(),
        SeqRecheck_mtd(),
        null_mut(),
        null_mut(),
        (*pstate).ps_ProjInfo,
    )
}

/*
 * Variant of ExecSeqScan() but when qual evaluation and projection are
 * required.
 */
unsafe extern "C" fn ExecSeqScanWithQualProject(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut SeqScanState = castNode::<SeqScanState, _>(T_SeqScanState, pstate);

    Assert!((*(*pstate).state).es_epq_active.is_null());
    pg_assume!(!(*pstate).qual.is_null());
    pg_assume!(!(*pstate).ps_ProjInfo.is_null());

    ExecScanExtended(
        &raw mut (*node).ss,
        SeqNext_mtd(),
        SeqRecheck_mtd(),
        null_mut(),
        (*pstate).qual,
        (*pstate).ps_ProjInfo,
    )
}

/*
 * Variant of ExecSeqScan for when EPQ evaluation is required.  We don't
 * bother adding variants of this for with/without qual and projection as
 * EPQ doesn't seem as exciting a case to optimize for.
 */
unsafe extern "C" fn ExecSeqScanEPQ(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut SeqScanState = castNode::<SeqScanState, _>(T_SeqScanState, pstate);

    ExecScan(&raw mut (*node).ss, SeqNext_mtd(), SeqRecheck_mtd())
}

/* ----------------------------------------------------------------
 *		ExecInitSeqScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitSeqScan(
    node: *mut SeqScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut SeqScanState {
    let scanstate: *mut SeqScanState;

    /*
     * Once upon a time it was possible to have an outerPlan of a SeqScan, but
     * not any more.
     */
    Assert!(outerPlan(node).is_null());
    Assert!(innerPlan(node).is_null());

    /*
     * create state structure
     */
    scanstate = makeNode::<SeqScanState>(T_SeqScanState);
    (*scanstate).ss.ps.plan = node as *mut Plan;
    (*scanstate).ss.ps.state = estate;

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

    /* and create slot with the appropriate rowtype */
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

    /*
     * When EvalPlanQual() is not in use, assign ExecProcNode for this node
     * based on the presence of qual and projection. Each ExecSeqScan*()
     * variant is optimized for the specific combination of these conditions.
     */
    if !(*(*scanstate).ss.ps.state).es_epq_active.is_null() {
        (*scanstate).ss.ps.ExecProcNode = Some(ExecSeqScanEPQ);
    } else if (*scanstate).ss.ps.qual.is_null() {
        if (*scanstate).ss.ps.ps_ProjInfo.is_null() {
            (*scanstate).ss.ps.ExecProcNode = Some(ExecSeqScan);
        } else {
            (*scanstate).ss.ps.ExecProcNode = Some(ExecSeqScanWithProject);
        }
    } else {
        if (*scanstate).ss.ps.ps_ProjInfo.is_null() {
            (*scanstate).ss.ps.ExecProcNode = Some(ExecSeqScanWithQual);
        } else {
            (*scanstate).ss.ps.ExecProcNode = Some(ExecSeqScanWithQualProject);
        }
    }

    scanstate
}

/* ----------------------------------------------------------------
 *		ExecEndSeqScan
 *
 *		frees any storage allocated through C routines.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndSeqScan(node: *mut SeqScanState) {
    let scanDesc: TableScanDesc;

    /*
     * get information from node
     */
    scanDesc = (*node).ss.ss_currentScanDesc;

    /*
     * Collect I/O stats for this process into shared instrumentation.
     */
    if !(*node).sinstrument.is_null() && IsParallelWorker() {
        let si: *mut SeqScanInstrumentation;

        Assert!(ParallelWorkerNumber < (*(*node).sinstrument).num_workers);
        /* &node->sinstrument->sinstrument[ParallelWorkerNumber], through the flexible array member */
        si = (&raw mut (*(*node).sinstrument).sinstrument)
            .cast::<SeqScanInstrumentation>()
            .offset(ParallelWorkerNumber as isize);

        if !scanDesc.is_null() && !(*scanDesc).rs_instrument.is_null() {
            AccumulateIOStats(
                &raw mut (*si).stats.io,
                &raw mut (*(*scanDesc).rs_instrument).io,
            );
        }
    }

    /*
     * close heap scan
     */
    if !scanDesc.is_null() {
        table_endscan(scanDesc);
    }
}

/* ----------------------------------------------------------------
 *						Join Support
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		ExecReScanSeqScan
 *
 *		Rescans the relation.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanSeqScan(node: *mut SeqScanState) {
    let scan: TableScanDesc;

    scan = (*node).ss.ss_currentScanDesc;

    if !scan.is_null() {
        table_rescan(
            scan,       /* scan desc */
            null_mut(), /* new scan keys */
        );
    }

    ExecScanReScan(node as *mut ScanState);
}

/* ----------------------------------------------------------------
 *						Parallel Scan Support
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		ExecSeqScanEstimate
 *
 *		Compute the amount of space we'll need in the parallel
 *		query DSM, and inform pcxt->estimator about our needs.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSeqScanEstimate(node: *mut SeqScanState, pcxt: *mut ParallelContext) {
    let estate: *mut EState = (*node).ss.ps.state;

    (*node).pscan_len =
        table_parallelscan_estimate((*node).ss.ss_currentRelation, (*estate).es_snapshot);
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, (*node).pscan_len);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/* ----------------------------------------------------------------
 *		ExecSeqScanInitializeDSM
 *
 *		Set up a parallel heap scan descriptor.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSeqScanInitializeDSM(
    node: *mut SeqScanState,
    pcxt: *mut ParallelContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;
    let pscan: ParallelTableScanDesc;
    let mut flags: uint32 = SO_NONE as uint32;

    if ScanRelIsReadOnly(&raw mut (*node).ss) {
        flags |= SO_HINT_REL_READ_ONLY as uint32;
    }

    if ((*estate).es_instrument as c_uint & INSTRUMENT_IO) != 0 {
        flags |= SO_SCAN_INSTRUMENT as uint32;
    }

    pscan = shm_toc_allocate((*pcxt).toc, (*node).pscan_len) as ParallelTableScanDesc;
    table_parallelscan_initialize((*node).ss.ss_currentRelation, pscan, (*estate).es_snapshot);
    shm_toc_insert(
        (*pcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        pscan as *mut c_void,
    );

    (*node).ss.ss_currentScanDesc =
        table_beginscan_parallel((*node).ss.ss_currentRelation, pscan, flags);
}

/* ----------------------------------------------------------------
 *		ExecSeqScanReInitializeDSM
 *
 *		Reset shared state before beginning a fresh scan.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn ExecSeqScanReInitializeDSM(
    node: *mut SeqScanState,
    pcxt: *mut ParallelContext,
) {
    let pscan: ParallelTableScanDesc;

    pscan = (*(*node).ss.ss_currentScanDesc).rs_parallel;
    table_parallelscan_reinitialize((*node).ss.ss_currentRelation, pscan);
}

/* ----------------------------------------------------------------
 *		ExecSeqScanInitializeWorker
 *
 *		Copy relevant information from TOC into planstate.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSeqScanInitializeWorker(
    node: *mut SeqScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    let pscan: ParallelTableScanDesc;
    let mut flags: uint32 = SO_NONE as uint32;

    if ScanRelIsReadOnly(&raw mut (*node).ss) {
        flags |= SO_HINT_REL_READ_ONLY as uint32;
    }

    if ((*(*node).ss.ps.state).es_instrument as c_uint & INSTRUMENT_IO) != 0 {
        flags |= SO_SCAN_INSTRUMENT as uint32;
    }

    pscan = shm_toc_lookup(
        (*pwcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        false,
    ) as ParallelTableScanDesc;
    (*node).ss.ss_currentScanDesc =
        table_beginscan_parallel((*node).ss.ss_currentRelation, pscan, flags);
}

/*
 * Compute the amount of space we'll need for the shared instrumentation and
 * inform pcxt->estimator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSeqScanInstrumentEstimate(
    node: *mut SeqScanState,
    pcxt: *mut ParallelContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;
    let size: Size;

    if ((*estate).es_instrument as c_uint & INSTRUMENT_IO) == 0 || (*pcxt).nworkers == 0 {
        return;
    }

    size = add_size(
        offset_of!(SharedSeqScanInstrumentation, sinstrument),
        mul_size(
            (*pcxt).nworkers as Size,
            size_of::<SeqScanInstrumentation>(),
        ),
    );

    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/*
 * Set up parallel sequential scan instrumentation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSeqScanInstrumentInitDSM(
    node: *mut SeqScanState,
    pcxt: *mut ParallelContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;
    let sinstrument: *mut SharedSeqScanInstrumentation;
    let size: Size;

    if ((*estate).es_instrument as c_uint & INSTRUMENT_IO) == 0 || (*pcxt).nworkers == 0 {
        return;
    }

    size = add_size(
        offset_of!(SharedSeqScanInstrumentation, sinstrument),
        mul_size(
            (*pcxt).nworkers as Size,
            size_of::<SeqScanInstrumentation>(),
        ),
    );
    sinstrument = shm_toc_allocate((*pcxt).toc, size) as *mut SharedSeqScanInstrumentation;
    memset(sinstrument as *mut c_void, 0, size);
    (*sinstrument).num_workers = (*pcxt).nworkers;
    shm_toc_insert(
        (*pcxt).toc,
        ((*(*node).ss.ps.plan).plan_node_id as uint64)
            .wrapping_add(PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET),
        sinstrument as *mut c_void,
    );
    (*node).sinstrument = sinstrument;
}

/*
 * Look up and save the location of the shared instrumentation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSeqScanInstrumentInitWorker(
    node: *mut SeqScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;

    if ((*estate).es_instrument as c_uint & INSTRUMENT_IO) == 0 {
        return;
    }

    (*node).sinstrument = shm_toc_lookup(
        (*pwcxt).toc,
        ((*(*node).ss.ps.plan).plan_node_id as uint64)
            .wrapping_add(PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET),
        false,
    ) as *mut SharedSeqScanInstrumentation;
}

/*
 * Transfer sequential scan instrumentation from DSM to private memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSeqScanRetrieveInstrumentation(node: *mut SeqScanState) {
    let sinstrument: *mut SharedSeqScanInstrumentation = (*node).sinstrument;
    let size: Size;

    if sinstrument.is_null() {
        return;
    }

    size = offset_of!(SharedSeqScanInstrumentation, sinstrument).wrapping_add(
        ((*sinstrument).num_workers as Size).wrapping_mul(size_of::<SeqScanInstrumentation>()),
    );

    (*node).sinstrument = palloc(size) as *mut SharedSeqScanInstrumentation;
    memcpy(
        (*node).sinstrument as *mut c_void,
        sinstrument as *const c_void,
        size,
    );
}
