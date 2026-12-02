/*-------------------------------------------------------------------------
 *
 * nodeTidrangescan.rs
 *	  Routines to support TID range scans of relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeTidrangescan.rs
 *
 * Ported from nodeTidrangescan.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

use core::ffi::*;
use core::mem::{offset_of, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ExecReScanTidRangeScan(_));
pg_check_decl!(ExecEndTidRangeScan(_));
pg_check_decl!(ExecInitTidRangeScan(_, _, _));
pg_check_decl!(ExecTidRangeScanEstimate(_, _));
pg_check_decl!(ExecTidRangeScanInitializeDSM(_, _));
pg_check_decl!(ExecTidRangeScanReInitializeDSM(_, _));
pg_check_decl!(ExecTidRangeScanInitializeWorker(_, _));
pg_check_decl!(ExecTidRangeScanInstrumentEstimate(_, _));
pg_check_decl!(ExecTidRangeScanInstrumentInitDSM(_, _));
pg_check_decl!(ExecTidRangeScanInstrumentInitWorker(_, _));
pg_check_decl!(ExecTidRangeScanRetrieveInstrumentation(_));

/*
 * It's sufficient to check varattno to identify the CTID variable, as any
 * Var in the relation scan qual must be for our table.  (Even if it's a
 * parameterized scan referencing some other table's CTID, the other table's
 * Var would have become a Param by the time it gets here.)
 *
 * #define IsCTIDVar(node)  \
 *	((node) != NULL && \
 *	 IsA((node), Var) && \
 *	 ((Var *) (node))->varattno == SelfItemPointerAttributeNumber)
 *
 * varattno (an AttrNumber) is promoted to int for the comparison.
 */
#[inline(always)]
unsafe fn IsCTIDVar<T>(node: *const T) -> bool {
    !node.is_null()
        && IsA(node, T_Var)
        && (*(node as *const Var)).varattno as c_int == SelfItemPointerAttributeNumber
}

/* typedef enum { ... } TidExprType; the C's enum type is unsigned int */
type TidExprType = c_uint;
const TIDEXPR_UPPER_BOUND: TidExprType = 0;
const TIDEXPR_LOWER_BOUND: TidExprType = 1;

/* Upper or lower range bound for scan */
#[repr(C)]
struct TidOpExpr {
    exprtype: TidExprType,     /* type of op; lower or upper */
    exprstate: *mut ExprState, /* ExprState for a TID-yielding subexpr */
    inclusive: bool,           /* whether op is inclusive */
}

/* Layout of the C's struct, from a C program built against 19.0's headers */
const _: () = {
    assert!(size_of::<TidOpExpr>() == 24);
    assert!(offset_of!(TidOpExpr, exprtype) == 0);
    assert!(offset_of!(TidOpExpr, exprstate) == 8);
    assert!(offset_of!(TidOpExpr, inclusive) == 16);
};

/*
 * For the given 'expr', build and return an appropriate TidOpExpr taking into
 * account the expr's operator and operand order.
 *
 * The C's initializer of exprstate is kept, though every path that goes on
 * replaces it, hence the allow.
 */
#[allow(unused_assignments)]
unsafe fn MakeTidOpExpr(expr: *mut OpExpr, tidstate: *mut TidRangeScanState) -> *mut TidOpExpr {
    pg_func!(MakeTidOpExpr);
    let arg1: *mut Node = get_leftop(expr as *mut Expr);
    let arg2: *mut Node = get_rightop(expr as *mut Expr);
    let mut exprstate: *mut ExprState = null_mut();
    let mut invert: bool = false;
    let tidopexpr: *mut TidOpExpr;

    if IsCTIDVar(arg1) {
        exprstate = ExecInitExpr(arg2 as *mut Expr, &raw mut (*tidstate).ss.ps);
    } else if IsCTIDVar(arg2) {
        exprstate = ExecInitExpr(arg1 as *mut Expr, &raw mut (*tidstate).ss.ps);
        invert = true;
    } else {
        elog!(ERROR, "could not identify CTID variable");
    }

    tidopexpr = palloc_object::<TidOpExpr>();
    (*tidopexpr).inclusive = false; /* for now */

    /* the two fall-throughs of the C are written out in each case */
    match (*expr).opno {
        opno if opno == TIDLessEqOperator as Oid => {
            (*tidopexpr).inclusive = true;
            /* pg_fallthrough; */
            (*tidopexpr).exprtype = if invert {
                TIDEXPR_LOWER_BOUND
            } else {
                TIDEXPR_UPPER_BOUND
            };
        }
        opno if opno == TIDLessOperator as Oid => {
            (*tidopexpr).exprtype = if invert {
                TIDEXPR_LOWER_BOUND
            } else {
                TIDEXPR_UPPER_BOUND
            };
        }
        opno if opno == TIDGreaterEqOperator as Oid => {
            (*tidopexpr).inclusive = true;
            /* pg_fallthrough; */
            (*tidopexpr).exprtype = if invert {
                TIDEXPR_UPPER_BOUND
            } else {
                TIDEXPR_LOWER_BOUND
            };
        }
        opno if opno == TIDGreaterOperator as Oid => {
            (*tidopexpr).exprtype = if invert {
                TIDEXPR_UPPER_BOUND
            } else {
                TIDEXPR_LOWER_BOUND
            };
        }
        _ => {
            elog!(ERROR, "could not identify CTID operator");
        }
    }

    (*tidopexpr).exprstate = exprstate;

    tidopexpr
}

/*
 * Extract the qual subexpressions that yield TIDs to search for,
 * and compile them into ExprStates if they're ordinary expressions.
 */
unsafe fn TidExprListCreate(tidrangestate: *mut TidRangeScanState) {
    pg_func!(TidExprListCreate);
    let node: *mut TidRangeScan = (*tidrangestate).ss.ps.plan as *mut TidRangeScan;
    let mut tidexprs: *mut List = NIL;
    let mut l: *mut ListCell;

    foreach!(l, (*node).tidrangequals, {
        let opexpr: *mut OpExpr = *lfirst(l) as *mut OpExpr;
        let tidopexpr: *mut TidOpExpr;

        if !IsA(opexpr, T_OpExpr) {
            elog!(ERROR, "could not identify CTID expression");
        }

        tidopexpr = MakeTidOpExpr(opexpr, tidrangestate);
        tidexprs = lappend(tidexprs, tidopexpr as *mut c_void);
    });

    (*tidrangestate).trss_tidexprs = tidexprs;
}

/* ----------------------------------------------------------------
 *		TidRangeEval
 *
 *		Compute and set node's block and offset range to scan by evaluating
 *		node->trss_tidexprs.  Returns false if we detect the range cannot
 *		contain any tuples.  Returns true if it's possible for the range to
 *		contain tuples.  We don't bother validating that trss_mintid is less
 *		than or equal to trss_maxtid, as the scan_set_tidrange() table AM
 *		function will handle that.
 * ----------------------------------------------------------------
 */
unsafe fn TidRangeEval(node: *mut TidRangeScanState) -> bool {
    let econtext: *mut ExprContext = (*node).ss.ps.ps_ExprContext;
    let mut lowerBound: ItemPointerData = core::mem::zeroed(); /* uninitialized in the C */
    let mut upperBound: ItemPointerData = core::mem::zeroed(); /* uninitialized in the C */
    let mut l: *mut ListCell;

    /*
     * Set the upper and lower bounds to the absolute limits of the range of
     * the ItemPointer type.  Below we'll try to narrow this range on either
     * side by looking at the TidOpExprs.
     */
    ItemPointerSet(&raw mut lowerBound, 0, 0);
    ItemPointerSet(
        &raw mut upperBound,
        InvalidBlockNumber,
        PG_UINT16_MAX as OffsetNumber,
    );

    foreach!(l, (*node).trss_tidexprs, {
        let tidopexpr: *mut TidOpExpr = *lfirst(l) as *mut TidOpExpr;
        let itemptr: ItemPointer;
        let mut isNull: bool = false;

        /* Evaluate this bound. */
        itemptr = DatumGetPointer(ExecEvalExprSwitchContext(
            (*tidopexpr).exprstate,
            econtext,
            &raw mut isNull,
        )) as ItemPointer;

        /* If the bound is NULL, *nothing* matches the qual. */
        if isNull {
            return false;
        }

        if (*tidopexpr).exprtype == TIDEXPR_LOWER_BOUND {
            let mut lb: ItemPointerData = core::mem::zeroed(); /* uninitialized in the C */

            ItemPointerCopy(itemptr, &raw mut lb);

            /*
             * Normalize non-inclusive ranges to become inclusive.  The
             * resulting ItemPointer here may not be a valid item pointer.
             */
            if !(*tidopexpr).inclusive {
                ItemPointerInc(&raw mut lb);
            }

            /* Check if we can narrow the range using this qual */
            if ItemPointerCompare(&raw mut lb, &raw mut lowerBound) > 0 {
                ItemPointerCopy(&raw mut lb, &raw mut lowerBound);
            }
        } else if (*tidopexpr).exprtype == TIDEXPR_UPPER_BOUND {
            let mut ub: ItemPointerData = core::mem::zeroed(); /* uninitialized in the C */

            ItemPointerCopy(itemptr, &raw mut ub);

            /*
             * Normalize non-inclusive ranges to become inclusive.  The
             * resulting ItemPointer here may not be a valid item pointer.
             */
            if !(*tidopexpr).inclusive {
                ItemPointerDec(&raw mut ub);
            }

            /* Check if we can narrow the range using this qual */
            if ItemPointerCompare(&raw mut ub, &raw mut upperBound) < 0 {
                ItemPointerCopy(&raw mut ub, &raw mut upperBound);
            }
        }
    });

    ItemPointerCopy(&raw mut lowerBound, &raw mut (*node).trss_mintid);
    ItemPointerCopy(&raw mut upperBound, &raw mut (*node).trss_maxtid);

    true
}

/* ----------------------------------------------------------------
 *		TidRangeNext
 *
 *		Retrieve a tuple from the TidRangeScan node's currentRelation
 *		using the TIDs in the TidRangeScanState information.
 *
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn TidRangeNext(node: *mut TidRangeScanState) -> *mut TupleTableSlot {
    let mut scandesc: TableScanDesc;
    let estate: *mut EState;
    let direction: ScanDirection;
    let slot: *mut TupleTableSlot;

    /*
     * extract necessary information from TID scan node
     */
    scandesc = (*node).ss.ss_currentScanDesc;
    estate = (*node).ss.ps.state;
    slot = (*node).ss.ss_ScanTupleSlot;
    direction = (*estate).es_direction;

    if !(*node).trss_inScan {
        /* First time through, compute TID range to scan */
        if !TidRangeEval(node) {
            return null_mut();
        }

        if scandesc.is_null() {
            let mut flags: uint32 = SO_NONE as uint32;

            if ScanRelIsReadOnly(&raw mut (*node).ss) {
                flags |= SO_HINT_REL_READ_ONLY as uint32;
            }

            if ((*estate).es_instrument & INSTRUMENT_IO as c_int) != 0 {
                flags |= SO_SCAN_INSTRUMENT as uint32;
            }

            scandesc = table_beginscan_tidrange(
                (*node).ss.ss_currentRelation,
                (*estate).es_snapshot,
                &raw mut (*node).trss_mintid,
                &raw mut (*node).trss_maxtid,
                flags,
            );
            (*node).ss.ss_currentScanDesc = scandesc;
        } else {
            /* rescan with the updated TID range */
            table_rescan_tidrange(
                scandesc,
                &raw mut (*node).trss_mintid,
                &raw mut (*node).trss_maxtid,
            );
        }

        (*node).trss_inScan = true;
    }

    /* Fetch the next tuple. */
    if !table_scan_getnextslot_tidrange(scandesc, direction, slot) {
        (*node).trss_inScan = false;
        ExecClearTuple(slot);
    }

    slot
}

/*
 * TidRangeRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
#[allow(clippy::needless_bool)]
unsafe extern "C" fn TidRangeRecheck(
    node: *mut TidRangeScanState,
    slot: *mut TupleTableSlot,
) -> bool {
    if !TidRangeEval(node) {
        return false;
    }

    Assert!(ItemPointerIsValid(&raw mut (*slot).tts_tid));

    /* Recheck the ctid is still within range */
    if ItemPointerCompare(&raw mut (*slot).tts_tid, &raw mut (*node).trss_mintid) < 0
        || ItemPointerCompare(&raw mut (*slot).tts_tid, &raw mut (*node).trss_maxtid) > 0
    {
        return false;
    }

    true
}

/* ----------------------------------------------------------------
 *		ExecTidRangeScan(node)
 *
 *		Scans the relation using tids and returns the next qualifying tuple.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 *
 *		Conditions:
 *		  -- the "cursor" maintained by the AMI is positioned at the tuple
 *			 returned previously.
 *
 *		Initial States:
 *		  -- the relation indicated is opened for TID range scanning.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecTidRangeScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut TidRangeScanState =
        castNode::<TidRangeScanState, PlanState>(T_TidRangeScanState, pstate);

    ExecScan(
        &raw mut (*node).ss,
        /* (ExecScanAccessMtd) TidRangeNext */
        Some(transmute::<
            unsafe extern "C" fn(*mut TidRangeScanState) -> *mut TupleTableSlot,
            unsafe extern "C" fn(*mut ScanState) -> *mut TupleTableSlot,
        >(TidRangeNext)),
        /* (ExecScanRecheckMtd) TidRangeRecheck */
        Some(transmute::<
            unsafe extern "C" fn(*mut TidRangeScanState, *mut TupleTableSlot) -> bool,
            unsafe extern "C" fn(*mut ScanState, *mut TupleTableSlot) -> bool,
        >(TidRangeRecheck)),
    )
}

/* ----------------------------------------------------------------
 *		ExecReScanTidRangeScan(node)
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanTidRangeScan(node: *mut TidRangeScanState) {
    /* mark scan as not in progress, and tid range list as not computed yet */
    (*node).trss_inScan = false;

    /*
     * We must wait until TidRangeNext before calling table_rescan_tidrange.
     */
    ExecScanReScan(&raw mut (*node).ss);
}

/* ----------------------------------------------------------------
 *		ExecEndTidRangeScan
 *
 *		Releases any storage allocated through C routines.
 *		Returns nothing.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndTidRangeScan(node: *mut TidRangeScanState) {
    let scan: TableScanDesc = (*node).ss.ss_currentScanDesc;

    /* Collect IO stats for this process into shared instrumentation */
    if !(*node).trss_sinstrument.is_null() && IsParallelWorker() {
        let si: *mut TidRangeScanInstrumentation;

        Assert!(ParallelWorkerNumber < (*(*node).trss_sinstrument).num_workers);
        si = (&raw mut (*(*node).trss_sinstrument).sinstrument)
            .cast::<TidRangeScanInstrumentation>()
            .offset(ParallelWorkerNumber as isize);

        if !scan.is_null() && !(*scan).rs_instrument.is_null() {
            AccumulateIOStats(
                &raw mut (*si).stats.io,
                &raw mut (*(*scan).rs_instrument).io,
            );
        }
    }

    if !scan.is_null() {
        table_endscan(scan);
    }
}

/* ----------------------------------------------------------------
 *		ExecInitTidRangeScan
 *
 *		Initializes the tid range scan's state information, creates
 *		scan keys, and opens the scan relation.
 *
 *		Parameters:
 *		  node: TidRangeScan node produced by the planner.
 *		  estate: the execution state initialized in InitPlan.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitTidRangeScan(
    node: *mut TidRangeScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut TidRangeScanState {
    let tidrangestate: *mut TidRangeScanState;
    let currentRelation: Relation;

    /*
     * create state structure
     */
    tidrangestate = makeNode::<TidRangeScanState>(T_TidRangeScanState);
    (*tidrangestate).ss.ps.plan = node as *mut Plan;
    (*tidrangestate).ss.ps.state = estate;
    (*tidrangestate).ss.ps.ExecProcNode = Some(ExecTidRangeScan);

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*tidrangestate).ss.ps);

    /*
     * mark scan as not in progress, and TID range as not computed yet
     */
    (*tidrangestate).trss_inScan = false;

    /*
     * open the scan relation
     */
    currentRelation = ExecOpenScanRelation(estate, (*node).scan.scanrelid, eflags);

    (*tidrangestate).ss.ss_currentRelation = currentRelation;
    (*tidrangestate).ss.ss_currentScanDesc = null_mut(); /* no table scan here */

    /*
     * get the scan type from the relation descriptor.
     */
    ExecInitScanTupleSlot(
        estate,
        &raw mut (*tidrangestate).ss,
        RelationGetDescr(currentRelation),
        table_slot_callbacks(currentRelation),
        TTS_FLAG_OBEYS_NOT_NULL_CONSTRAINTS as uint16,
    );

    /*
     * Initialize result type and projection.
     */
    ExecInitResultTypeTL(&raw mut (*tidrangestate).ss.ps);
    ExecAssignScanProjectionInfo(&raw mut (*tidrangestate).ss);

    /*
     * initialize child expressions
     */
    (*tidrangestate).ss.ps.qual =
        ExecInitQual((*node).scan.plan.qual, tidrangestate as *mut PlanState);

    TidExprListCreate(tidrangestate);

    /*
     * all done.
     */
    tidrangestate
}

/* ----------------------------------------------------------------
 *						Parallel Scan Support
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		ExecTidRangeScanEstimate
 *
 *		Compute the amount of space we'll need in the parallel
 *		query DSM, and inform pcxt->estimator about our needs.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTidRangeScanEstimate(
    node: *mut TidRangeScanState,
    pcxt: *mut ParallelContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;

    (*node).trss_pscanlen =
        table_parallelscan_estimate((*node).ss.ss_currentRelation, (*estate).es_snapshot);
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, (*node).trss_pscanlen);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/* ----------------------------------------------------------------
 *		ExecTidRangeScanInitializeDSM
 *
 *		Set up a parallel TID range scan descriptor.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTidRangeScanInitializeDSM(
    node: *mut TidRangeScanState,
    pcxt: *mut ParallelContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;
    let pscan: ParallelTableScanDesc;
    let mut flags: uint32 = SO_NONE as uint32;

    if ScanRelIsReadOnly(&raw mut (*node).ss) {
        flags |= SO_HINT_REL_READ_ONLY as uint32;
    }

    if ((*estate).es_instrument & INSTRUMENT_IO as c_int) != 0 {
        flags |= SO_SCAN_INSTRUMENT as uint32;
    }

    pscan = shm_toc_allocate((*pcxt).toc, (*node).trss_pscanlen) as ParallelTableScanDesc;
    table_parallelscan_initialize((*node).ss.ss_currentRelation, pscan, (*estate).es_snapshot);
    shm_toc_insert(
        (*pcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        pscan as *mut c_void,
    );
    (*node).ss.ss_currentScanDesc =
        table_beginscan_parallel_tidrange((*node).ss.ss_currentRelation, pscan, flags);
}

/* ----------------------------------------------------------------
 *		ExecTidRangeScanReInitializeDSM
 *
 *		Reset shared state before beginning a fresh scan.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTidRangeScanReInitializeDSM(
    node: *mut TidRangeScanState,
    _pcxt: *mut ParallelContext,
) {
    let pscan: ParallelTableScanDesc;

    pscan = (*(*node).ss.ss_currentScanDesc).rs_parallel;
    table_parallelscan_reinitialize((*node).ss.ss_currentRelation, pscan);
}

/* ----------------------------------------------------------------
 *		ExecTidRangeScanInitializeWorker
 *
 *		Copy relevant information from TOC into planstate.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTidRangeScanInitializeWorker(
    node: *mut TidRangeScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    let pscan: ParallelTableScanDesc;
    let mut flags: uint32 = SO_NONE as uint32;

    if ScanRelIsReadOnly(&raw mut (*node).ss) {
        flags |= SO_HINT_REL_READ_ONLY as uint32;
    }

    if ((*(*node).ss.ps.state).es_instrument & INSTRUMENT_IO as c_int) != 0 {
        flags |= SO_SCAN_INSTRUMENT as uint32;
    }

    pscan = shm_toc_lookup(
        (*pwcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        false,
    ) as ParallelTableScanDesc;
    (*node).ss.ss_currentScanDesc =
        table_beginscan_parallel_tidrange((*node).ss.ss_currentRelation, pscan, flags);
}

/*
 * Compute the amount of space we'll need for the shared instrumentation and
 * inform pcxt->estimator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTidRangeScanInstrumentEstimate(
    node: *mut TidRangeScanState,
    pcxt: *mut ParallelContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;
    let size: Size;

    if ((*estate).es_instrument & INSTRUMENT_IO as c_int) == 0 || (*pcxt).nworkers == 0 {
        return;
    }

    size = add_size(
        offset_of!(SharedTidRangeScanInstrumentation, sinstrument),
        mul_size(
            (*pcxt).nworkers as Size,
            size_of::<TidRangeScanInstrumentation>(),
        ),
    );

    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/*
 * Set up parallel scan instrumentation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTidRangeScanInstrumentInitDSM(
    node: *mut TidRangeScanState,
    pcxt: *mut ParallelContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;
    let sinstrument: *mut SharedTidRangeScanInstrumentation;
    let size: Size;

    if ((*estate).es_instrument & INSTRUMENT_IO as c_int) == 0 || (*pcxt).nworkers == 0 {
        return;
    }

    size = add_size(
        offset_of!(SharedTidRangeScanInstrumentation, sinstrument),
        mul_size(
            (*pcxt).nworkers as Size,
            size_of::<TidRangeScanInstrumentation>(),
        ),
    );
    sinstrument = shm_toc_allocate((*pcxt).toc, size) as *mut SharedTidRangeScanInstrumentation;
    memset(sinstrument as *mut c_void, 0, size);
    (*sinstrument).num_workers = (*pcxt).nworkers;
    shm_toc_insert(
        (*pcxt).toc,
        ((*(*node).ss.ps.plan).plan_node_id as uint64)
            .wrapping_add(PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET),
        sinstrument as *mut c_void,
    );
    (*node).trss_sinstrument = sinstrument;
}

/*
 * Look up and save the location of the shared instrumentation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTidRangeScanInstrumentInitWorker(
    node: *mut TidRangeScanState,
    pwcxt: *mut ParallelWorkerContext,
) {
    let estate: *mut EState = (*node).ss.ps.state;

    if ((*estate).es_instrument & INSTRUMENT_IO as c_int) == 0 {
        return;
    }

    (*node).trss_sinstrument = shm_toc_lookup(
        (*pwcxt).toc,
        ((*(*node).ss.ps.plan).plan_node_id as uint64)
            .wrapping_add(PARALLEL_KEY_SCAN_INSTRUMENT_OFFSET),
        false,
    ) as *mut SharedTidRangeScanInstrumentation;
}

/*
 * Transfer scan instrumentation from DSM to private memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecTidRangeScanRetrieveInstrumentation(node: *mut TidRangeScanState) {
    let sinstrument: *mut SharedTidRangeScanInstrumentation = (*node).trss_sinstrument;
    let size: Size;

    if sinstrument.is_null() {
        return;
    }

    size = offset_of!(SharedTidRangeScanInstrumentation, sinstrument).wrapping_add(
        ((*sinstrument).num_workers as Size).wrapping_mul(size_of::<TidRangeScanInstrumentation>()),
    );

    (*node).trss_sinstrument = palloc(size) as *mut SharedTidRangeScanInstrumentation;
    memcpy(
        (*node).trss_sinstrument as *mut c_void,
        sinstrument as *const c_void,
        size,
    );
}
