/*-------------------------------------------------------------------------
 *
 * nodeBitmapHeapscan.rs
 *	  Routines to support bitmapped scans of relations
 *
 * NOTE: it is critical that this plan type only be used with MVCC-compliant
 * snapshots (ie, regular snapshots, not SnapshotAny or one of the other
 * special snapshots).  The reason is that since index and heap scans are
 * decoupled, there can be no assurance that the index tuple prompting a
 * visit to a particular heap TID still exists when the visit is made.
 * Therefore the tuple might not exist anymore either (which is OK because
 * heap_fetch will cope) --- but worse, the tuple slot could have been
 * re-used for a newer tuple.  With an MVCC snapshot the newer tuple is
 * certain to fail the time qual and so it will not be mistakenly returned,
 * but with anything else we might return a tuple that doesn't meet the
 * required index qual conditions.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeBitmapHeapscan.rs
 *
 * Ported from nodeBitmapHeapscan.c.
 *
 * Port notes.
 *
 * execnodes.h declares ParallelBitmapHeapState only as a struct tag (opaque
 * in the bindings, pg_sys::ParallelBitmapHeapState); the struct is defined
 * below and shadows the opaque one.  BitmapHeapScanState.pstate holds the
 * bindings' type, converted where it is read or written.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		ExecBitmapHeapScan			scans a relation using bitmap info
 *		ExecBitmapHeapNext			workhorse for above
 *		ExecInitBitmapHeapScan		creates and initializes state info.
 *		ExecReScanBitmapHeapScan	prepares to rescan the plan.
 *		ExecEndBitmapHeapScan		releases all storage.
 */
#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

use core::ffi::*;
use core::mem::{offset_of, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ExecReScanBitmapHeapScan(_));
pg_check_decl!(ExecEndBitmapHeapScan(_));
pg_check_decl!(ExecInitBitmapHeapScan(_, _, _));
pg_check_decl!(ExecBitmapHeapEstimate(_, _));
pg_check_decl!(ExecBitmapHeapInitializeDSM(_, _));
pg_check_decl!(ExecBitmapHeapReInitializeDSM(_, _));
pg_check_decl!(ExecBitmapHeapInitializeWorker(_, _));
pg_check_decl!(ExecBitmapHeapInstrumentEstimate(_, _));
pg_check_decl!(ExecBitmapHeapInstrumentInitDSM(_, _));
pg_check_decl!(ExecBitmapHeapInstrumentInitWorker(_, _));
pg_check_decl!(ExecBitmapHeapRetrieveInstrumentation(_));

/* ----------------
 *	 SharedBitmapState information
 *
 *		BM_INITIAL		TIDBitmap creation is not yet started, so first worker
 *						to see this state will set the state to BM_INPROGRESS
 *						and that process will be responsible for creating
 *						TIDBitmap.
 *		BM_INPROGRESS	TIDBitmap creation is in progress; workers need to
 *						sleep until it's finished.
 *		BM_FINISHED		TIDBitmap creation is done, so now all workers can
 *						proceed to iterate over TIDBitmap.
 * ----------------
 */
/* typedef enum { ... } SharedBitmapState; the C's enum type is unsigned int */
type SharedBitmapState = c_uint;
const BM_INITIAL: SharedBitmapState = 0;
const BM_INPROGRESS: SharedBitmapState = 1;
const BM_FINISHED: SharedBitmapState = 2;

/* ----------------
 *	 ParallelBitmapHeapState information
 *		tbmiterator				iterator for scanning current pages
 *		mutex					mutual exclusion for state
 *		state					current state of the TIDBitmap
 *		cv						conditional wait variable
 * ----------------
 */
#[repr(C)]
struct ParallelBitmapHeapState {
    tbmiterator: dsa_pointer,
    mutex: slock_t,
    state: SharedBitmapState,
    cv: ConditionVariable,
}

/*
 * Layout of the C's struct, from a C program built against 19.0's headers
 * (macOS, arm64, where slock_t is an int).  Where slock_t is an unsigned
 * char (x86-64) the padding after it, and after the one in
 * ConditionVariable, gives the same offsets and size.
 */
const _: () = {
    assert!(size_of::<ParallelBitmapHeapState>() == 32);
    assert!(offset_of!(ParallelBitmapHeapState, tbmiterator) == 0);
    assert!(offset_of!(ParallelBitmapHeapState, mutex) == 8);
    assert!(offset_of!(ParallelBitmapHeapState, state) == 12);
    assert!(offset_of!(ParallelBitmapHeapState, cv) == 16);
};

/*
 * Do the underlying index scan, build the bitmap, set up the parallel state
 * needed for parallel workers to iterate through the bitmap, and set up the
 * underlying table scan descriptor.
 *
 * The C's zero initializer of tbmiterator is kept, though it is always
 * replaced before it is read, hence the allow.
 */
#[allow(unused_assignments)]
unsafe fn BitmapTableScanSetup(node: *mut BitmapHeapScanState) {
    pg_func!(BitmapTableScanSetup);
    let mut tbmiterator: TBMIterator = core::mem::zeroed(); /* = {0} */
    let pstate: *mut ParallelBitmapHeapState = (*node).pstate.cast::<ParallelBitmapHeapState>();
    let dsa: *mut dsa_area = (*(*node).ss.ps.state).es_query_dsa;

    if pstate.is_null() {
        (*node).tbm = MultiExecProcNode(outerPlanState(node)) as *mut TIDBitmap;

        if (*node).tbm.is_null() || !IsA((*node).tbm, T_TIDBitmap) {
            elog!(ERROR, "unrecognized result from subplan");
        }
    } else if BitmapShouldInitializeSharedState(pstate) {
        /*
         * The leader will immediately come out of the function, but others
         * will be blocked until leader populates the TBM and wakes them up.
         */
        (*node).tbm = MultiExecProcNode(outerPlanState(node)) as *mut TIDBitmap;
        if (*node).tbm.is_null() || !IsA((*node).tbm, T_TIDBitmap) {
            elog!(ERROR, "unrecognized result from subplan");
        }

        /*
         * Prepare to iterate over the TBM. This will return the dsa_pointer
         * of the iterator state which will be used by multiple processes to
         * iterate jointly.
         */
        (*pstate).tbmiterator = tbm_prepare_shared_iterate((*node).tbm);

        /* We have initialized the shared state so wake up others. */
        BitmapDoneInitializingSharedState(pstate);
    }

    tbmiterator = tbm_begin_iterate(
        (*node).tbm,
        dsa,
        if !pstate.is_null() {
            (*pstate).tbmiterator
        } else {
            InvalidDsaPointer
        },
    );

    /*
     * If this is the first scan of the underlying table, create the table
     * scan descriptor and begin the scan.
     */
    if (*node).ss.ss_currentScanDesc.is_null() {
        let mut flags: uint32 = SO_NONE as uint32;

        if ScanRelIsReadOnly(&raw mut (*node).ss) {
            flags |= SO_HINT_REL_READ_ONLY as uint32;
        }

        if ((*(*node).ss.ps.state).es_instrument & INSTRUMENT_IO as c_int) != 0 {
            flags |= SO_SCAN_INSTRUMENT as uint32;
        }

        (*node).ss.ss_currentScanDesc = table_beginscan_bm(
            (*node).ss.ss_currentRelation,
            (*(*node).ss.ps.state).es_snapshot,
            0,
            null_mut(),
            flags,
        );
    }

    (*(*node).ss.ss_currentScanDesc).st.rs_tbmiterator = tbmiterator;
    (*node).initialized = true;
}

/* ----------------------------------------------------------------
 *		BitmapHeapNext
 *
 *		Retrieve next tuple from the BitmapHeapScan node's currentRelation
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn BitmapHeapNext(node: *mut BitmapHeapScanState) -> *mut TupleTableSlot {
    let econtext: *mut ExprContext = (*node).ss.ps.ps_ExprContext;
    let slot: *mut TupleTableSlot = (*node).ss.ss_ScanTupleSlot;

    /*
     * If we haven't yet performed the underlying index scan, do it, and begin
     * the iteration over the bitmap.
     */
    if !(*node).initialized {
        BitmapTableScanSetup(node);
    }

    while table_scan_bitmap_next_tuple(
        (*node).ss.ss_currentScanDesc,
        slot,
        &raw mut (*node).recheck,
        &raw mut (*node).stats.lossy_pages,
        &raw mut (*node).stats.exact_pages,
    ) {
        /*
         * Continuing in previously obtained page.
         */
        CHECK_FOR_INTERRUPTS();

        /*
         * If we are using lossy info, we have to recheck the qual conditions
         * at every tuple.
         */
        if (*node).recheck {
            (*econtext).ecxt_scantuple = slot;
            if !ExecQualAndReset((*node).bitmapqualorig, econtext) {
                /* Fails recheck, so drop it and loop back for another */
                InstrCountFiltered2(node, 1.0);
                ExecClearTuple(slot);
                continue;
            }
        }

        /* OK to return this tuple */
        return slot;
    }

    /*
     * if we get here it means we are at the end of the scan..
     */
    ExecClearTuple(slot)
}

/*
 *	BitmapDoneInitializingSharedState - Shared state is initialized
 *
 *	By this time the leader has already populated the TBM and initialized the
 *	shared state so wake up other processes.
 */
#[inline(always)]
unsafe fn BitmapDoneInitializingSharedState(pstate: *mut ParallelBitmapHeapState) {
    SpinLockAcquire(&raw mut (*pstate).mutex);
    (*pstate).state = BM_FINISHED;
    SpinLockRelease(&raw mut (*pstate).mutex);
    ConditionVariableBroadcast(&raw mut (*pstate).cv);
}

/*
 * BitmapHeapRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
unsafe extern "C" fn BitmapHeapRecheck(
    node: *mut BitmapHeapScanState,
    slot: *mut TupleTableSlot,
) -> bool {
    let econtext: *mut ExprContext;

    /*
     * extract necessary information from index scan node
     */
    econtext = (*node).ss.ps.ps_ExprContext;

    /* Does the tuple meet the original qual conditions? */
    (*econtext).ecxt_scantuple = slot;
    ExecQualAndReset((*node).bitmapqualorig, econtext)
}

/* ----------------------------------------------------------------
 *		ExecBitmapHeapScan(node)
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecBitmapHeapScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut BitmapHeapScanState =
        castNode::<BitmapHeapScanState, PlanState>(T_BitmapHeapScanState, pstate);

    ExecScan(
        &raw mut (*node).ss,
        /* (ExecScanAccessMtd) BitmapHeapNext */
        Some(transmute::<
            unsafe extern "C" fn(*mut BitmapHeapScanState) -> *mut TupleTableSlot,
            unsafe extern "C" fn(*mut ScanState) -> *mut TupleTableSlot,
        >(BitmapHeapNext)),
        /* (ExecScanRecheckMtd) BitmapHeapRecheck */
        Some(transmute::<
            unsafe extern "C" fn(*mut BitmapHeapScanState, *mut TupleTableSlot) -> bool,
            unsafe extern "C" fn(*mut ScanState, *mut TupleTableSlot) -> bool,
        >(BitmapHeapRecheck)),
    )
}

/* ----------------------------------------------------------------
 *		ExecReScanBitmapHeapScan(node)
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanBitmapHeapScan(node: *mut BitmapHeapScanState) {
    let outerPlan: *mut PlanState = outerPlanState(node);

    let scan: TableScanDesc = (*node).ss.ss_currentScanDesc;

    if !scan.is_null() {
        /*
         * End iteration on iterators saved in scan descriptor if they have
         * not already been cleaned up.
         */
        if !tbm_exhausted(&raw mut (*scan).st.rs_tbmiterator) {
            tbm_end_iterate(&raw mut (*scan).st.rs_tbmiterator);
        }

        /* rescan to release any page pin */
        table_rescan((*node).ss.ss_currentScanDesc, null_mut());
    }

    /* release bitmaps and buffers if any */
    if !(*node).tbm.is_null() {
        tbm_free((*node).tbm);
    }
    (*node).tbm = null_mut();
    (*node).initialized = false;
    (*node).recheck = true;

    ExecScanReScan(&raw mut (*node).ss);

    /*
     * if chgParam of subnode is not null then plan will be re-scanned by
     * first ExecProcNode.
     */
    if (*outerPlan).chgParam.is_null() {
        ExecReScan(outerPlan);
    }
}

/* ----------------------------------------------------------------
 *		ExecEndBitmapHeapScan
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndBitmapHeapScan(node: *mut BitmapHeapScanState) {
    let scanDesc: TableScanDesc;

    /*
     * When ending a parallel worker, copy the statistics gathered by the
     * worker back into shared memory so that it can be picked up by the main
     * process to report in EXPLAIN ANALYZE.
     */
    if !(*node).sinstrument.is_null() && IsParallelWorker() {
        let si: *mut BitmapHeapScanInstrumentation;

        Assert!(ParallelWorkerNumber < (*(*node).sinstrument).num_workers);
        si = (&raw mut (*(*node).sinstrument).sinstrument)
            .cast::<BitmapHeapScanInstrumentation>()
            .offset(ParallelWorkerNumber as isize);

        /*
         * Here we accumulate the stats rather than performing memcpy on
         * node->stats into si.  When a Gather/GatherMerge node finishes it
         * will perform planner shutdown on the workers.  On rescan it will
         * spin up new workers which will have a new BitmapHeapScanState and
         * zeroed stats.
         */
        (*si).exact_pages = (*si).exact_pages.wrapping_add((*node).stats.exact_pages);
        (*si).lossy_pages = (*si).lossy_pages.wrapping_add((*node).stats.lossy_pages);

        /* collect I/O instrumentation for this process */
        if !(*node).ss.ss_currentScanDesc.is_null()
            && !(*(*node).ss.ss_currentScanDesc).rs_instrument.is_null()
        {
            AccumulateIOStats(
                &raw mut (*si).stats.io,
                &raw mut (*(*(*node).ss.ss_currentScanDesc).rs_instrument).io,
            );
        }
    }

    /*
     * extract information from the node
     */
    scanDesc = (*node).ss.ss_currentScanDesc;

    /*
     * close down subplans
     */
    ExecEndNode(outerPlanState(node));

    if !scanDesc.is_null() {
        /*
         * End iteration on iterators saved in scan descriptor if they have
         * not already been cleaned up.
         */
        if !tbm_exhausted(&raw mut (*scanDesc).st.rs_tbmiterator) {
            tbm_end_iterate(&raw mut (*scanDesc).st.rs_tbmiterator);
        }

        /*
         * close table scan
         */
        table_endscan(scanDesc);
    }

    /*
     * release bitmaps and buffers if any
     */
    if !(*node).tbm.is_null() {
        tbm_free((*node).tbm);
    }
}

/* ----------------------------------------------------------------
 *		ExecInitBitmapHeapScan
 *
 *		Initializes the scan's state information.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitBitmapHeapScan(
    node: *mut BitmapHeapScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut BitmapHeapScanState {
    let scanstate: *mut BitmapHeapScanState;
    let currentRelation: Relation;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK) as c_int) == 0);

    /*
     * Assert caller didn't ask for an unsafe snapshot --- see comments at
     * head of file.
     */
    Assert!(IsMVCCSnapshot((*estate).es_snapshot));

    /*
     * create state structure
     */
    scanstate = makeNode::<BitmapHeapScanState>(T_BitmapHeapScanState);
    (*scanstate).ss.ps.plan = node as *mut Plan;
    (*scanstate).ss.ps.state = estate;
    (*scanstate).ss.ps.ExecProcNode = Some(ExecBitmapHeapScan);

    (*scanstate).tbm = null_mut();

    /* Zero the statistics counters */
    memset(
        (&raw mut (*scanstate).stats).cast::<c_void>(),
        0,
        size_of::<BitmapHeapScanInstrumentation>(),
    );

    (*scanstate).initialized = false;
    (*scanstate).pstate = null_mut();
    (*scanstate).recheck = true;

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*scanstate).ss.ps);

    /*
     * open the scan relation
     */
    currentRelation = ExecOpenScanRelation(estate, (*node).scan.scanrelid, eflags);

    /*
     * initialize child nodes
     */
    /* outerPlanState(scanstate) = ExecInitNode(outerPlan(node), estate, eflags); */
    (*scanstate).ss.ps.lefttree = ExecInitNode(outerPlan(node), estate, eflags);

    /*
     * get the scan type from the relation descriptor.
     */
    ExecInitScanTupleSlot(
        estate,
        &raw mut (*scanstate).ss,
        RelationGetDescr(currentRelation),
        table_slot_callbacks(currentRelation),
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
    (*scanstate).bitmapqualorig = ExecInitQual((*node).bitmapqualorig, scanstate as *mut PlanState);

    (*scanstate).ss.ss_currentRelation = currentRelation;

    /*
     * all done.
     */
    scanstate
}

/*----------------
 *		BitmapShouldInitializeSharedState
 *
 *		The first process to come here and see the state to the BM_INITIAL
 *		will become the leader for the parallel bitmap scan and will be
 *		responsible for populating the TIDBitmap.  The other processes will
 *		be blocked by the condition variable until the leader wakes them up.
 * ---------------
 */
unsafe fn BitmapShouldInitializeSharedState(pstate: *mut ParallelBitmapHeapState) -> bool {
    let mut state: SharedBitmapState;

    loop {
        SpinLockAcquire(&raw mut (*pstate).mutex);
        state = (*pstate).state;
        if (*pstate).state == BM_INITIAL {
            (*pstate).state = BM_INPROGRESS;
        }
        SpinLockRelease(&raw mut (*pstate).mutex);

        /* Exit if bitmap is done, or if we're the leader. */
        if state != BM_INPROGRESS {
            break;
        }

        /* Wait for the leader to wake us up. */
        ConditionVariableSleep(
            &raw mut (*pstate).cv,
            WAIT_EVENT_PARALLEL_BITMAP_SCAN as uint32,
        );
    }

    ConditionVariableCancelSleep();

    state == BM_INITIAL
}

/* ----------------------------------------------------------------
 *		ExecBitmapHeapEstimate
 *
 *		Compute the amount of space we'll need in the parallel
 *		query DSM, and inform pcxt->estimator about our needs.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapHeapEstimate(
    _node: *mut BitmapHeapScanState,
    pcxt: *mut ParallelContext,
) {
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        MAXALIGN(size_of::<ParallelBitmapHeapState>()),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/* ----------------------------------------------------------------
 *		ExecBitmapHeapInitializeDSM
 *
 *		Set up a parallel bitmap heap scan descriptor.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapHeapInitializeDSM(
    node: *mut BitmapHeapScanState,
    pcxt: *mut ParallelContext,
) {
    let pstate: *mut ParallelBitmapHeapState;
    let dsa: *mut dsa_area = (*(*node).ss.ps.state).es_query_dsa;

    /* If there's no DSA, there are no workers; initialize nothing. */
    if dsa.is_null() {
        return;
    }

    pstate = shm_toc_allocate((*pcxt).toc, MAXALIGN(size_of::<ParallelBitmapHeapState>()))
        as *mut ParallelBitmapHeapState;

    (*pstate).tbmiterator = 0;

    /* Initialize the mutex */
    SpinLockInit(&raw mut (*pstate).mutex);
    (*pstate).state = BM_INITIAL;

    ConditionVariableInit(&raw mut (*pstate).cv);

    shm_toc_insert(
        (*pcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        pstate as *mut c_void,
    );
    (*node).pstate = pstate.cast::<pg_sys::ParallelBitmapHeapState>();
}

/* ----------------------------------------------------------------
 *		ExecBitmapHeapReInitializeDSM
 *
 *		Reset shared state before beginning a fresh scan.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapHeapReInitializeDSM(
    node: *mut BitmapHeapScanState,
    _pcxt: *mut ParallelContext,
) {
    let pstate: *mut ParallelBitmapHeapState = (*node).pstate.cast::<ParallelBitmapHeapState>();
    let dsa: *mut dsa_area = (*(*node).ss.ps.state).es_query_dsa;

    /* If there's no DSA, there are no workers; do nothing. */
    if dsa.is_null() {
        return;
    }

    (*pstate).state = BM_INITIAL;

    if DsaPointerIsValid((*pstate).tbmiterator) {
        tbm_free_shared_area(dsa, (*pstate).tbmiterator);
    }

    (*pstate).tbmiterator = InvalidDsaPointer;
}

/* ----------------------------------------------------------------
 *		ExecBitmapHeapInitializeWorker
 *
 *		Copy relevant information from TOC into planstate.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapHeapInitializeWorker(
    node: *mut BitmapHeapScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    Assert!(!(*(*node).ss.ps.state).es_query_dsa.is_null());

    (*node).pstate = (shm_toc_lookup(
        (*pwcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        false,
    ) as *mut ParallelBitmapHeapState)
        .cast::<pg_sys::ParallelBitmapHeapState>();
}

/*
 * Compute the amount of space we'll need for the shared instrumentation and
 * inform pcxt->estimator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapHeapInstrumentEstimate(
    node: *mut BitmapHeapScanState,
    pcxt: *mut ParallelContext,
) {
    let size: Size;

    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = add_size(
        offset_of!(SharedBitmapHeapInstrumentation, sinstrument),
        mul_size(
            (*pcxt).nworkers as Size,
            size_of::<BitmapHeapScanInstrumentation>(),
        ),
    );
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/*
 * Set up parallel bitmap heap scan instrumentation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapHeapInstrumentInitDSM(
    node: *mut BitmapHeapScanState,
    pcxt: *mut ParallelContext,
) {
    let size: Size;

    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = add_size(
        offset_of!(SharedBitmapHeapInstrumentation, sinstrument),
        mul_size(
            (*pcxt).nworkers as Size,
            size_of::<BitmapHeapScanInstrumentation>(),
        ),
    );
    (*node).sinstrument =
        shm_toc_allocate((*pcxt).toc, size) as *mut SharedBitmapHeapInstrumentation;

    /* Each per-worker area must start out as zeroes */
    memset((*node).sinstrument as *mut c_void, 0, size);
    (*(*node).sinstrument).num_workers = (*pcxt).nworkers;
    shm_toc_insert(
        (*pcxt).toc,
        ((*(*node).ss.ps.plan).plan_node_id as uint64)
            .wrapping_add(PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET),
        (*node).sinstrument as *mut c_void,
    );
}

/*
 * Look up and save the location of the shared instrumentation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapHeapInstrumentInitWorker(
    node: *mut BitmapHeapScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    if (*node).ss.ps.instrument.is_null() {
        return;
    }

    (*node).sinstrument = shm_toc_lookup(
        (*pwcxt).toc,
        ((*(*node).ss.ps.plan).plan_node_id as uint64)
            .wrapping_add(PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET),
        false,
    ) as *mut SharedBitmapHeapInstrumentation;
}

/* ----------------------------------------------------------------
 *		ExecBitmapHeapRetrieveInstrumentation
 *
 *		Transfer bitmap heap scan statistics from DSM to private memory.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecBitmapHeapRetrieveInstrumentation(node: *mut BitmapHeapScanState) {
    let sinstrument: *mut SharedBitmapHeapInstrumentation = (*node).sinstrument;
    let size: Size;

    if sinstrument.is_null() {
        return;
    }

    size = offset_of!(SharedBitmapHeapInstrumentation, sinstrument).wrapping_add(
        ((*sinstrument).num_workers as Size)
            .wrapping_mul(size_of::<BitmapHeapScanInstrumentation>()),
    );

    (*node).sinstrument = palloc(size) as *mut SharedBitmapHeapInstrumentation;
    memcpy(
        (*node).sinstrument as *mut c_void,
        sinstrument as *const c_void,
        size,
    );
}
