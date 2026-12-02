/*-------------------------------------------------------------------------
 *
 * nodeSort.rs
 *	  Routines to handle sorting of relations.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeSort.rs
 *
 * Ported from nodeSort.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ExecInitSort(_, _, _));
pg_check_decl!(ExecEndSort(_));
pg_check_decl!(ExecSortMarkPos(_));
pg_check_decl!(ExecSortRestrPos(_));
pg_check_decl!(ExecReScanSort(_));
pg_check_decl!(ExecSortEstimate(_, _));
pg_check_decl!(ExecSortInitializeDSM(_, _));
pg_check_decl!(ExecSortInitializeWorker(_, _));
pg_check_decl!(ExecSortRetrieveInstrumentation(_));

/// executor/execdebug.h:
///
/// ```c
/// #ifdef EXEC_SORTDEBUG
/// #define SO1_printf(s, p)                printf(s, p)
/// #else
/// #define SO1_printf(s, p)
/// #endif                            /* EXEC_SORTDEBUG */
/// ```
///
/// EXEC_SORTDEBUG is a developer-only symbol that execdebug.h leaves
/// undefined and no supported build defines, so the macro expands to
/// nothing.  The arguments are kept at each call, as the C's are.
macro_rules! SO1_printf {
    ($s:expr, $p:expr) => {};
}

/* ----------------------------------------------------------------
 *		ExecSort
 *
 *		Sorts tuples from the outer subtree of the node using tuplesort,
 *		which saves the results in a temporary file or memory. After the
 *		initial call, returns a tuple from the file with each call.
 *
 *		There are two distinct ways that this sort can be performed:
 *
 *		1) When the result is a single column we perform a Datum sort.
 *
 *		2) When the result contains multiple columns we perform a tuple sort.
 *
 *		We could do this by always performing a tuple sort, however sorting
 *		Datums only can be significantly faster than sorting tuples,
 *		especially when the Datums are of a pass-by-value type.
 *
 *		Conditions:
 *		  -- none.
 *
 *		Initial States:
 *		  -- the outer child is prepared to return the first tuple.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecSort(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut SortState = castNode::<SortState, _>(T_SortState, pstate);
    let estate: *mut EState;
    let dir: ScanDirection;
    let mut tuplesortstate: *mut Tuplesortstate;
    let mut slot: *mut TupleTableSlot;

    CHECK_FOR_INTERRUPTS();

    /*
     * get state info from node
     */
    SO1_printf!("ExecSort: %s\n", "entering routine");

    estate = (*node).ss.ps.state;
    dir = (*estate).es_direction;
    tuplesortstate = (*node).tuplesortstate as *mut Tuplesortstate;

    /*
     * If first time through, read all tuples from outer plan and pass them to
     * tuplesort.c. Subsequent calls just fetch tuples from tuplesort.
     */

    if !(*node).sort_Done {
        let plannode: *mut Sort = (*node).ss.ps.plan as *mut Sort;
        let outerNode: *mut PlanState;
        let tupDesc: TupleDesc;
        let mut tuplesortopts: c_int = TUPLESORT_NONE;

        SO1_printf!("ExecSort: %s\n", "sorting subplan");

        /*
         * Want to scan subplan in the forward direction while creating the
         * sorted data.
         */
        (*estate).es_direction = ForwardScanDirection;

        /*
         * Initialize tuplesort module.
         */
        SO1_printf!("ExecSort: %s\n", "calling tuplesort_begin");

        outerNode = outerPlanState(node);
        tupDesc = ExecGetResultType(outerNode);

        if (*node).randomAccess {
            tuplesortopts |= TUPLESORT_RANDOMACCESS;
        }
        if (*node).bounded {
            tuplesortopts |= TUPLESORT_ALLOWBOUNDED;
        }

        if (*node).datumSort {
            tuplesortstate = tuplesort_begin_datum(
                (*TupleDescAttr(tupDesc, 0)).atttypid,
                *(*plannode).sortOperators.add(0),
                *(*plannode).collations.add(0),
                *(*plannode).nullsFirst.add(0),
                work_mem,
                null_mut(),
                tuplesortopts,
            );
        } else {
            tuplesortstate = tuplesort_begin_heap(
                tupDesc,
                (*plannode).numCols,
                (*plannode).sortColIdx,
                (*plannode).sortOperators,
                (*plannode).collations,
                (*plannode).nullsFirst,
                work_mem,
                null_mut(),
                tuplesortopts,
            );
        }
        if (*node).bounded {
            tuplesort_set_bound(tuplesortstate, (*node).bound);
        }
        (*node).tuplesortstate = tuplesortstate as *mut core::ffi::c_void;

        /*
         * Scan the subplan and feed all the tuples to tuplesort using the
         * appropriate method based on the type of sort we're doing.
         */
        if (*node).datumSort {
            loop {
                slot = ExecProcNode(outerNode);

                if TupIsNull(slot) {
                    break;
                }
                slot_getsomeattrs(slot, 1);
                tuplesort_putdatum(
                    tuplesortstate,
                    *(*slot).tts_values.add(0),
                    *(*slot).tts_isnull.add(0),
                );
            }
        } else {
            loop {
                slot = ExecProcNode(outerNode);

                if TupIsNull(slot) {
                    break;
                }
                tuplesort_puttupleslot(tuplesortstate, slot);
            }
        }

        /*
         * Complete the sort.
         */
        tuplesort_performsort(tuplesortstate);

        /*
         * restore to user specified direction
         */
        (*estate).es_direction = dir;

        /*
         * finally set the sorted flag to true
         */
        (*node).sort_Done = true;
        (*node).bounded_Done = (*node).bounded;
        (*node).bound_Done = (*node).bound;
        if !(*node).shared_info.is_null() && (*node).am_worker {
            let si: *mut TuplesortInstrumentation;

            Assert!(IsParallelWorker());
            Assert!(ParallelWorkerNumber < (*(*node).shared_info).num_workers);
            /* &node->shared_info->sinstrument[ParallelWorkerNumber], through the flexible array member */
            si = (&raw mut (*(*node).shared_info).sinstrument)
                .cast::<TuplesortInstrumentation>()
                .offset(ParallelWorkerNumber as isize);
            tuplesort_get_stats(tuplesortstate, si);
        }
        SO1_printf!("ExecSort: %s\n", "sorting done");
    }

    SO1_printf!("ExecSort: %s\n", "retrieving tuple from tuplesort");

    slot = (*node).ss.ps.ps_ResultTupleSlot;

    /*
     * Fetch the next sorted item from the appropriate tuplesort function. For
     * datum sorts we must manage the slot ourselves and leave it clear when
     * tuplesort_getdatum returns false to indicate there are no more datums.
     * For tuple sorts, tuplesort_gettupleslot manages the slot for us and
     * empties the slot when it runs out of tuples.
     */
    if (*node).datumSort {
        ExecClearTuple(slot);
        if tuplesort_getdatum(
            tuplesortstate,
            ScanDirectionIsForward(dir),
            false,
            (*slot).tts_values.add(0),
            (*slot).tts_isnull.add(0),
            null_mut(),
        ) {
            ExecStoreVirtualTuple(slot);
        }
    } else {
        let _ = tuplesort_gettupleslot(
            tuplesortstate,
            ScanDirectionIsForward(dir),
            false,
            slot,
            null_mut(),
        );
    }

    slot
}

/* ----------------------------------------------------------------
 *		ExecInitSort
 *
 *		Creates the run-time state information for the sort node
 *		produced by the planner and initializes its outer subtree.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitSort(
    node: *mut Sort,
    estate: *mut EState,
    mut eflags: c_int,
) -> *mut SortState {
    let sortstate: *mut SortState;
    let outerTupDesc: TupleDesc;

    SO1_printf!("ExecInitSort: %s\n", "initializing sort node");

    /*
     * create state structure
     */
    sortstate = makeNode::<SortState>(T_SortState);
    (*sortstate).ss.ps.plan = node as *mut Plan;
    (*sortstate).ss.ps.state = estate;
    (*sortstate).ss.ps.ExecProcNode = Some(ExecSort);

    /*
     * We must have random access to the sort output to do backward scan or
     * mark/restore.  We also prefer to materialize the sort output if we
     * might be called on to rewind and replay it many times.
     */
    (*sortstate).randomAccess =
        (eflags & (EXEC_FLAG_REWIND | EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) != 0;

    (*sortstate).bounded = false;
    (*sortstate).sort_Done = false;
    (*sortstate).tuplesortstate = null_mut();

    /*
     * Miscellaneous initialization
     *
     * Sort nodes don't initialize their ExprContexts because they never call
     * ExecQual or ExecProject.
     */

    /*
     * initialize child nodes
     *
     * We shield the child node from the need to support REWIND, BACKWARD, or
     * MARK/RESTORE.
     */
    eflags &= !(EXEC_FLAG_REWIND | EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK);

    /* outerPlanState(sortstate) = ... */
    (*sortstate).ss.ps.lefttree = ExecInitNode(outerPlan(node), estate, eflags);

    /*
     * Initialize scan slot and type.
     */
    ExecCreateScanSlotFromOuterPlan(estate, &raw mut (*sortstate).ss, &raw const TTSOpsVirtual);

    /*
     * Initialize return slot and type. No need to initialize projection info
     * because this node doesn't do projections.
     */
    ExecInitResultTupleSlotTL(&raw mut (*sortstate).ss.ps, &raw const TTSOpsMinimalTuple);
    (*sortstate).ss.ps.ps_ProjInfo = null_mut();

    outerTupDesc = ExecGetResultType(outerPlanState(sortstate));

    /*
     * We perform a Datum sort when we're sorting just a single column by a
     * single key, otherwise we perform a tuple sort.  You might think that
     * only 1 sort key would be relevant if there's only 1 output column since
     * all keys must be on that column, but the sort keys may differ in
     * collation, and if the first key's collation is nondeterministic then
     * ignoring subsequent keys could lead to an incorrect sort order.
     */
    #[allow(clippy::needless_bool_assign)] /* as the C has it */
    if (*outerTupDesc).natts == 1 && (*node).numCols == 1 {
        (*sortstate).datumSort = true;
    } else {
        (*sortstate).datumSort = false;
    }

    SO1_printf!("ExecInitSort: %s\n", "sort node initialized");

    sortstate
}

/* ----------------------------------------------------------------
 *		ExecEndSort(node)
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndSort(node: *mut SortState) {
    SO1_printf!("ExecEndSort: %s\n", "shutting down sort node");

    /*
     * Release tuplesort resources
     */
    if !(*node).tuplesortstate.is_null() {
        tuplesort_end((*node).tuplesortstate as *mut Tuplesortstate);
    }
    (*node).tuplesortstate = null_mut();

    /*
     * shut down the subplan
     */
    ExecEndNode(outerPlanState(node));

    SO1_printf!("ExecEndSort: %s\n", "sort node shutdown");
}

/* ----------------------------------------------------------------
 *		ExecSortMarkPos
 *
 *		Calls tuplesort to save the current position in the sorted file.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSortMarkPos(node: *mut SortState) {
    /*
     * if we haven't sorted yet, just return
     */
    if !(*node).sort_Done {
        return;
    }

    tuplesort_markpos((*node).tuplesortstate as *mut Tuplesortstate);
}

/* ----------------------------------------------------------------
 *		ExecSortRestrPos
 *
 *		Calls tuplesort to restore the last saved sort file position.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSortRestrPos(node: *mut SortState) {
    /*
     * if we haven't sorted yet, just return.
     */
    if !(*node).sort_Done {
        return;
    }

    /*
     * restore the scan to the previously marked position
     */
    tuplesort_restorepos((*node).tuplesortstate as *mut Tuplesortstate);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanSort(node: *mut SortState) {
    let outerPlan: *mut PlanState = outerPlanState(node);

    /*
     * If we haven't sorted yet, just return. If outerplan's chgParam is not
     * NULL then it will be re-scanned by ExecProcNode, else no reason to
     * re-scan it at all.
     */
    if !(*node).sort_Done {
        return;
    }

    /* must drop pointer to sort result tuple */
    ExecClearTuple((*node).ss.ps.ps_ResultTupleSlot);

    /*
     * If subnode is to be rescanned then we forget previous sort results; we
     * have to re-read the subplan and re-sort.  Also must re-sort if the
     * bounded-sort parameters changed or we didn't select randomAccess.
     *
     * Otherwise we can just rewind and rescan the sorted output.
     */
    if !(*outerPlan).chgParam.is_null()
        || (*node).bounded != (*node).bounded_Done
        || (*node).bound != (*node).bound_Done
        || !(*node).randomAccess
    {
        (*node).sort_Done = false;
        tuplesort_end((*node).tuplesortstate as *mut Tuplesortstate);
        (*node).tuplesortstate = null_mut();

        /*
         * if chgParam of subnode is not null then plan will be re-scanned by
         * first ExecProcNode.
         */
        if (*outerPlan).chgParam.is_null() {
            ExecReScan(outerPlan);
        }
    } else {
        tuplesort_rescan((*node).tuplesortstate as *mut Tuplesortstate);
    }
}

/* ----------------------------------------------------------------
 *						Parallel Query Support
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		ExecSortEstimate
 *
 *		Estimate space required to propagate sort statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSortEstimate(node: *mut SortState, pcxt: *mut ParallelContext) {
    let mut size: Size;

    /* don't need this if not instrumenting or no workers */
    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = mul_size(
        (*pcxt).nworkers as Size,
        size_of::<TuplesortInstrumentation>(),
    );
    size = add_size(size, offset_of!(SharedSortInfo, sinstrument));
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/* ----------------------------------------------------------------
 *		ExecSortInitializeDSM
 *
 *		Initialize DSM space for sort statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSortInitializeDSM(node: *mut SortState, pcxt: *mut ParallelContext) {
    let size: Size;

    /* don't need this if not instrumenting or no workers */
    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = offset_of!(SharedSortInfo, sinstrument).wrapping_add(
        ((*pcxt).nworkers as Size).wrapping_mul(size_of::<TuplesortInstrumentation>()),
    );
    (*node).shared_info = shm_toc_allocate((*pcxt).toc, size) as *mut SharedSortInfo;
    /* ensure any unfilled slots will contain zeroes */
    memset((*node).shared_info as *mut core::ffi::c_void, 0, size);
    (*(*node).shared_info).num_workers = (*pcxt).nworkers;
    shm_toc_insert(
        (*pcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        (*node).shared_info as *mut core::ffi::c_void,
    );
}

/* ----------------------------------------------------------------
 *		ExecSortInitializeWorker
 *
 *		Attach worker to DSM space for sort statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSortInitializeWorker(
    node: *mut SortState,
    pwcxt: *mut ParallelWorkerContext,
) {
    (*node).shared_info = shm_toc_lookup(
        (*pwcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        true,
    ) as *mut SharedSortInfo;
    (*node).am_worker = true;
}

/* ----------------------------------------------------------------
 *		ExecSortRetrieveInstrumentation
 *
 *		Transfer sort statistics from DSM to private memory.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecSortRetrieveInstrumentation(node: *mut SortState) {
    let size: Size;
    let si: *mut SharedSortInfo;

    if (*node).shared_info.is_null() {
        return;
    }

    size = offset_of!(SharedSortInfo, sinstrument).wrapping_add(
        ((*(*node).shared_info).num_workers as Size)
            .wrapping_mul(size_of::<TuplesortInstrumentation>()),
    );
    si = palloc(size) as *mut SharedSortInfo;
    memcpy(
        si as *mut core::ffi::c_void,
        (*node).shared_info as *const core::ffi::c_void,
        size,
    );
    (*node).shared_info = si;
}
