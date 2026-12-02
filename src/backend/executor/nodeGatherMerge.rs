/*-------------------------------------------------------------------------
 *
 * nodeGatherMerge.rs
 *		Scan a plan in multiple workers, and do order-preserving merge.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeGatherMerge.rs
 *
 * Ported from nodeGatherMerge.c.
 *
 * Port notes.
 *
 * execnodes.h declares GMReaderTupleBuffer only as a struct tag (opaque in
 * the bindings, pg_sys::GMReaderTupleBuffer); the struct is defined below
 * and shadows the opaque one.  GatherMergeState.gm_tuple_buffers holds the
 * bindings' type, converted where it is read or written.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(ExecInitGatherMerge(_, _, _));
pg_check_decl!(ExecEndGatherMerge(_));
pg_check_decl!(ExecShutdownGatherMerge(_));
pg_check_decl!(ExecReScanGatherMerge(_));

/*
 * When we read tuples from workers, it's a good idea to read several at once
 * for efficiency when possible: this minimizes context-switching overhead.
 * But reading too many at a time wastes memory without improving performance.
 * We'll read up to MAX_TUPLE_STORE tuples (in addition to the first one).
 */
const MAX_TUPLE_STORE: c_int = 10;

/*
 * Pending-tuple array for each worker.  This holds additional tuples that
 * we were able to fetch from the worker, but can't process yet.  In addition,
 * this struct holds the "done" flag indicating the worker is known to have
 * no more tuples.  (We do not use this struct for the leader; we don't keep
 * any pending tuples for the leader, and the need_to_scan_locally flag serves
 * as its "done" indicator.)
 */
#[repr(C)]
struct GMReaderTupleBuffer {
    tuple: *mut MinimalTuple, /* array of length MAX_TUPLE_STORE */
    nTuples: c_int,           /* number of tuples currently stored */
    readCounter: c_int,       /* index of next tuple to extract */
    done: bool,               /* true if reader is known exhausted */
}

/* Layout of the C's struct, from a C program built against 19.0's headers */
const _: () = {
    assert!(size_of::<GMReaderTupleBuffer>() == 24);
    assert!(offset_of!(GMReaderTupleBuffer, tuple) == 0);
    assert!(offset_of!(GMReaderTupleBuffer, nTuples) == 8);
    assert!(offset_of!(GMReaderTupleBuffer, readCounter) == 12);
    assert!(offset_of!(GMReaderTupleBuffer, done) == 16);
};

/* gm_state->gm_tuple_buffers, as the struct defined above */
#[inline(always)]
unsafe fn gm_tuple_buffers(gm_state: *mut GatherMergeState) -> *mut GMReaderTupleBuffer {
    (*gm_state).gm_tuple_buffers.cast::<GMReaderTupleBuffer>()
}

/* ----------------------------------------------------------------
 *		ExecInitGather
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitGatherMerge(
    node: *mut GatherMerge,
    estate: *mut EState,
    eflags: c_int,
) -> *mut GatherMergeState {
    let gm_state: *mut GatherMergeState;
    let outerNode: *mut Plan;
    let tupDesc: TupleDesc;

    /* Gather merge node doesn't have innerPlan node. */
    Assert!(innerPlan(node).is_null());

    /*
     * create state structure
     */
    gm_state = makeNode::<GatherMergeState>(T_GatherMergeState);
    (*gm_state).ps.plan = node as *mut Plan;
    (*gm_state).ps.state = estate;
    (*gm_state).ps.ExecProcNode = Some(ExecGatherMerge);

    (*gm_state).initialized = false;
    (*gm_state).gm_initialized = false;
    (*gm_state).tuples_needed = -1;

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*gm_state).ps);

    /*
     * GatherMerge doesn't support checking a qual (it's always more efficient
     * to do it in the child node).
     */
    Assert!((*node).plan.qual.is_null());

    /*
     * now initialize outer plan
     */
    outerNode = outerPlan(node);
    /* outerPlanState(gm_state) = ExecInitNode(outerNode, estate, eflags); */
    (*gm_state).ps.lefttree = ExecInitNode(outerNode, estate, eflags);

    /*
     * Leader may access ExecProcNode result directly (if
     * need_to_scan_locally), or from workers via tuple queue.  So we can't
     * trivially rely on the slot type being fixed for expressions evaluated
     * within this node.
     */
    (*gm_state).ps.outeropsset = true;
    (*gm_state).ps.outeropsfixed = false;

    /*
     * Store the tuple descriptor into gather merge state, so we can use it
     * while initializing the gather merge slots.
     */
    tupDesc = ExecGetResultType(outerPlanState(gm_state));
    (*gm_state).tupDesc = tupDesc;

    /*
     * Initialize result type and projection.
     */
    ExecInitResultTypeTL(&raw mut (*gm_state).ps);
    ExecConditionalAssignProjectionInfo(&raw mut (*gm_state).ps, tupDesc, OUTER_VAR);

    /*
     * Without projections result slot type is not trivially known, see
     * comment above.
     */
    if (*gm_state).ps.ps_ProjInfo.is_null() {
        (*gm_state).ps.resultopsset = true;
        (*gm_state).ps.resultopsfixed = false;
    }

    /*
     * initialize sort-key information
     */
    if (*node).numCols != 0 {
        let mut i: c_int;

        (*gm_state).gm_nkeys = (*node).numCols;
        (*gm_state).gm_sortkeys = palloc0_array::<SortSupportData>((*node).numCols as Size);

        i = 0;
        while i < (*node).numCols {
            let sortKey: SortSupport = (*gm_state).gm_sortkeys.add(i as usize);

            (*sortKey).ssup_cxt = CurrentMemoryContext;
            (*sortKey).ssup_collation = *(*node).collations.add(i as usize);
            (*sortKey).ssup_nulls_first = *(*node).nullsFirst.add(i as usize);
            (*sortKey).ssup_attno = *(*node).sortColIdx.add(i as usize);

            /*
             * We don't perform abbreviated key conversion here, for the same
             * reasons that it isn't used in MergeAppend
             */
            (*sortKey).abbreviate = false;

            PrepareSortSupportFromOrderingOp(*(*node).sortOperators.add(i as usize), sortKey);
            i += 1;
        }
    }

    /* Now allocate the workspace for gather merge */
    gather_merge_setup(gm_state);

    gm_state
}

/* ----------------------------------------------------------------
 *		ExecGatherMerge(node)
 *
 *		Scans the relation via multiple workers and returns
 *		the next qualifying tuple.
 * ----------------------------------------------------------------
 */
unsafe extern "C" fn ExecGatherMerge(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut GatherMergeState =
        castNode::<GatherMergeState, PlanState>(T_GatherMergeState, pstate);
    let slot: *mut TupleTableSlot;
    let econtext: *mut ExprContext;

    CHECK_FOR_INTERRUPTS();

    /*
     * As with Gather, we don't launch workers until this node is actually
     * executed.
     */
    if !(*node).initialized {
        let estate: *mut EState = (*node).ps.state;
        let gm: *mut GatherMerge = castNode::<GatherMerge, Plan>(T_GatherMerge, (*node).ps.plan);

        /*
         * Sometimes we might have to run without parallelism; but if parallel
         * mode is active then we can try to fire up some workers.
         */
        if (*gm).num_workers > 0 && (*estate).es_use_parallel_mode {
            let pcxt: *mut ParallelContext;

            /* Initialize, or re-initialize, shared state needed by workers. */
            if (*node).pei.is_null() {
                (*node).pei = ExecInitParallelPlan(
                    outerPlanState(node),
                    estate,
                    (*gm).initParam,
                    (*gm).num_workers,
                    (*node).tuples_needed,
                );
            } else {
                ExecParallelReinitialize(outerPlanState(node), (*node).pei, (*gm).initParam);
            }

            /* Try to launch workers. */
            pcxt = (*(*node).pei).pcxt;
            LaunchParallelWorkers(pcxt);
            /* We save # workers launched for the benefit of EXPLAIN */
            (*node).nworkers_launched = (*pcxt).nworkers_launched;

            /*
             * Count number of workers originally wanted and actually
             * launched.
             */
            (*estate).es_parallel_workers_to_launch = (*estate)
                .es_parallel_workers_to_launch
                .wrapping_add((*pcxt).nworkers_to_launch);
            (*estate).es_parallel_workers_launched = (*estate)
                .es_parallel_workers_launched
                .wrapping_add((*pcxt).nworkers_launched);

            /* Set up tuple queue readers to read the results. */
            if (*pcxt).nworkers_launched > 0 {
                ExecParallelCreateReaders((*node).pei);
                /* Make a working array showing the active readers */
                (*node).nreaders = (*pcxt).nworkers_launched;
                (*node).reader = palloc(
                    ((*node).nreaders as Size).wrapping_mul(size_of::<*mut TupleQueueReader>()),
                ) as *mut *mut TupleQueueReader;
                memcpy(
                    (*node).reader as *mut c_void,
                    (*(*node).pei).reader as *const c_void,
                    ((*node).nreaders as Size).wrapping_mul(size_of::<*mut TupleQueueReader>()),
                );
            } else {
                /* No workers?	Then never mind. */
                (*node).nreaders = 0;
                (*node).reader = null_mut();
            }
        }

        /* allow leader to participate if enabled or no choice */
        if parallel_leader_participation || (*node).nreaders == 0 {
            (*node).need_to_scan_locally = true;
        }
        (*node).initialized = true;
    }

    /*
     * Reset per-tuple memory context to free any expression evaluation
     * storage allocated in the previous tuple cycle.
     */
    econtext = (*node).ps.ps_ExprContext;
    ResetExprContext(econtext);

    /*
     * Get next tuple, either from one of our workers, or by running the plan
     * ourselves.
     */
    slot = gather_merge_getnext(node);
    if TupIsNull(slot) {
        return null_mut();
    }

    /* If no projection is required, we're done. */
    if (*node).ps.ps_ProjInfo.is_null() {
        return slot;
    }

    /*
     * Form the result tuple using ExecProject(), and return it.
     */
    (*econtext).ecxt_outertuple = slot;
    ExecProject((*node).ps.ps_ProjInfo)
}

/* ----------------------------------------------------------------
 *		ExecEndGatherMerge
 *
 *		frees any storage allocated through C routines.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndGatherMerge(node: *mut GatherMergeState) {
    ExecEndNode(outerPlanState(node)); /* let children clean up first */
    ExecShutdownGatherMerge(node);
}

/* ----------------------------------------------------------------
 *		ExecShutdownGatherMerge
 *
 *		Destroy the setup for parallel workers including parallel context.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecShutdownGatherMerge(node: *mut GatherMergeState) {
    ExecShutdownGatherMergeWorkers(node);

    /* Now destroy the parallel context. */
    if !(*node).pei.is_null() {
        ExecParallelCleanup((*node).pei);
        (*node).pei = null_mut();
    }
}

/* ----------------------------------------------------------------
 *		ExecShutdownGatherMergeWorkers
 *
 *		Stop all the parallel workers.
 * ----------------------------------------------------------------
 */
unsafe fn ExecShutdownGatherMergeWorkers(node: *mut GatherMergeState) {
    if !(*node).pei.is_null() {
        ExecParallelFinish((*node).pei);
    }

    /* Flush local copy of reader array */
    if !(*node).reader.is_null() {
        pfree((*node).reader as *mut c_void);
    }
    (*node).reader = null_mut();
}

/* ----------------------------------------------------------------
 *		ExecReScanGatherMerge
 *
 *		Prepare to re-scan the result of a GatherMerge.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanGatherMerge(node: *mut GatherMergeState) {
    let gm: *mut GatherMerge = (*node).ps.plan as *mut GatherMerge;
    let outerPlan: *mut PlanState = outerPlanState(node);

    /* Make sure any existing workers are gracefully shut down */
    ExecShutdownGatherMergeWorkers(node);

    /* Free any unused tuples, so we don't leak memory across rescans */
    gather_merge_clear_tuples(node);

    /* Mark node so that shared state will be rebuilt at next call */
    (*node).initialized = false;
    (*node).gm_initialized = false;

    /*
     * Set child node's chgParam to tell it that the next scan might deliver a
     * different set of rows within the leader process.  (The overall rowset
     * shouldn't change, but the leader process's subset might; hence nodes
     * between here and the parallel table scan node mustn't optimize on the
     * assumption of an unchanging rowset.)
     */
    if (*gm).rescan_param >= 0 {
        (*outerPlan).chgParam = bms_add_member((*outerPlan).chgParam, (*gm).rescan_param);
    }

    /*
     * If chgParam of subnode is not null then plan will be re-scanned by
     * first ExecProcNode.  Note: because this does nothing if we have a
     * rescan_param, it's currently guaranteed that parallel-aware child nodes
     * will not see a ReScan call until after they get a ReInitializeDSM call.
     * That ordering might not be something to rely on, though.  A good rule
     * of thumb is that ReInitializeDSM should reset only shared state, ReScan
     * should reset only local state, and anything that depends on both of
     * those steps being finished must wait until the first ExecProcNode call.
     */
    if (*outerPlan).chgParam.is_null() {
        ExecReScan(outerPlan);
    }
}

/*
 * Set up the data structures that we'll need for Gather Merge.
 *
 * We allocate these once on the basis of gm->num_workers, which is an
 * upper bound for the number of workers we'll actually have.  During
 * a rescan, we reset the structures to empty.  This approach simplifies
 * not leaking memory across rescans.
 *
 * In the gm_slots[] array, index 0 is for the leader, and indexes 1 to n
 * are for workers.  The values placed into gm_heap correspond to indexes
 * in gm_slots[].  The gm_tuple_buffers[] array, however, is indexed from
 * 0 to n-1; it has no entry for the leader.
 */
unsafe fn gather_merge_setup(gm_state: *mut GatherMergeState) {
    let gm: *mut GatherMerge = castNode::<GatherMerge, Plan>(T_GatherMerge, (*gm_state).ps.plan);
    let nreaders: c_int = (*gm).num_workers;
    let mut i: c_int;

    /*
     * Allocate gm_slots for the number of workers + one more slot for leader.
     * Slot 0 is always for the leader.  Leader always calls ExecProcNode() to
     * read the tuple, and then stores it directly into its gm_slots entry.
     * For other slots, code below will call ExecInitExtraTupleSlot() to
     * create a slot for the worker's results.  Note that during any single
     * scan, we might have fewer than num_workers available workers, in which
     * case the extra array entries go unused.
     */
    (*gm_state).gm_slots =
        palloc0(((nreaders + 1) as Size).wrapping_mul(size_of::<*mut TupleTableSlot>()))
            as *mut *mut TupleTableSlot;

    /* Allocate the tuple slot and tuple array for each worker */
    (*gm_state).gm_tuple_buffers =
        (palloc0((nreaders as Size).wrapping_mul(size_of::<GMReaderTupleBuffer>()))
            as *mut GMReaderTupleBuffer)
            .cast::<pg_sys::GMReaderTupleBuffer>();

    i = 0;
    while i < nreaders {
        /* Allocate the tuple array with length MAX_TUPLE_STORE */
        (*gm_tuple_buffers(gm_state).add(i as usize)).tuple =
            palloc0_array::<MinimalTuple>(MAX_TUPLE_STORE as Size);

        /* Initialize tuple slot for worker */
        *(*gm_state).gm_slots.add((i + 1) as usize) = ExecInitExtraTupleSlot(
            (*gm_state).ps.state,
            (*gm_state).tupDesc,
            &raw const TTSOpsMinimalTuple,
        );
        i += 1;
    }

    /* Allocate the resources for the merge */
    (*gm_state).gm_heap = binaryheap_allocate(
        nreaders + 1,
        Some(heap_compare_slots),
        gm_state as *mut c_void,
    );
}

/*
 * Initialize the Gather Merge.
 *
 * Reset data structures to ensure they're empty.  Then pull at least one
 * tuple from leader + each worker (or set its "done" indicator), and set up
 * the heap.
 */
unsafe fn gather_merge_init(gm_state: *mut GatherMergeState) {
    let nreaders: c_int = (*gm_state).nreaders;
    let mut nowait: bool = true;
    let mut i: c_int;

    /* Assert that gather_merge_setup made enough space */
    Assert!(
        nreaders
            <= (*castNode::<GatherMerge, Plan>(T_GatherMerge, (*gm_state).ps.plan)).num_workers
    );

    /* Reset leader's tuple slot to empty */
    *(*gm_state).gm_slots = null_mut();

    /* Reset the tuple slot and tuple array for each worker */
    i = 0;
    while i < nreaders {
        /* Reset tuple array to empty */
        (*gm_tuple_buffers(gm_state).add(i as usize)).nTuples = 0;
        (*gm_tuple_buffers(gm_state).add(i as usize)).readCounter = 0;
        /* Reset done flag to not-done */
        (*gm_tuple_buffers(gm_state).add(i as usize)).done = false;
        /* Ensure output slot is empty */
        ExecClearTuple(*(*gm_state).gm_slots.add((i + 1) as usize));
        i += 1;
    }

    /* Reset binary heap to empty */
    binaryheap_reset((*gm_state).gm_heap);

    /*
     * First, try to read a tuple from each worker (including leader) in
     * nowait mode.  After this, if not all workers were able to produce a
     * tuple (or a "done" indication), then re-read from remaining workers,
     * this time using wait mode.  Add all live readers (those producing at
     * least one tuple) to the heap.
     */
    'reread: loop {
        i = 0;
        while i <= nreaders {
            CHECK_FOR_INTERRUPTS();

            /* skip this source if already known done */
            if if i == 0 {
                (*gm_state).need_to_scan_locally
            } else {
                !(*gm_tuple_buffers(gm_state).add((i - 1) as usize)).done
            } {
                if TupIsNull(*(*gm_state).gm_slots.add(i as usize)) {
                    /* Don't have a tuple yet, try to get one */
                    if gather_merge_readnext(gm_state, i, nowait) {
                        binaryheap_add_unordered((*gm_state).gm_heap, Int32GetDatum(i));
                    }
                } else {
                    /*
                     * We already got at least one tuple from this worker, but
                     * might as well see if it has any more ready by now.
                     */
                    load_tuple_array(gm_state, i);
                }
            }
            i += 1;
        }

        /* need not recheck leader, since nowait doesn't matter for it */
        i = 1;
        while i <= nreaders {
            if !(*gm_tuple_buffers(gm_state).add((i - 1) as usize)).done
                && TupIsNull(*(*gm_state).gm_slots.add(i as usize))
            {
                nowait = false;
                /* goto reread; */
                continue 'reread;
            }
            i += 1;
        }

        break;
    }

    /* Now heapify the heap. */
    binaryheap_build((*gm_state).gm_heap);

    (*gm_state).gm_initialized = true;
}

/*
 * Clear out the tuple table slot, and any unused pending tuples,
 * for each gather merge input.
 */
unsafe fn gather_merge_clear_tuples(gm_state: *mut GatherMergeState) {
    let mut i: c_int;

    i = 0;
    while i < (*gm_state).nreaders {
        let tuple_buffer: *mut GMReaderTupleBuffer = gm_tuple_buffers(gm_state).add(i as usize);

        while (*tuple_buffer).readCounter < (*tuple_buffer).nTuples {
            let readCounter: c_int = (*tuple_buffer).readCounter;
            (*tuple_buffer).readCounter += 1;
            pfree(*(*tuple_buffer).tuple.add(readCounter as usize) as *mut c_void);
        }

        ExecClearTuple(*(*gm_state).gm_slots.add((i + 1) as usize));
        i += 1;
    }
}

/*
 * Read the next tuple for gather merge.
 *
 * Fetch the sorted tuple out of the heap.
 */
unsafe fn gather_merge_getnext(gm_state: *mut GatherMergeState) -> *mut TupleTableSlot {
    let mut i: c_int;

    if !(*gm_state).gm_initialized {
        /*
         * First time through: pull the first tuple from each participant, and
         * set up the heap.
         */
        gather_merge_init(gm_state);
    } else {
        /*
         * Otherwise, pull the next tuple from whichever participant we
         * returned from last time, and reinsert that participant's index into
         * the heap, because it might now compare differently against the
         * other elements of the heap.
         */
        i = DatumGetInt32(binaryheap_first((*gm_state).gm_heap));

        if gather_merge_readnext(gm_state, i, false) {
            binaryheap_replace_first((*gm_state).gm_heap, Int32GetDatum(i));
        } else {
            /* reader exhausted, remove it from heap */
            let _ = binaryheap_remove_first((*gm_state).gm_heap);
        }
    }

    if binaryheap_empty((*gm_state).gm_heap) {
        /* All the queues are exhausted, and so is the heap */
        gather_merge_clear_tuples(gm_state);
        null_mut()
    } else {
        /* Return next tuple from whichever participant has the leading one */
        i = DatumGetInt32(binaryheap_first((*gm_state).gm_heap));
        *(*gm_state).gm_slots.add(i as usize)
    }
}

/*
 * Read tuple(s) for given reader in nowait mode, and load into its tuple
 * array, until we have MAX_TUPLE_STORE of them or would have to block.
 */
unsafe fn load_tuple_array(gm_state: *mut GatherMergeState, reader: c_int) {
    let tuple_buffer: *mut GMReaderTupleBuffer;
    let mut i: c_int;

    /* Don't do anything if this is the leader. */
    if reader == 0 {
        return;
    }

    tuple_buffer = gm_tuple_buffers(gm_state).add((reader - 1) as usize);

    /* If there's nothing in the array, reset the counters to zero. */
    if (*tuple_buffer).nTuples == (*tuple_buffer).readCounter {
        (*tuple_buffer).readCounter = 0;
        (*tuple_buffer).nTuples = (*tuple_buffer).readCounter;
    }

    /* Try to fill additional slots in the array. */
    i = (*tuple_buffer).nTuples;
    while i < MAX_TUPLE_STORE {
        let tuple: MinimalTuple;

        tuple = gm_readnext_tuple(gm_state, reader, true, &raw mut (*tuple_buffer).done);
        if tuple.is_null() {
            break;
        }
        *(*tuple_buffer).tuple.add(i as usize) = tuple;
        (*tuple_buffer).nTuples += 1;
        i += 1;
    }
}

/*
 * Store the next tuple for a given reader into the appropriate slot.
 *
 * Returns true if successful, false if not (either reader is exhausted,
 * or we didn't want to wait for a tuple).  Sets done flag if reader
 * is found to be exhausted.
 */
unsafe fn gather_merge_readnext(
    gm_state: *mut GatherMergeState,
    reader: c_int,
    nowait: bool,
) -> bool {
    let tuple_buffer: *mut GMReaderTupleBuffer;
    let tup: MinimalTuple;

    /*
     * If we're being asked to generate a tuple from the leader, then we just
     * call ExecProcNode as normal to produce one.
     */
    if reader == 0 {
        if (*gm_state).need_to_scan_locally {
            let outerPlan: *mut PlanState = outerPlanState(gm_state);
            let outerTupleSlot: *mut TupleTableSlot;
            let estate: *mut EState = (*gm_state).ps.state;

            /* Install our DSA area while executing the plan. */
            (*estate).es_query_dsa = if !(*gm_state).pei.is_null() {
                (*(*gm_state).pei).area
            } else {
                null_mut()
            };
            outerTupleSlot = ExecProcNode(outerPlan);
            (*estate).es_query_dsa = null_mut();

            if !TupIsNull(outerTupleSlot) {
                *(*gm_state).gm_slots = outerTupleSlot;
                return true;
            }
            /* need_to_scan_locally serves as "done" flag for leader */
            (*gm_state).need_to_scan_locally = false;
        }
        return false;
    }

    /* Otherwise, check the state of the relevant tuple buffer. */
    tuple_buffer = gm_tuple_buffers(gm_state).add((reader - 1) as usize);

    if (*tuple_buffer).nTuples > (*tuple_buffer).readCounter {
        /* Return any tuple previously read that is still buffered. */
        let readCounter: c_int = (*tuple_buffer).readCounter;
        (*tuple_buffer).readCounter += 1;
        tup = *(*tuple_buffer).tuple.add(readCounter as usize);
    } else if (*tuple_buffer).done {
        /* Reader is known to be exhausted. */
        return false;
    } else {
        /* Read and buffer next tuple. */
        tup = gm_readnext_tuple(gm_state, reader, nowait, &raw mut (*tuple_buffer).done);
        if tup.is_null() {
            return false;
        }

        /*
         * Attempt to read more tuples in nowait mode and store them in the
         * pending-tuple array for the reader.
         */
        load_tuple_array(gm_state, reader);
    }

    Assert!(!tup.is_null());

    /* Build the TupleTableSlot for the given tuple */
    ExecStoreMinimalTuple(
        tup, /* tuple to store */
        *(*gm_state).gm_slots.add(reader as usize), /* slot in which to
              * store the tuple */
        true, /* pfree tuple when done with it */
    );

    true
}

/*
 * Attempt to read a tuple from given worker.
 */
unsafe fn gm_readnext_tuple(
    gm_state: *mut GatherMergeState,
    nreader: c_int,
    nowait: bool,
    done: *mut bool,
) -> MinimalTuple {
    let reader: *mut TupleQueueReader;
    let tup: MinimalTuple;

    /* Check for async events, particularly messages from workers. */
    CHECK_FOR_INTERRUPTS();

    /*
     * Attempt to read a tuple.
     *
     * Note that TupleQueueReaderNext will just return NULL for a worker which
     * fails to initialize.  We'll treat that worker as having produced no
     * tuples; WaitForParallelWorkersToFinish will error out when we get
     * there.
     */
    reader = *(*gm_state).reader.add((nreader - 1) as usize);
    tup = TupleQueueReaderNext(reader, nowait, done);

    /*
     * Since we'll be buffering these across multiple calls, we need to make a
     * copy.
     */
    if !tup.is_null() {
        heap_copy_minimal_tuple(tup, 0)
    } else {
        null_mut()
    }
}

/*
 * We have one slot for each item in the heap array.  We use SlotNumber
 * to store slot indexes.  This doesn't actually provide any formal
 * type-safety, but it makes the code more self-documenting.
 */
type SlotNumber = int32;

/*
 * Compare the tuples in the two given slots.
 */
unsafe extern "C" fn heap_compare_slots(a: Datum, b: Datum, arg: *mut c_void) -> int32 {
    let node: *mut GatherMergeState = arg as *mut GatherMergeState;
    let slot1: SlotNumber = DatumGetInt32(a);
    let slot2: SlotNumber = DatumGetInt32(b);

    let s1: *mut TupleTableSlot = *(*node).gm_slots.add(slot1 as usize);
    let s2: *mut TupleTableSlot = *(*node).gm_slots.add(slot2 as usize);
    let mut nkey: c_int;

    Assert!(!TupIsNull(s1));
    Assert!(!TupIsNull(s2));

    nkey = 0;
    while nkey < (*node).gm_nkeys {
        let sortKey: SortSupport = (*node).gm_sortkeys.add(nkey as usize);
        let attno: AttrNumber = (*sortKey).ssup_attno;
        let datum1: Datum;
        let datum2: Datum;
        let mut isNull1: bool = false;
        let mut isNull2: bool = false;
        let mut compare: c_int;

        datum1 = slot_getattr(s1, attno as c_int, &raw mut isNull1);
        datum2 = slot_getattr(s2, attno as c_int, &raw mut isNull2);

        compare = ApplySortComparator(datum1, isNull1, datum2, isNull2, sortKey);
        if compare != 0 {
            INVERT_COMPARE_RESULT(&raw mut compare);
            return compare;
        }
        nkey += 1;
    }
    0
}
