/*-------------------------------------------------------------------------
 *
 * nodeTidscan.rs
 *	  Routines to support direct tid scans of relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeTidscan.rs
 *
 * Ported from nodeTidscan.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *
 *		ExecTidScan			scans a relation using tids
 *		ExecInitTidScan		creates and initializes state info.
 *		ExecReScanTidScan	rescans the tid relation.
 *		ExecEndTidScan		releases all storage.
 */

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::bsearch;
use pg_sys::*;

pg_check_decl!(ExecInitTidScan(_, _, _));
pg_check_decl!(ExecEndTidScan(_));
pg_check_decl!(ExecReScanTidScan(_));

/*
 * It's sufficient to check varattno to identify the CTID variable, as any
 * Var in the relation scan qual must be for our table.  (Even if it's a
 * parameterized scan referencing some other table's CTID, the other table's
 * Var would have become a Param by the time it gets here.)
 */
/*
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

/* one element in tss_tidexprs */
#[repr(C)]
struct TidExpr {
    exprstate: *mut ExprState, /* ExprState for a TID-yielding subexpr */
    isarray: bool,             /* if true, it yields tid[] not just tid */
    cexpr: *mut CurrentOfExpr, /* alternatively, we can have CURRENT OF */
}

/* The layout of the C's struct, from a C program built against the headers. */
const _: () = {
    assert!(size_of::<TidExpr>() == 24);
    assert!(offset_of!(TidExpr, exprstate) == 0);
    assert!(offset_of!(TidExpr, isarray) == 8);
    assert!(offset_of!(TidExpr, cexpr) == 16);
};

/* (ExecScanAccessMtd) TidNext */
#[inline(always)]
unsafe fn TidNext_mtd() -> ExecScanAccessMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut TidScanState) -> *mut TupleTableSlot,
        unsafe extern "C" fn(*mut ScanState) -> *mut TupleTableSlot,
    >(TidNext))
}

/* (ExecScanRecheckMtd) TidRecheck */
#[inline(always)]
unsafe fn TidRecheck_mtd() -> ExecScanRecheckMtd {
    Some(transmute::<
        unsafe extern "C" fn(*mut TidScanState, *mut TupleTableSlot) -> bool,
        unsafe extern "C" fn(*mut ScanState, *mut TupleTableSlot) -> bool,
    >(TidRecheck))
}

/*
 * Extract the qual subexpressions that yield TIDs to search for,
 * and compile them into ExprStates if they're ordinary expressions.
 *
 * CURRENT OF is a special case that we can't compile usefully;
 * just drop it into the TidExpr list as-is.
 */
unsafe fn TidExprListCreate(tidstate: *mut TidScanState) {
    pg_func!(TidExprListCreate);
    let node: *mut TidScan = (*tidstate).ss.ps.plan as *mut TidScan;
    let mut l: *mut ListCell;

    (*tidstate).tss_tidexprs = NIL;
    (*tidstate).tss_isCurrentOf = false;

    foreach!(l, (*node).tidquals, {
        let expr: *mut Expr = *lfirst(l) as *mut Expr;
        let tidexpr: *mut TidExpr = palloc0_object::<TidExpr>();

        if is_opclause(expr) {
            let arg1: *mut Node;
            let arg2: *mut Node;

            arg1 = get_leftop(expr);
            arg2 = get_rightop(expr);
            if IsCTIDVar(arg1) {
                (*tidexpr).exprstate = ExecInitExpr(arg2 as *mut Expr, &raw mut (*tidstate).ss.ps);
            } else if IsCTIDVar(arg2) {
                (*tidexpr).exprstate = ExecInitExpr(arg1 as *mut Expr, &raw mut (*tidstate).ss.ps);
            } else {
                elog!(ERROR, "could not identify CTID variable");
            }
            (*tidexpr).isarray = false;
        } else if !expr.is_null() && IsA(expr, T_ScalarArrayOpExpr) {
            let saex: *mut ScalarArrayOpExpr = expr as *mut ScalarArrayOpExpr;

            Assert!(IsCTIDVar(*linitial((*saex).args)));
            (*tidexpr).exprstate = ExecInitExpr(
                *lsecond((*saex).args) as *mut Expr,
                &raw mut (*tidstate).ss.ps,
            );
            (*tidexpr).isarray = true;
        } else if !expr.is_null() && IsA(expr, T_CurrentOfExpr) {
            let cexpr: *mut CurrentOfExpr = expr as *mut CurrentOfExpr;

            (*tidexpr).cexpr = cexpr;
            (*tidstate).tss_isCurrentOf = true;
        } else {
            elog!(ERROR, "could not identify CTID expression");
        }

        (*tidstate).tss_tidexprs = lappend((*tidstate).tss_tidexprs, tidexpr as *mut c_void);
    });

    /* CurrentOfExpr could never appear OR'd with something else */
    Assert!(list_length((*tidstate).tss_tidexprs) == 1 || !(*tidstate).tss_isCurrentOf);
}

/*
 * Compute the list of TIDs to be visited, by evaluating the expressions
 * for them.
 *
 * (The result is actually an array, not a list.)
 */
unsafe fn TidListEval(tidstate: *mut TidScanState) {
    let econtext: *mut ExprContext = (*tidstate).ss.ps.ps_ExprContext;
    let scan: TableScanDesc;
    let mut tidList: *mut ItemPointerData;
    let mut numAllocTids: c_int;
    let mut numTids: c_int;
    let mut l: *mut ListCell;

    /*
     * Start scan on-demand - initializing a scan isn't free (e.g. heap stats
     * the size of the table), so it makes sense to delay that until needed -
     * the node might never get executed.
     */
    if (*tidstate).ss.ss_currentScanDesc.is_null() {
        (*tidstate).ss.ss_currentScanDesc = table_beginscan_tid(
            (*tidstate).ss.ss_currentRelation,
            (*(*tidstate).ss.ps.state).es_snapshot,
        );
    }
    scan = (*tidstate).ss.ss_currentScanDesc;

    /*
     * We initialize the array with enough slots for the case that all quals
     * are simple OpExprs or CurrentOfExprs.  If there are any
     * ScalarArrayOpExprs, we may have to enlarge the array.
     */
    numAllocTids = list_length((*tidstate).tss_tidexprs);
    tidList = palloc((numAllocTids as Size).wrapping_mul(size_of::<ItemPointerData>()))
        as *mut ItemPointerData;
    numTids = 0;

    foreach!(l, (*tidstate).tss_tidexprs, {
        let tidexpr: *mut TidExpr = *lfirst(l) as *mut TidExpr;
        let mut itemptr: ItemPointer;
        /* uninitialized in the C; the callee sets it where it is read */
        let mut isNull: bool = false;

        if !(*tidexpr).exprstate.is_null() && !(*tidexpr).isarray {
            itemptr = DatumGetPointer(ExecEvalExprSwitchContext(
                (*tidexpr).exprstate,
                econtext,
                &raw mut isNull,
            )) as ItemPointer;
            if isNull {
                continue;
            }

            /*
             * We silently discard any TIDs that the AM considers invalid
             * (E.g. for heap, they could be out of range at the time of scan
             * start.  Since we hold at least AccessShareLock on the table, it
             * won't be possible for someone to truncate away the blocks we
             * intend to visit.).
             */
            if !table_tuple_tid_valid(scan, itemptr) {
                continue;
            }

            if numTids >= numAllocTids {
                numAllocTids = numAllocTids.wrapping_mul(2);
                tidList = repalloc(
                    tidList as *mut c_void,
                    (numAllocTids as Size).wrapping_mul(size_of::<ItemPointerData>()),
                ) as *mut ItemPointerData;
            }
            *tidList.offset(numTids as isize) = *itemptr;
            numTids += 1;
        } else if !(*tidexpr).exprstate.is_null() && (*tidexpr).isarray {
            let arraydatum: Datum;
            let itemarray: *mut ArrayType;
            /* uninitialized in the C; filled in by deconstruct_array_builtin */
            let mut ipdatums: *mut Datum = null_mut();
            let mut ipnulls: *mut bool = null_mut();
            let mut ndatums: c_int = 0;
            let mut i: c_int;

            arraydatum = ExecEvalExprSwitchContext((*tidexpr).exprstate, econtext, &raw mut isNull);
            if isNull {
                continue;
            }
            itemarray = DatumGetArrayTypeP(arraydatum);
            deconstruct_array_builtin(
                itemarray,
                TIDOID as Oid,
                &raw mut ipdatums,
                &raw mut ipnulls,
                &raw mut ndatums,
            );
            if numTids.wrapping_add(ndatums) > numAllocTids {
                numAllocTids = numTids.wrapping_add(ndatums);
                tidList = repalloc(
                    tidList as *mut c_void,
                    (numAllocTids as Size).wrapping_mul(size_of::<ItemPointerData>()),
                ) as *mut ItemPointerData;
            }
            i = 0;
            while i < ndatums {
                if *ipnulls.offset(i as isize) {
                    i += 1;
                    continue;
                }

                itemptr = DatumGetPointer(*ipdatums.offset(i as isize)) as ItemPointer;

                if !table_tuple_tid_valid(scan, itemptr) {
                    i += 1;
                    continue;
                }

                *tidList.offset(numTids as isize) = *itemptr;
                numTids += 1;
                i += 1;
            }
            pfree(ipdatums as *mut c_void);
            pfree(ipnulls as *mut c_void);
        } else {
            /* uninitialized in the C; filled in by execCurrentOf */
            let mut cursor_tid: ItemPointerData = core::mem::zeroed();

            Assert!(!(*tidexpr).cexpr.is_null());
            if execCurrentOf(
                (*tidexpr).cexpr,
                econtext,
                RelationGetRelid((*tidstate).ss.ss_currentRelation),
                &raw mut cursor_tid,
            ) {
                if numTids >= numAllocTids {
                    numAllocTids = numAllocTids.wrapping_mul(2);
                    tidList = repalloc(
                        tidList as *mut c_void,
                        (numAllocTids as Size).wrapping_mul(size_of::<ItemPointerData>()),
                    ) as *mut ItemPointerData;
                }
                *tidList.offset(numTids as isize) = cursor_tid;
                numTids += 1;
            }
        }
    });

    /*
     * Sort the array of TIDs into order, and eliminate duplicates.
     * Eliminating duplicates is necessary since we want OR semantics across
     * the list.  Sorting makes it easier to detect duplicates, and as a bonus
     * ensures that we will visit the heap in the most efficient way.
     */
    if numTids > 1 {
        /* CurrentOfExpr could never appear OR'd with something else */
        Assert!(!(*tidstate).tss_isCurrentOf);

        qsort(
            tidList,
            numTids as usize,
            size_of::<ItemPointerData>(),
            itemptr_comparator,
        );
        numTids = qunique(
            tidList,
            numTids as usize,
            size_of::<ItemPointerData>(),
            itemptr_comparator,
        ) as c_int;
    }

    (*tidstate).tss_TidList = tidList;
    (*tidstate).tss_NumTids = numTids;
    (*tidstate).tss_TidPtr = -1;
}

/*
 * qsort comparator for ItemPointerData items
 */
unsafe extern "C" fn itemptr_comparator(a: *const c_void, b: *const c_void) -> c_int {
    let ipa: *const ItemPointerData = a as *const ItemPointerData;
    let ipb: *const ItemPointerData = b as *const ItemPointerData;
    let ba: BlockNumber = ItemPointerGetBlockNumber(ipa);
    let bb: BlockNumber = ItemPointerGetBlockNumber(ipb);
    let oa: OffsetNumber = ItemPointerGetOffsetNumber(ipa);
    let ob: OffsetNumber = ItemPointerGetOffsetNumber(ipb);

    if ba < bb {
        return -1;
    }
    if ba > bb {
        return 1;
    }
    if oa < ob {
        return -1;
    }
    if oa > ob {
        return 1;
    }
    0
}

/* ----------------------------------------------------------------
 *		TidNext
 *
 *		Retrieve a tuple from the TidScan node's currentRelation
 *		using the tids in the TidScanState information.
 *
 * ----------------------------------------------------------------
 */
/* the C ABI because its address is passed as an ExecScanAccessMtd */
unsafe extern "C" fn TidNext(node: *mut TidScanState) -> *mut TupleTableSlot {
    let estate: *mut EState;
    let direction: ScanDirection;
    let snapshot: Snapshot;
    let scan: TableScanDesc;
    let heapRelation: Relation;
    let slot: *mut TupleTableSlot;
    let tidList: *mut ItemPointerData;
    let numTids: c_int;
    let bBackward: bool;

    /*
     * extract necessary information from tid scan node
     */
    estate = (*node).ss.ps.state;
    direction = (*estate).es_direction;
    snapshot = (*estate).es_snapshot;
    heapRelation = (*node).ss.ss_currentRelation;
    slot = (*node).ss.ss_ScanTupleSlot;

    /*
     * First time through, compute the list of TIDs to be visited
     */
    if (*node).tss_TidList.is_null() {
        TidListEval(node);
    }

    scan = (*node).ss.ss_currentScanDesc;
    tidList = (*node).tss_TidList;
    numTids = (*node).tss_NumTids;

    /*
     * Initialize or advance scan position, depending on direction.
     */
    bBackward = ScanDirectionIsBackward(direction);
    if bBackward {
        if (*node).tss_TidPtr < 0 {
            /* initialize for backward scan */
            (*node).tss_TidPtr = numTids - 1;
        } else {
            (*node).tss_TidPtr -= 1;
        }
    } else {
        if (*node).tss_TidPtr < 0 {
            /* initialize for forward scan */
            (*node).tss_TidPtr = 0;
        } else {
            (*node).tss_TidPtr = (*node).tss_TidPtr.wrapping_add(1);
        }
    }

    while (*node).tss_TidPtr >= 0 && (*node).tss_TidPtr < numTids {
        let mut tid: ItemPointerData = *tidList.offset((*node).tss_TidPtr as isize);

        /*
         * For WHERE CURRENT OF, the tuple retrieved from the cursor might
         * since have been updated; if so, we should fetch the version that is
         * current according to our snapshot.
         */
        if (*node).tss_isCurrentOf {
            table_tuple_get_latest_tid(scan, &raw mut tid);
        }

        if table_tuple_fetch_row_version(heapRelation, &raw mut tid, snapshot, slot) {
            return slot;
        }

        /* Bad TID or failed snapshot qual; try next */
        if bBackward {
            (*node).tss_TidPtr -= 1;
        } else {
            (*node).tss_TidPtr += 1;
        }

        CHECK_FOR_INTERRUPTS();
    }

    /*
     * if we get here it means the tid scan failed so we are at the end of the
     * scan..
     */
    ExecClearTuple(slot)
}

/*
 * TidRecheck -- access method routine to recheck a tuple in EvalPlanQual
 */
/* the C ABI because its address is passed as an ExecScanRecheckMtd */
unsafe extern "C" fn TidRecheck(node: *mut TidScanState, slot: *mut TupleTableSlot) -> bool {
    let match_: ItemPointer;

    /* WHERE CURRENT OF always intends to resolve to the latest tuple */
    if (*node).tss_isCurrentOf {
        return true;
    }

    if (*node).tss_TidList.is_null() {
        TidListEval(node);
    }

    /*
     * Binary search the TidList to see if this ctid is mentioned and return
     * true if it is.
     */
    match_ = bsearch(
        &raw mut (*slot).tts_tid as *const c_void,
        (*node).tss_TidList as *const c_void,
        (*node).tss_NumTids as usize,
        size_of::<ItemPointerData>(),
        Some(itemptr_comparator),
    ) as ItemPointer;
    !match_.is_null()
}

/* ----------------------------------------------------------------
 *		ExecTidScan(node)
 *
 *		Scans the relation using tids and returns
 *		   the next qualifying tuple in the direction specified.
 *		We call the ExecScan() routine and pass it the appropriate
 *		access method functions.
 *
 *		Conditions:
 *		  -- the "cursor" maintained by the AMI is positioned at the tuple
 *			 returned previously.
 *
 *		Initial States:
 *		  -- the relation indicated is opened for scanning so that the
 *			 "cursor" is positioned before the first qualifying tuple.
 *		  -- tss_TidPtr is -1.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecTidScan(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut TidScanState = castNode::<TidScanState, _>(T_TidScanState, pstate);

    ExecScan(&raw mut (*node).ss, TidNext_mtd(), TidRecheck_mtd())
}

/* ----------------------------------------------------------------
 *		ExecReScanTidScan(node)
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanTidScan(node: *mut TidScanState) {
    if !(*node).tss_TidList.is_null() {
        pfree((*node).tss_TidList as *mut c_void);
    }
    (*node).tss_TidList = null_mut();
    (*node).tss_NumTids = 0;
    (*node).tss_TidPtr = -1;

    /* not really necessary, but seems good form */
    if !(*node).ss.ss_currentScanDesc.is_null() {
        table_rescan((*node).ss.ss_currentScanDesc, null_mut());
    }

    ExecScanReScan(&raw mut (*node).ss);
}

/* ----------------------------------------------------------------
 *		ExecEndTidScan
 *
 *		Releases any storage allocated through C routines.
 *		Returns nothing.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndTidScan(node: *mut TidScanState) {
    if !(*node).ss.ss_currentScanDesc.is_null() {
        table_endscan((*node).ss.ss_currentScanDesc);
    }
}

/* ----------------------------------------------------------------
 *		ExecInitTidScan
 *
 *		Initializes the tid scan's state information, creates
 *		scan keys, and opens the base and tid relations.
 *
 *		Parameters:
 *		  node: TidScan node produced by the planner.
 *		  estate: the execution state initialized in InitPlan.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitTidScan(
    node: *mut TidScan,
    estate: *mut EState,
    eflags: c_int,
) -> *mut TidScanState {
    let tidstate: *mut TidScanState;
    let currentRelation: Relation;

    /*
     * create state structure
     */
    tidstate = makeNode::<TidScanState>(T_TidScanState);
    (*tidstate).ss.ps.plan = node as *mut Plan;
    (*tidstate).ss.ps.state = estate;
    (*tidstate).ss.ps.ExecProcNode = Some(ExecTidScan);

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*tidstate).ss.ps);

    /*
     * mark tid list as not computed yet
     */
    (*tidstate).tss_TidList = null_mut();
    (*tidstate).tss_NumTids = 0;
    (*tidstate).tss_TidPtr = -1;

    /*
     * open the scan relation
     */
    currentRelation = ExecOpenScanRelation(estate, (*node).scan.scanrelid, eflags);

    (*tidstate).ss.ss_currentRelation = currentRelation;
    (*tidstate).ss.ss_currentScanDesc = null_mut(); /* no heap scan here */

    /*
     * get the scan type from the relation descriptor.
     */
    ExecInitScanTupleSlot(
        estate,
        &raw mut (*tidstate).ss,
        RelationGetDescr(currentRelation),
        table_slot_callbacks(currentRelation),
        TTS_FLAG_OBEYS_NOT_NULL_CONSTRAINTS as uint16,
    );

    /*
     * Initialize result type and projection.
     */
    ExecInitResultTypeTL(&raw mut (*tidstate).ss.ps);
    ExecAssignScanProjectionInfo(&raw mut (*tidstate).ss);

    /*
     * initialize child expressions
     */
    (*tidstate).ss.ps.qual = ExecInitQual((*node).scan.plan.qual, tidstate as *mut PlanState);

    TidExprListCreate(tidstate);

    /*
     * all done.
     */
    tidstate
}
