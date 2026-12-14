/*-------------------------------------------------------------------------
 *
 * nodeHash.rs
 *	  Routines to hash relations for hashjoin
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeHash.rs
 *
 * Ported from nodeHash.c.
 *
 * See note on parallelism in nodeHashjoin.c.
 *
 *-------------------------------------------------------------------------
 */
/*
 * INTERFACE ROUTINES
 *		MultiExecHash	- generate an in-memory hash table of the relation
 *		ExecInitHash	- initialize node and subnodes
 *		ExecEndHash		- shutdown node and subnodes
 */

use core::ffi::{c_char, c_int, c_long, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{INT_MAX, SIZE_MAX, ceil, memcpy, memset};
use pg_sys::*;

use crate::execGrouping::fast_int_hash;

pg_check_decl!(MultiExecHash(_));
pg_check_decl!(ExecInitHash(_, _, _));
pg_check_decl!(ExecEndHash(_));
pg_check_decl!(ExecHashTableCreate(_));
pg_check_decl!(ExecChooseHashTableSize(_, _, _, _, _, _, _, _, _));
pg_check_decl!(ExecHashTableDestroy(_));
pg_check_decl!(ExecHashTableInsert(_, _, _));
pg_check_decl!(ExecParallelHashTableInsert(_, _, _));
pg_check_decl!(ExecParallelHashTableInsertCurrentBatch(_, _, _));
pg_check_decl!(ExecHashGetBucketAndBatch(_, _, _, _));
pg_check_decl!(ExecScanHashBucket(_, _));
pg_check_decl!(ExecParallelScanHashBucket(_, _));
pg_check_decl!(ExecPrepHashTableForUnmatched(_));
pg_check_decl!(ExecParallelPrepHashTableForUnmatched(_));
pg_check_decl!(ExecScanHashTableForUnmatched(_, _));
pg_check_decl!(ExecParallelScanHashTableForUnmatched(_, _));
pg_check_decl!(ExecHashTableReset(_));
pg_check_decl!(ExecHashTableResetMatchFlags(_));
pg_check_decl!(ExecReScanHash(_));
pg_check_decl!(ExecHashGetSkewBucket(_, _));
pg_check_decl!(ExecHashBuildNullTupleStore(_));
pg_check_decl!(ExecHashEstimate(_, _));
pg_check_decl!(ExecHashInitializeDSM(_, _));
pg_check_decl!(ExecHashInitializeWorker(_, _));
pg_check_decl!(ExecShutdownHash(_));
pg_check_decl!(ExecHashRetrieveInstrumentation(_));
pg_check_decl!(ExecHashAccumInstrumentation(_, _));
pg_check_decl!(ExecParallelHashTableAlloc(_, _));
pg_check_decl!(ExecHashTableDetachBatch(_));
pg_check_decl!(ExecHashTableDetach(_));
pg_check_decl!(ExecParallelHashTableSetCurrentBatch(_, _));
pg_check_decl!(get_hash_memory_limit());

/* ----------------------------------------------------------------
 *		ExecHash
 *
 *		stub for pro forma compliance
 * ----------------------------------------------------------------
 */
#[allow(unused_variables)]
unsafe extern "C" fn ExecHash(pstate: *mut PlanState) -> *mut TupleTableSlot {
    pg_func!(ExecHash);
    elog!(
        ERROR,
        "Hash node does not support ExecProcNode call convention"
    );
    /* return NULL; is unreachable: elog(ERROR) does not return */
}

/*
 * PERF: a fast path for a join on one built-in integer key.
 *
 * 19.0 computes each tuple's hash value by running an ExprState (a fetch, a
 * call of the type's hash function through fmgr), and tests each candidate
 * inner tuple of the right hash value by storing it in hj_HashTupleSlot and
 * running the hash clauses' ExprState (two fetches, a deform, a call of the
 * equality function through fmgr).  ExecHashJoinFastInit (nodeHashjoin.rs)
 * fills this in when the join has one hash clause, a strict operator whose
 * keys are plain Vars of a built-in integer type hashed by hashint2,
 * hashint4, hashoid or hashint8 (found by OID): then the hash values are
 * computed directly, fast_int_hash giving what the function gives and a NULL
 * key giving what EEOP_HASHDATUM_FIRST_STRICT gives (a NULL result, value
 * 0).  When the operator's function is int2eq, int4eq, int8eq or oideq (by
 * OID) and the inner key is at a fixed offset, a candidate inner tuple
 * without NULLs is compared directly too; only a match is stored in
 * hj_HashTupleSlot, as 19.0 leaves it for the join's quals and projection.
 * None of these functions allocates, raises an error or has side effects.
 *
 * The state lives after HashJoinTableData in the same allocation, which
 * only ExecHashTableCreate makes.  It keeps the chunk in the same size class
 * (sizeof(HashJoinTableData) is 240; with these 8 bytes there is still room
 * for the sentinel byte of a MEMORY_CONTEXT_CHECKING build).
 */
#[repr(C)]
pub(crate) struct HashJoinFast {
    /* outer key's attribute number in the outer tuple; 0: no fast path */
    pub(crate) outer_attno: AttrNumber,
    /* inner key's attribute number in the inner tuple */
    pub(crate) inner_attno: AttrNumber,
    /* fast_int_hash's width for each side's hash function */
    pub(crate) outer_width: uint8,
    pub(crate) inner_width: uint8,
    /* width of the equality function's arguments; 0: no fast comparison */
    pub(crate) eq_width: uint8,
    /* offset of the inner key from the start of the tuple's data */
    pub(crate) inner_off: uint8,
}

const _: () = {
    assert!(size_of::<HashJoinTableData>() == 240);
    assert!(size_of::<HashJoinFast>() == 8);
    assert!(core::mem::align_of::<HashJoinFast>() <= 8);
};

#[inline(always)]
pub(crate) unsafe fn HashJoinTableFast(hashtable: HashJoinTable) -> *mut HashJoinFast {
    hashtable
        .cast::<c_char>()
        .add(size_of::<HashJoinTableData>())
        .cast::<HashJoinFast>()
}

/* no fast path */
pub(crate) unsafe fn HashJoinFastReset(hashtable: HashJoinTable) {
    let fast: *mut HashJoinFast = HashJoinTableFast(hashtable);

    (*fast).outer_attno = 0;
    (*fast).inner_attno = 0;
    (*fast).outer_width = 0;
    (*fast).inner_width = 0;
    (*fast).eq_width = 0;
    (*fast).inner_off = 0;
}

/* ----------------------------------------------------------------
 *		MultiExecHash
 *
 *		build hash table for hashjoin, doing partitioning if more
 *		than one batch is required.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MultiExecHash(node: *mut HashState) -> *mut Node {
    /* must provide our own instrumentation support */
    if !(*node).ps.instrument.is_null() {
        InstrStartNode((*node).ps.instrument);
    }

    if !(*node).parallel_state.is_null() {
        MultiExecParallelHash(node);
    } else {
        MultiExecPrivateHash(node);
    }

    /* must provide our own instrumentation support */
    if !(*node).ps.instrument.is_null() {
        InstrStopNode((*node).ps.instrument, (*(*node).hashtable).reportTuples);
    }

    /*
     * We do not return the hash table directly because it's not a subtype of
     * Node, and so would violate the MultiExecProcNode API.  Instead, our
     * parent Hashjoin node is expected to know how to fish it out of our node
     * state.  Ugly but not really worth cleaning up, since Hashjoin knows
     * quite a bit more about Hash besides that.
     */
    null_mut()
}

/* ----------------------------------------------------------------
 *		MultiExecPrivateHash
 *
 *		parallel-oblivious version, building a backend-private
 *		hash table and (if necessary) batch files.
 * ----------------------------------------------------------------
 */
unsafe fn MultiExecPrivateHash(node: *mut HashState) {
    let outerNode: *mut PlanState;
    let hashtable: HashJoinTable;
    let mut slot: *mut TupleTableSlot;
    let econtext: *mut ExprContext;
    let mut nullTuples: f64 = 0.0;
    /* PERF: see HashJoinFast */
    let fast: *const HashJoinFast;
    /* PERF: tuples whose link into their bucket is deferred */
    let mut pending: HashPending = HashPending {
        n: 0,
        head: 0,
        tuples: [null_mut(); HASH_PENDING],
        bucketnos: [0; HASH_PENDING],
    };

    /*
     * get state info from node
     */
    outerNode = outerPlanState(node);
    hashtable = (*node).hashtable;
    fast = HashJoinTableFast(hashtable);

    /*
     * set expression context
     */
    econtext = (*node).ps.ps_ExprContext;

    /*
     * Get all tuples from the node below the Hash node and insert the
     * potentially-matchable ones into the hash table (or temp files).  Tuples
     * that can't possibly match because they have null join keys are dumped
     * into a separate tuplestore, or just summarily discarded if we don't
     * need to emit them with null-extension.
     */
    loop {
        let mut isnull: bool = false;
        let hashdatum: Datum;

        slot = ExecProcNode(outerNode);
        if TupIsNull(slot) {
            break;
        }
        /* We have to compute the hash value */
        (*econtext).ecxt_outertuple = slot;

        ResetExprContext(econtext);

        if (*fast).inner_attno != 0 {
            /* PERF: hash_expr computed directly; see HashJoinFast */
            let d: Datum = slot_getattr(slot, (*fast).inner_attno as c_int, &raw mut isnull);

            hashdatum = if isnull {
                0 as Datum
            } else {
                UInt32GetDatum(fast_int_hash((*fast).inner_width, d))
            };
        } else {
            hashdatum = ExecEvalExprSwitchContext((*node).hash_expr, econtext, &raw mut isnull);
        }

        if !isnull {
            /* normal case with a non-null join key */
            let hashvalue: uint32 = DatumGetUInt32(hashdatum);
            let bucketNumber: c_int;

            bucketNumber = ExecHashGetSkewBucket(hashtable, hashvalue);
            if bucketNumber != INVALID_SKEW_BUCKET_NO {
                /* It's a skew tuple, so put it into that hash table */
                /* PERF: link the deferred tuples first; see HashPending */
                HashPendingFlush(hashtable, &raw mut pending);
                ExecHashSkewTableInsert(hashtable, slot, hashvalue, bucketNumber);
            } else {
                /* Not subject to skew optimization, so insert normally */
                /*
                 * PERF: ExecHashTableInsert, with the link into the bucket
                 * deferred when it can be; see HashPending.
                 */
                if !ExecHashTableInsertVirtual(hashtable, slot, hashvalue, &raw mut pending) {
                    HashPendingFlush(hashtable, &raw mut pending);
                    ExecHashTableInsert(hashtable, slot, hashvalue);
                }
            }
            (*hashtable).totalTuples += 1.0;
        } else if (*node).keep_null_tuples {
            /* null join key, but we must save tuple to be emitted later */
            if (*node).null_tuple_store.is_null() {
                (*node).null_tuple_store = ExecHashBuildNullTupleStore(hashtable);
            }
            tuplestore_puttupleslot((*node).null_tuple_store, slot);
            nullTuples += 1.0;
        }
        /* else we can discard the tuple immediately */
    }

    /* PERF: link the deferred tuples; see HashPending */
    HashPendingFlush(hashtable, &raw mut pending);

    /* resize the hash table if needed (NTUP_PER_BUCKET exceeded) */
    if (*hashtable).nbuckets != (*hashtable).nbuckets_optimal {
        ExecHashIncreaseNumBuckets(hashtable);
    }

    /* Account for the buckets in spaceUsed (reported in EXPLAIN ANALYZE) */
    (*hashtable).spaceUsed = (*hashtable)
        .spaceUsed
        .wrapping_add(((*hashtable).nbuckets as usize).wrapping_mul(size_of::<HashJoinTuple>()));
    if (*hashtable).spaceUsed > (*hashtable).spacePeak {
        (*hashtable).spacePeak = (*hashtable).spaceUsed;
    }

    /* Report total number of tuples output (but not those discarded) */
    (*hashtable).reportTuples = (*hashtable).totalTuples + nullTuples;
}

/* ----------------------------------------------------------------
 *		MultiExecParallelHash
 *
 *		parallel-aware version, building a shared hash table and
 *		(if necessary) batch files using the combined effort of
 *		a set of co-operating backends.
 * ----------------------------------------------------------------
 */
unsafe fn MultiExecParallelHash(node: *mut HashState) {
    let pstate: *mut ParallelHashJoinState;
    let outerNode: *mut PlanState;
    let hashtable: HashJoinTable;
    let mut slot: *mut TupleTableSlot;
    let econtext: *mut ExprContext;
    let build_barrier: *mut Barrier;
    let mut i: c_int;

    /*
     * get state info from node
     */
    outerNode = outerPlanState(node);
    hashtable = (*node).hashtable;

    /*
     * set expression context
     */
    econtext = (*node).ps.ps_ExprContext;

    /*
     * Synchronize the parallel hash table build.  At this stage we know that
     * the shared hash table has been or is being set up by
     * ExecHashTableCreate(), but we don't know if our peers have returned
     * from there or are here in MultiExecParallelHash(), and if so how far
     * through they are.  To find out, we check the build_barrier phase then
     * and jump to the right step in the build algorithm.
     */
    pstate = (*hashtable).parallel_state;
    build_barrier = &raw mut (*pstate).build_barrier;
    Assert!(BarrierPhase(build_barrier) >= PHJ_BUILD_ALLOCATE);
    /*
     * The C's switch: case PHJ_BUILD_ALLOCATE falls through into case
     * PHJ_BUILD_HASH_INNER.  Both are one arm here, and the ALLOCATE case's
     * own statement runs only when the phase is PHJ_BUILD_ALLOCATE.  There is
     * no default.
     */
    #[allow(clippy::single_match)] /* the C's switch */
    match BarrierPhase(build_barrier) {
        phase @ (PHJ_BUILD_ALLOCATE | PHJ_BUILD_HASH_INNER) => {
            if phase == PHJ_BUILD_ALLOCATE {
                /*
                 * Either I just allocated the initial hash table in
                 * ExecHashTableCreate(), or someone else is doing that.  Either
                 * way, wait for everyone to arrive here so we can proceed.
                 */
                BarrierArriveAndWait(build_barrier, WAIT_EVENT_HASH_BUILD_ALLOCATE);
                /* pg_fallthrough; */
            }

            /* case PHJ_BUILD_HASH_INNER: */

            /*
             * It's time to begin hashing, or if we just arrived here then
             * hashing is already underway, so join in that effort.  While
             * hashing we have to be prepared to help increase the number of
             * batches or buckets at any time, and if we arrived here when
             * that was already underway we'll have to help complete that work
             * immediately so that it's safe to access batches and buckets
             * below.
             */
            if PHJ_GROW_BATCHES_PHASE(BarrierAttach(&raw mut (*pstate).grow_batches_barrier))
                != PHJ_GROW_BATCHES_ELECT
            {
                ExecParallelHashIncreaseNumBatches(hashtable);
            }
            if PHJ_GROW_BUCKETS_PHASE(BarrierAttach(&raw mut (*pstate).grow_buckets_barrier))
                != PHJ_GROW_BUCKETS_ELECT
            {
                ExecParallelHashIncreaseNumBuckets(hashtable);
            }
            ExecParallelHashEnsureBatchAccessors(hashtable);
            ExecParallelHashTableSetCurrentBatch(hashtable, 0);
            loop {
                let mut isnull: bool = false;
                let hashvalue: uint32;

                slot = ExecProcNode(outerNode);
                if TupIsNull(slot) {
                    break;
                }
                (*econtext).ecxt_outertuple = slot;

                ResetExprContext(econtext);

                hashvalue = DatumGetUInt32(ExecEvalExprSwitchContext(
                    (*node).hash_expr,
                    econtext,
                    &raw mut isnull,
                ));

                if !isnull {
                    /* normal case with a non-null join key */
                    ExecParallelHashTableInsert(hashtable, slot, hashvalue);
                    (*hashtable).reportTuples += 1.0;
                } else if (*node).keep_null_tuples {
                    /* null join key, but save tuple to be emitted later */
                    if (*node).null_tuple_store.is_null() {
                        (*node).null_tuple_store = ExecHashBuildNullTupleStore(hashtable);
                    }
                    tuplestore_puttupleslot((*node).null_tuple_store, slot);
                    (*hashtable).reportTuples += 1.0;
                }
                /* else we can discard the tuple immediately */
            }

            /*
             * Make sure that any tuples we wrote to disk are visible to
             * others before anyone tries to load them.
             */
            i = 0;
            while i < (*hashtable).nbatch {
                sts_end_write((*(*hashtable).batches.offset(i as isize)).inner_tuples);
                i += 1;
            }

            /*
             * Update shared counters.  We need an accurate total tuple count
             * to control the empty table optimization.
             */
            ExecParallelHashMergeCounters(hashtable);

            BarrierDetach(&raw mut (*pstate).grow_buckets_barrier);
            BarrierDetach(&raw mut (*pstate).grow_batches_barrier);

            /*
             * Wait for everyone to finish building and flushing files and
             * counters.
             */
            if BarrierArriveAndWait(build_barrier, WAIT_EVENT_HASH_BUILD_HASH_INNER) {
                /*
                 * Elect one backend to disable any further growth.  Batches
                 * are now fixed.  While building them we made sure they'd fit
                 * in our memory budget when we load them back in later (or we
                 * tried to do that and gave up because we detected extreme
                 * skew).
                 */
                (*pstate).growth = PHJ_GROWTH_DISABLED;
            }
        }
        _ => {}
    }

    /*
     * We're not yet attached to a batch.  We all agree on the dimensions and
     * number of inner tuples.  (In parallel mode, totalTuples isn't used in
     * this module, but we must report it for nodeHashjoin.c's empty-table
     * optimization.)
     */
    (*hashtable).curbatch = -1;
    (*hashtable).nbuckets = (*pstate).nbuckets;
    (*hashtable).log2_nbuckets = pg_ceil_log2_32((*hashtable).nbuckets as uint32) as c_int;
    (*hashtable).totalTuples = (*pstate).total_tuples as f64;

    /*
     * Unless we're completely done and the batch state has been freed, make
     * sure we have accessors.
     */
    if BarrierPhase(build_barrier) < PHJ_BUILD_FREE {
        ExecParallelHashEnsureBatchAccessors(hashtable);
    }

    /*
     * The next synchronization point is in ExecHashJoin's HJ_BUILD_HASHTABLE
     * case, which will bring the build phase to PHJ_BUILD_RUN (if it isn't
     * there already).
     */
    Assert!(
        BarrierPhase(build_barrier) == PHJ_BUILD_HASH_OUTER
            || BarrierPhase(build_barrier) == PHJ_BUILD_RUN
            || BarrierPhase(build_barrier) == PHJ_BUILD_FREE
    );
}

/* ----------------------------------------------------------------
 *		ExecInitHash
 *
 *		Init routine for Hash node
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitHash(
    node: *mut Hash,
    estate: *mut EState,
    eflags: c_int,
) -> *mut HashState {
    let hashstate: *mut HashState;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) == 0);

    /*
     * create state structure
     */
    hashstate = makeNode::<HashState>(T_HashState);
    (*hashstate).ps.plan = node as *mut Plan;
    (*hashstate).ps.state = estate;
    (*hashstate).ps.ExecProcNode = Some(ExecHash);
    /* delay building hashtable until ExecHashTableCreate() in executor run */
    (*hashstate).hashtable = null_mut();

    /*
     * Miscellaneous initialization
     *
     * create expression context for node
     */
    ExecAssignExprContext(estate, &raw mut (*hashstate).ps);

    /*
     * initialize child nodes
     */
    /* outerPlanState(hashstate) = */
    (*hashstate).ps.lefttree = ExecInitNode(outerPlan(node), estate, eflags);

    /*
     * initialize our result slot and type. No need to build projection
     * because this node doesn't do projections.
     */
    ExecInitResultTupleSlotTL(&raw mut (*hashstate).ps, &raw const TTSOpsMinimalTuple);
    (*hashstate).ps.ps_ProjInfo = null_mut();

    Assert!((*node).plan.qual == NIL);

    /* these fields will be filled by ExecInitHashJoin() */
    (*hashstate).hash_expr = null_mut();
    (*hashstate).null_tuple_store = null_mut();
    (*hashstate).keep_null_tuples = false;

    hashstate
}

/* ---------------------------------------------------------------
 *		ExecEndHash
 *
 *		clean up routine for Hash node
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndHash(node: *mut HashState) {
    let outerPlan: *mut PlanState;

    /*
     * shut down the subplan
     */
    outerPlan = outerPlanState(node);
    ExecEndNode(outerPlan);
}

/* ----------------------------------------------------------------
 *		ExecHashTableCreate
 *
 *		create an empty hashtable data structure for hashjoin.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashTableCreate(state: *mut HashState) -> HashJoinTable {
    let node: *mut Hash;
    let hashtable: HashJoinTable;
    let outerNode: *mut Plan;
    let mut space_allowed: usize = 0;
    let mut nbuckets: c_int = 0;
    let mut nbatch: c_int = 0;
    let rows: f64;
    let mut num_skew_mcvs: c_int = 0;
    let log2_nbuckets: c_int;
    let oldcxt: MemoryContext;

    /*
     * Get information about the size of the relation to be hashed (it's the
     * "outer" subtree of this node, but the inner relation of the hashjoin).
     * Compute the appropriate size of the hash table.
     */
    node = (*state).ps.plan as *mut Hash;
    outerNode = outerPlan(node);

    /*
     * If this is shared hash table with a partial plan, then we can't use
     * outerNode->plan_rows to estimate its size.  We need an estimate of the
     * total number of rows across all copies of the partial plan.
     */
    rows = if (*node).plan.parallel_aware {
        (*node).rows_total
    } else {
        (*outerNode).plan_rows
    };

    ExecChooseHashTableSize(
        rows,
        (*outerNode).plan_width,
        OidIsValid((*node).skewTable),
        !(*state).parallel_state.is_null(),
        if !(*state).parallel_state.is_null() {
            (*(*state).parallel_state).nparticipants.wrapping_sub(1)
        } else {
            0
        },
        &raw mut space_allowed,
        &raw mut nbuckets,
        &raw mut nbatch,
        &raw mut num_skew_mcvs,
    );

    /* nbuckets must be a power of 2 */
    log2_nbuckets = pg_ceil_log2_32(nbuckets as uint32) as c_int;
    Assert!(nbuckets == (1 << log2_nbuckets));

    /*
     * Initialize the hash table control block.
     *
     * The hashtable control block is just palloc'd from the executor's
     * per-query memory context.  Everything else should be kept inside the
     * subsidiary hashCxt, batchCxt or spillCxt.
     */
    /* PERF: with the fast-path state after it; see HashJoinFast */
    hashtable = palloc(size_of::<HashJoinTableData>() + size_of::<HashJoinFast>())
        .cast::<HashJoinTableData>();
    HashJoinFastReset(hashtable);
    (*hashtable).nbuckets = nbuckets;
    (*hashtable).nbuckets_original = nbuckets;
    (*hashtable).nbuckets_optimal = nbuckets;
    (*hashtable).log2_nbuckets = log2_nbuckets;
    (*hashtable).log2_nbuckets_optimal = log2_nbuckets;
    (*hashtable).buckets.unshared = null_mut();
    (*hashtable).skewEnabled = false;
    (*hashtable).skewBucket = null_mut();
    (*hashtable).skewBucketLen = 0;
    (*hashtable).nSkewBuckets = 0;
    (*hashtable).skewBucketNums = null_mut();
    (*hashtable).nbatch = nbatch;
    (*hashtable).curbatch = 0;
    (*hashtable).nbatch_original = nbatch;
    (*hashtable).nbatch_outstart = nbatch;
    (*hashtable).growEnabled = true;
    (*hashtable).totalTuples = 0.0;
    (*hashtable).reportTuples = 0.0;
    (*hashtable).skewTuples = 0.0;
    (*hashtable).innerBatchFile = null_mut();
    (*hashtable).outerBatchFile = null_mut();
    (*hashtable).spaceUsed = 0;
    (*hashtable).spacePeak = 0;
    (*hashtable).spaceAllowed = space_allowed;
    (*hashtable).spaceUsedSkew = 0;
    (*hashtable).spaceAllowedSkew = (*hashtable)
        .spaceAllowed
        .wrapping_mul(SKEW_HASH_MEM_PERCENT as Size)
        / 100;
    (*hashtable).chunks = null_mut();
    (*hashtable).current_chunk = null_mut();
    (*hashtable).parallel_state = (*state).parallel_state;
    (*hashtable).area = (*(*state).ps.state).es_query_dsa;
    (*hashtable).batches = null_mut();

    #[cfg(HJDEBUG)]
    printf!(
        "Hashjoin %p: initial nbatch = %d, nbuckets = %d\n",
        hashtable as *mut c_void,
        nbatch,
        nbuckets
    );

    /*
     * Create temporary memory contexts in which to keep the hashtable working
     * storage.  See notes in executor/hashjoin.h.
     */
    (*hashtable).hashCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"HashTableContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    (*hashtable).batchCxt = AllocSetContextCreate(
        (*hashtable).hashCxt,
        c"HashBatchContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    (*hashtable).spillCxt = AllocSetContextCreate(
        (*hashtable).hashCxt,
        c"HashSpillContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /* Allocate data that will live for the life of the hashjoin */

    oldcxt = MemoryContextSwitchTo((*hashtable).hashCxt);

    if nbatch > 1 && (*hashtable).parallel_state.is_null() {
        let oldctx: MemoryContext;

        /*
         * allocate and initialize the file arrays in hashCxt (not needed for
         * parallel case which uses shared tuplestores instead of raw files)
         */
        oldctx = MemoryContextSwitchTo((*hashtable).spillCxt);

        (*hashtable).innerBatchFile = palloc0_array::<*mut BufFile>(nbatch as Size);
        (*hashtable).outerBatchFile = palloc0_array::<*mut BufFile>(nbatch as Size);

        MemoryContextSwitchTo(oldctx);

        /* The files will not be opened until needed... */
        /* ... but make sure we have temp tablespaces established for them */
        PrepareTempTablespaces();
    }

    MemoryContextSwitchTo(oldcxt);

    if !(*hashtable).parallel_state.is_null() {
        let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
        let build_barrier: *mut Barrier;

        /*
         * Attach to the build barrier.  The corresponding detach operation is
         * in ExecHashTableDetach.  Note that we won't attach to the
         * batch_barrier for batch 0 yet.  We'll attach later and start it out
         * in PHJ_BATCH_PROBE phase, because batch 0 is allocated up front and
         * then loaded while hashing (the standard hybrid hash join
         * algorithm), and we'll coordinate that using build_barrier.
         */
        build_barrier = &raw mut (*pstate).build_barrier;
        BarrierAttach(build_barrier);

        /*
         * So far we have no idea whether there are any other participants,
         * and if so, what phase they are working on.  The only thing we care
         * about at this point is whether someone has already created the
         * SharedHashJoinBatch objects and the hash table for batch 0.  One
         * backend will be elected to do that now if necessary.
         */
        if BarrierPhase(build_barrier) == PHJ_BUILD_ELECT
            && BarrierArriveAndWait(build_barrier, WAIT_EVENT_HASH_BUILD_ELECT)
        {
            (*pstate).nbatch = nbatch;
            (*pstate).space_allowed = space_allowed;
            (*pstate).growth = PHJ_GROWTH_OK;

            /* Set up the shared state for coordinating batches. */
            ExecParallelHashJoinSetUpBatches(hashtable, nbatch);

            /*
             * Allocate batch 0's hash table up front so we can load it
             * directly while hashing.
             */
            (*pstate).nbuckets = nbuckets;
            ExecParallelHashTableAlloc(hashtable, 0);
        }

        /*
         * The next Parallel Hash synchronization point is in
         * MultiExecParallelHash(), which will progress it all the way to
         * PHJ_BUILD_RUN.  The caller must not return control from this
         * executor node between now and then.
         */
    } else {
        /*
         * Prepare context for the first-scan space allocations; allocate the
         * hashbucket array therein, and set each bucket "empty".
         */
        MemoryContextSwitchTo((*hashtable).batchCxt);

        (*hashtable).buckets.unshared = palloc0_array::<HashJoinTuple>(nbuckets as Size);

        /*
         * Set up for skew optimization, if possible and there's a need for
         * more than one batch.  (In a one-batch join, there's no point in
         * it.)
         */
        if nbatch > 1 {
            ExecHashBuildSkewHash(state, hashtable, node, num_skew_mcvs);
        }

        MemoryContextSwitchTo(oldcxt);
    }

    hashtable
}

/*
 * Compute appropriate size for hashtable given the estimated size of the
 * relation to be hashed (number of rows and average row width).
 *
 * This is exported so that the planner's costsize.c can use it.
 */

/* Target bucket loading (tuples per bucket) */
const NTUP_PER_BUCKET: c_int = 1;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecChooseHashTableSize(
    mut ntuples: f64,
    tupwidth: c_int,
    useskew: bool,
    try_combined_hash_mem: bool,
    parallel_workers: c_int,
    space_allowed: *mut usize,
    numbuckets: *mut c_int,
    numbatches: *mut c_int,
    num_skew_mcvs: *mut c_int,
) {
    let tupsize: c_int;
    let inner_rel_bytes: f64;
    let mut hash_table_bytes: usize;
    let mut bucket_bytes: usize;
    let mut max_pointers: usize;
    let mut nbatch: c_int = 1;
    let mut nbuckets: c_int;
    let mut dbuckets: f64;

    /* Force a plausible relation size if no info */
    if ntuples <= 0.0 {
        ntuples = 1000.0;
    }

    /*
     * Estimate tupsize based on footprint of tuple in hashtable... note this
     * does not allow for any palloc overhead.  The manipulations of spaceUsed
     * don't count palloc overhead either.
     */
    tupsize = HJTUPLE_OVERHEAD
        .wrapping_add(MAXALIGN(SizeofMinimalTupleHeader))
        .wrapping_add(MAXALIGN(tupwidth as usize)) as c_int;
    inner_rel_bytes = ntuples * tupsize as f64;

    /*
     * Compute in-memory hashtable size limit from GUCs.
     */
    hash_table_bytes = get_hash_memory_limit();

    /*
     * Parallel Hash tries to use the combined hash_mem of all workers to
     * avoid the need to batch.  If that won't work, it falls back to hash_mem
     * per worker and tries to process batches in parallel.
     */
    if try_combined_hash_mem {
        /* Careful, this could overflow size_t */
        let mut newlimit: f64;

        newlimit = hash_table_bytes as f64 * parallel_workers.wrapping_add(1) as f64;
        newlimit = Min(newlimit, SIZE_MAX as f64);
        /*
         * Clamped just above to (double) SIZE_MAX; hash_table_bytes is at
         * most what get_hash_memory_limit() allows (about 2.2e15) and the
         * planner's worker counts are small, so the value is in range.
         */
        hash_table_bytes = newlimit as usize;
    }

    *space_allowed = hash_table_bytes;

    /*
     * If skew optimization is possible, estimate the number of skew buckets
     * that will fit in the memory allowed, and decrement the assumed space
     * available for the main hash table accordingly.
     *
     * We make the optimistic assumption that each skew bucket will contain
     * one inner-relation tuple.  If that turns out to be low, we will recover
     * at runtime by reducing the number of skew buckets.
     *
     * hashtable->skewBucket will have up to 8 times as many HashSkewBucket
     * pointers as the number of MCVs we allow, since ExecHashBuildSkewHash
     * will round up to the next power of 2 and then multiply by 4 to reduce
     * collisions.
     */
    if useskew {
        let bytes_per_mcv: usize;
        let mut skew_mcvs: usize;

        /*----------
         * Compute number of MCVs we could hold in hash_table_bytes
         *
         * Divisor is:
         * size of a hash tuple +
         * worst-case size of skewBucket[] per MCV +
         * size of skewBucketNums[] entry +
         * size of skew bucket struct itself
         *----------
         */
        bytes_per_mcv = (tupsize as usize)
            .wrapping_add(8 * size_of::<*mut HashSkewBucket>())
            .wrapping_add(size_of::<c_int>())
            .wrapping_add(SKEW_BUCKET_OVERHEAD);
        /* bytes_per_mcv is tupsize (a multiple of 8) plus 84: never 0 */
        skew_mcvs = hash_table_bytes / bytes_per_mcv;

        /*
         * Now scale by SKEW_HASH_MEM_PERCENT (we do it in this order so as
         * not to worry about size_t overflow in the multiplication)
         */
        skew_mcvs = skew_mcvs.wrapping_mul(SKEW_HASH_MEM_PERCENT as usize) / 100;

        /* Now clamp to integer range */
        skew_mcvs = Min(skew_mcvs, INT_MAX as usize);

        *num_skew_mcvs = skew_mcvs as c_int;

        /* Reduce hash_table_bytes by the amount needed for the skew table */
        if skew_mcvs > 0 {
            hash_table_bytes = hash_table_bytes.wrapping_sub(skew_mcvs.wrapping_mul(bytes_per_mcv));
        }
    } else {
        *num_skew_mcvs = 0;
    }

    /*
     * Set nbuckets to achieve an average bucket load of NTUP_PER_BUCKET when
     * memory is filled, assuming a single batch; but limit the value so that
     * the pointer arrays we'll try to allocate do not exceed hash_table_bytes
     * nor MaxAllocSize.
     *
     * Note that both nbuckets and nbatch must be powers of 2 to make
     * ExecHashGetBucketAndBatch fast.
     */
    max_pointers = hash_table_bytes / size_of::<HashJoinTuple>();
    max_pointers = Min(max_pointers, MaxAllocSize / size_of::<HashJoinTuple>());
    /* If max_pointers isn't a power of 2, must round it down to one */
    max_pointers = pg_prevpower2_size_t(max_pointers);

    /* Also ensure we avoid integer overflow in nbatch and nbuckets */
    /* (this step is redundant given the current value of MaxAllocSize) */
    max_pointers = Min(max_pointers, (INT_MAX / 2 + 1) as usize);

    dbuckets = ceil(ntuples / NTUP_PER_BUCKET as f64);
    dbuckets = Min(dbuckets, max_pointers as f64);
    /*
     * In range: at most max_pointers (2^30 at most) by the Min just above,
     * and at least 1 since ntuples is positive here.
     */
    nbuckets = dbuckets as c_int;
    /* don't let nbuckets be really small, though ... */
    nbuckets = Max(nbuckets, 1024);
    /* ... and force it to be a power of 2. */
    nbuckets = pg_nextpower2_32(nbuckets as uint32) as c_int;

    /*
     * If there's not enough space to store the projected number of tuples and
     * the required bucket headers, we will need multiple batches.
     */
    bucket_bytes = size_of::<HashJoinTuple>().wrapping_mul(nbuckets as usize);
    if inner_rel_bytes + bucket_bytes as f64 > hash_table_bytes as f64 {
        /* We'll need multiple batches */
        let mut sbuckets: usize;
        let mut dbatch: f64;
        let minbatch: c_int;
        let bucket_size: usize;

        /*
         * If Parallel Hash with combined hash_mem would still need multiple
         * batches, we'll have to fall back to regular hash_mem budget.
         */
        if try_combined_hash_mem {
            ExecChooseHashTableSize(
                ntuples,
                tupwidth,
                useskew,
                false,
                parallel_workers,
                space_allowed,
                numbuckets,
                numbatches,
                num_skew_mcvs,
            );
            return;
        }

        /*
         * Estimate the number of buckets we'll want to have when hash_mem is
         * entirely full.  Each bucket will contain a bucket pointer plus
         * NTUP_PER_BUCKET tuples, whose projected size already includes
         * overhead for the hash code, pointer to the next tuple, etc.
         */
        bucket_size = (tupsize.wrapping_mul(NTUP_PER_BUCKET) as usize)
            .wrapping_add(size_of::<HashJoinTuple>());
        if hash_table_bytes <= bucket_size {
            sbuckets = 1; /* avoid pg_nextpower2_size_t(0) */
        } else {
            sbuckets = pg_nextpower2_size_t(hash_table_bytes / bucket_size);
        }
        sbuckets = Min(sbuckets, max_pointers);
        nbuckets = sbuckets as c_int;
        nbuckets = pg_nextpower2_32(nbuckets as uint32) as c_int;
        bucket_bytes = (nbuckets as usize).wrapping_mul(size_of::<HashJoinTuple>());

        /*
         * Buckets are simple pointers to hashjoin tuples, while tupsize
         * includes the pointer, hash code, and MinimalTupleData.  So buckets
         * should never really exceed 25% of hash_mem (even for
         * NTUP_PER_BUCKET=1); except maybe for hash_mem values that are not
         * 2^N bytes, where we might get more because of doubling. So let's
         * look for 50% here.
         */
        Assert!(bucket_bytes <= hash_table_bytes / 2);

        /* Calculate required number of batches. */
        dbatch = ceil(inner_rel_bytes / hash_table_bytes.wrapping_sub(bucket_bytes) as f64);
        dbatch = Min(dbatch, max_pointers as f64);
        /* at most max_pointers by the Min just above; not bounded below */
        minbatch = cconv::double_to_int_as_c(dbatch);
        nbatch = pg_nextpower2_32(Max(2, minbatch) as uint32) as c_int;
    }

    /*
     * Optimize the total amount of memory consumed by the hash node.
     *
     * The nbatch calculation above focuses on the in-memory hash table,
     * assuming no per-batch overhead. But each batch may have two files, each
     * with a BLCKSZ buffer. For large nbatch values these buffers may use
     * significantly more memory than the hash table.
     *
     * The total memory usage may be expressed by this formula:
     *
     * (inner_rel_bytes / nbatch) + (2 * nbatch * BLCKSZ)
     *
     * where (inner_rel_bytes / nbatch) is the size of the in-memory hash
     * table and (2 * nbatch * BLCKSZ) is the amount of memory used by file
     * buffers.
     *
     * The nbatch calculation however ignores the second part. And for very
     * large inner_rel_bytes, there may be no nbatch that keeps total memory
     * usage under the budget (work_mem * hash_mem_multiplier). To deal with
     * that, we will adjust nbatch to minimize total memory consumption across
     * both the hashtable and file buffers.
     *
     * As we increase the size of the hashtable, the number of batches
     * decreases, and the total memory usage follows a U-shaped curve. We find
     * the minimum nbatch by "walking back" -- checking if halving nbatch
     * would lower the total memory usage. We stop when it no longer helps.
     *
     * We only reduce the number of batches. Adding batches reduces memory
     * usage only when most of the memory is used by the hash table, with
     * total memory usage within the limit or not far from it. We don't want
     * to start batching when not needed, even if that would reduce memory
     * usage.
     *
     * While growing the hashtable, we also adjust the number of buckets to
     * maintain a load factor of NTUP_PER_BUCKET while squeezing tuples back
     * from batches into the hashtable.
     *
     * Note that we can only change nbuckets during initial hashtable sizing.
     * Once we start building the hash, nbuckets is fixed (we may still grow
     * the hash table).
     *
     * We double several parameters (space_allowed, nbuckets, num_skew_mcvs),
     * which introduces a risk of overflow. We avoid this by exiting the loop.
     * We could do something smarter (e.g. capping nbuckets and continue), but
     * the complexity is not worth it. Such cases are extremely rare, and this
     * is a best-effort attempt to reduce memory usage.
     */
    while nbatch > 1 {
        /* Check that buckets won't overflow MaxAllocSize */
        if nbuckets as usize > (MaxAllocSize / size_of::<HashJoinTuple>() / 2) {
            break;
        }

        /* num_skew_mcvs should be less than nbuckets */
        Assert!((*num_skew_mcvs) < (INT_MAX / 2));

        /*
         * Check that space_allowed won't overflow SIZE_MAX.
         *
         * We don't use hash_table_bytes here, because it does not include the
         * skew buckets. And we want to limit the overall memory limit.
         */
        if (*space_allowed) > (SIZE_MAX / 2) {
            break;
        }

        /*
         * Will halving the number of batches and doubling the size of the
         * hashtable reduce overall memory usage?
         *
         * This is the same as (S = space_allowed):
         *
         * (S + 2 * nbatch * BLCKSZ) < (S * 2 + nbatch * BLCKSZ)
         *
         * but avoiding intermediate overflow.
         */
        if (nbatch as usize) < (*space_allowed) / BLCKSZ as usize {
            break;
        }

        /*
         * MaxAllocSize is sufficiently small that we are not worried about
         * overflowing nbuckets.
         */
        nbuckets = nbuckets.wrapping_mul(2);

        *num_skew_mcvs = (*num_skew_mcvs).wrapping_mul(2);
        *space_allowed = (*space_allowed).wrapping_mul(2);

        nbatch /= 2;
    }

    Assert!(nbuckets > 0);
    Assert!(nbatch > 0);

    *numbuckets = nbuckets;
    *numbatches = nbatch;
}

/* ----------------------------------------------------------------
 *		ExecHashTableDestroy
 *
 *		destroy a hash table
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashTableDestroy(hashtable: HashJoinTable) {
    let mut i: c_int;

    /*
     * Make sure all the temp files are closed.  We skip batch 0, since it
     * can't have any temp files (and the arrays might not even exist if
     * nbatch is only 1).  Parallel hash joins don't use these files.
     */
    if !(*hashtable).innerBatchFile.is_null() {
        i = 1;
        while i < (*hashtable).nbatch {
            if !(*(*hashtable).innerBatchFile.offset(i as isize)).is_null() {
                BufFileClose(*(*hashtable).innerBatchFile.offset(i as isize));
            }
            if !(*(*hashtable).outerBatchFile.offset(i as isize)).is_null() {
                BufFileClose(*(*hashtable).outerBatchFile.offset(i as isize));
            }
            i += 1;
        }
    }

    /* Release working memory (batchCxt is a child, so it goes away too) */
    MemoryContextDelete((*hashtable).hashCxt);

    /* And drop the control block */
    pfree(hashtable as *mut c_void);
}

/*
 * Consider adjusting the allowed hash table size, depending on the number
 * of batches, to minimize the overall memory usage (for both the hashtable
 * and batch files).
 *
 * We're adjusting the size of the hash table, not the (optimal) number of
 * buckets. We can't change that once we start building the hash, due to how
 * ExecHashGetBucketAndBatch calculates batchno/bucketno from the hash. This
 * means the load factor may not be optimal, but we're in damage control so
 * we accept slower lookups. It's still much better than batch explosion.
 *
 * Returns true if we chose to increase the batch size (and thus we don't
 * need to add batches), and false if we should increase nbatch.
 */
unsafe fn ExecHashIncreaseBatchSize(hashtable: HashJoinTable) -> bool {
    /*
     * How much additional memory would doubling nbatch use? Each batch may
     * require two buffered files (inner/outer), with a BLCKSZ buffer.
     */
    let batchSpace: usize =
        ((*hashtable).nbatch.wrapping_mul(2) as usize).wrapping_mul(BLCKSZ as usize);

    /*
     * Compare the new space needed for doubling nbatch and for enlarging the
     * in-memory hash table. If doubling the hash table needs less memory,
     * just do that. Otherwise, continue with doubling the nbatch.
     *
     * We're either doubling spaceAllowed or batchSpace, so which of those
     * increases the memory usage the least is the same as comparing the
     * values directly.
     */
    if (*hashtable).spaceAllowed <= batchSpace {
        (*hashtable).spaceAllowed = (*hashtable).spaceAllowed.wrapping_mul(2);
        return true;
    }

    false
}

/*
 * ExecHashIncreaseNumBatches
 *		increase the original number of batches in order to reduce
 *		current memory consumption
 */
unsafe fn ExecHashIncreaseNumBatches(hashtable: HashJoinTable) {
    let oldnbatch: c_int = (*hashtable).nbatch;
    let curbatch: c_int = (*hashtable).curbatch;
    let nbatch: c_int;
    let mut ninmemory: c_long;
    let mut nfreed: c_long;
    let mut oldchunks: HashMemoryChunk;

    /* do nothing if we've decided to shut off growth */
    if !(*hashtable).growEnabled {
        return;
    }

    /* safety check to avoid overflow */
    if oldnbatch as usize
        > Min(
            (INT_MAX / 2) as usize,
            MaxAllocSize / (size_of::<*mut c_void>() * 2),
        )
    {
        return;
    }

    /* consider increasing size of the in-memory hash table instead */
    if ExecHashIncreaseBatchSize(hashtable) {
        return;
    }

    nbatch = oldnbatch.wrapping_mul(2);
    Assert!(nbatch > 1);

    #[cfg(HJDEBUG)]
    printf!(
        "Hashjoin %p: increasing nbatch to %d because space = %zu\n",
        hashtable as *mut c_void,
        nbatch,
        (*hashtable).spaceUsed
    );

    if (*hashtable).innerBatchFile.is_null() {
        let oldcxt: MemoryContext = MemoryContextSwitchTo((*hashtable).spillCxt);

        /* we had no file arrays before */
        (*hashtable).innerBatchFile = palloc0_array::<*mut BufFile>(nbatch as Size);
        (*hashtable).outerBatchFile = palloc0_array::<*mut BufFile>(nbatch as Size);

        MemoryContextSwitchTo(oldcxt);

        /* time to establish the temp tablespaces, too */
        PrepareTempTablespaces();
    } else {
        /* enlarge arrays and zero out added entries */
        (*hashtable).innerBatchFile = repalloc0_array::<*mut BufFile>(
            (*hashtable).innerBatchFile,
            oldnbatch as Size,
            nbatch as Size,
        );
        (*hashtable).outerBatchFile = repalloc0_array::<*mut BufFile>(
            (*hashtable).outerBatchFile,
            oldnbatch as Size,
            nbatch as Size,
        );
    }

    (*hashtable).nbatch = nbatch;

    /*
     * Scan through the existing hash table entries and dump out any that are
     * no longer of the current batch.
     */
    nfreed = 0;
    ninmemory = nfreed;

    /* If know we need to resize nbuckets, we can do it while rebatching. */
    if (*hashtable).nbuckets_optimal != (*hashtable).nbuckets {
        /* we never decrease the number of buckets */
        Assert!((*hashtable).nbuckets_optimal > (*hashtable).nbuckets);

        (*hashtable).nbuckets = (*hashtable).nbuckets_optimal;
        (*hashtable).log2_nbuckets = (*hashtable).log2_nbuckets_optimal;

        (*hashtable).buckets.unshared = repalloc_array::<HashJoinTuple>(
            (*hashtable).buckets.unshared,
            (*hashtable).nbuckets as Size,
        );
    }

    /*
     * We will scan through the chunks directly, so that we can reset the
     * buckets now and not have to keep track which tuples in the buckets have
     * already been processed. We will free the old chunks as we go.
     */
    memset(
        (*hashtable).buckets.unshared as *mut c_void,
        0,
        size_of::<HashJoinTuple>().wrapping_mul((*hashtable).nbuckets as usize),
    );
    oldchunks = (*hashtable).chunks;
    (*hashtable).chunks = null_mut();

    /* so, let's scan through the old chunks, and all tuples in each chunk */
    while !oldchunks.is_null() {
        let nextchunk: HashMemoryChunk = (*oldchunks).next.unshared;

        /* position within the buffer (up to oldchunks->used) */
        let mut idx: usize = 0;

        /* process all tuples stored in this chunk (and then free it) */
        while idx < (*oldchunks).used {
            let hashTuple: HashJoinTuple = HASH_CHUNK_DATA(oldchunks).add(idx) as HashJoinTuple;
            let tuple: MinimalTuple = HJTUPLE_MINTUPLE(hashTuple);
            let hashTupleSize: c_int =
                HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize) as c_int;
            let mut bucketno: c_int = 0;
            let mut batchno: c_int = 0;

            ninmemory = ninmemory.wrapping_add(1);
            ExecHashGetBucketAndBatch(
                hashtable,
                (*hashTuple).hashvalue,
                &raw mut bucketno,
                &raw mut batchno,
            );

            if batchno == curbatch {
                /* keep tuple in memory - copy it into the new chunk */
                let copyTuple: HashJoinTuple;

                copyTuple = dense_alloc(hashtable, hashTupleSize as Size) as HashJoinTuple;
                memcpy(
                    copyTuple as *mut c_void,
                    hashTuple as *const c_void,
                    hashTupleSize as usize,
                );

                /* and add it back to the appropriate bucket */
                (*copyTuple).next.unshared =
                    *(*hashtable).buckets.unshared.offset(bucketno as isize);
                *(*hashtable).buckets.unshared.offset(bucketno as isize) = copyTuple;
            } else {
                /* dump it out */
                Assert!(batchno > curbatch);
                ExecHashJoinSaveTuple(
                    HJTUPLE_MINTUPLE(hashTuple),
                    (*hashTuple).hashvalue,
                    (*hashtable).innerBatchFile.offset(batchno as isize),
                    hashtable,
                );

                (*hashtable).spaceUsed =
                    (*hashtable).spaceUsed.wrapping_sub(hashTupleSize as usize);
                nfreed = nfreed.wrapping_add(1);
            }

            /* next tuple in this chunk */
            idx = idx.wrapping_add(MAXALIGN(hashTupleSize as usize));

            /* allow this loop to be cancellable */
            CHECK_FOR_INTERRUPTS();
        }

        /* we're done with this chunk - free it and proceed to the next one */
        pfree(oldchunks as *mut c_void);
        oldchunks = nextchunk;
    }

    #[cfg(HJDEBUG)]
    printf!(
        "Hashjoin %p: freed %ld of %ld tuples, space now %zu\n",
        hashtable as *mut c_void,
        nfreed,
        ninmemory,
        (*hashtable).spaceUsed
    );

    /*
     * If we dumped out either all or none of the tuples in the table, disable
     * further expansion of nbatch.  This situation implies that we have
     * enough tuples of identical hashvalues to overflow spaceAllowed.
     * Increasing nbatch will not fix it since there's no way to subdivide the
     * group any more finely. We have to just gut it out and hope the server
     * has enough RAM.
     */
    if nfreed == 0 || nfreed == ninmemory {
        (*hashtable).growEnabled = false;
        #[cfg(HJDEBUG)]
        printf!(
            "Hashjoin %p: disabling further increase of nbatch\n",
            hashtable as *mut c_void
        );
    }
}

/*
 * ExecParallelHashIncreaseNumBatches
 *		Every participant attached to grow_batches_barrier must run this
 *		function when it observes growth == PHJ_GROWTH_NEED_MORE_BATCHES.
 */
unsafe fn ExecParallelHashIncreaseNumBatches(hashtable: HashJoinTable) {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;

    Assert!(BarrierPhase(&raw mut (*pstate).build_barrier) == PHJ_BUILD_HASH_INNER);

    /*
     * It's unlikely, but we need to be prepared for new participants to show
     * up while we're in the middle of this operation so we need to switch on
     * barrier phase here.
     */
    /*
     * The C's switch falls through from each case into the next.  Each case's
     * statements run here when the phase is that case or an earlier one: the
     * or-patterns below list the case labels from which control reaches each
     * block.  There is no default.
     */
    let phase: c_int =
        PHJ_GROW_BATCHES_PHASE(BarrierPhase(&raw mut (*pstate).grow_batches_barrier));

    /* case PHJ_GROW_BATCHES_ELECT: */
    if matches!(phase, PHJ_GROW_BATCHES_ELECT) {
        /*
         * Elect one participant to prepare to grow the number of batches.
         * This involves reallocating or resetting the buckets of batch 0
         * in preparation for all participants to begin repartitioning the
         * tuples.
         */
        if BarrierArriveAndWait(
            &raw mut (*pstate).grow_batches_barrier,
            WAIT_EVENT_HASH_GROW_BATCHES_ELECT,
        ) {
            let buckets: *mut dsa_pointer_atomic;
            let old_batch0: *mut ParallelHashJoinBatch;
            let new_nbatch: c_int;
            let mut i: c_int;

            /* Move the old batch out of the way. */
            old_batch0 = (*(*hashtable).batches.offset(0)).shared;
            (*pstate).old_batches = (*pstate).batches;
            (*pstate).old_nbatch = (*hashtable).nbatch;
            (*pstate).batches = InvalidDsaPointer;

            /* Free this backend's old accessors. */
            ExecParallelHashCloseBatchAccessors(hashtable);

            /* Figure out how many batches to use. */
            if (*hashtable).nbatch == 1 {
                /*
                 * We are going from single-batch to multi-batch.  We need
                 * to switch from one large combined memory budget to the
                 * regular hash_mem budget.
                 */
                (*pstate).space_allowed = get_hash_memory_limit();

                /*
                 * The combined hash_mem of all participants wasn't
                 * enough. Therefore one batch per participant would be
                 * approximately equivalent and would probably also be
                 * insufficient.  So try two batches per participant,
                 * rounded up to a power of two.
                 */
                new_nbatch =
                    pg_nextpower2_32((*pstate).nparticipants.wrapping_mul(2) as uint32) as c_int;
            } else {
                /*
                 * We were already multi-batched.  Try doubling the number
                 * of batches.
                 */
                new_nbatch = (*hashtable).nbatch.wrapping_mul(2);
            }

            /* Allocate new larger generation of batches. */
            Assert!((*hashtable).nbatch == (*pstate).nbatch);
            ExecParallelHashJoinSetUpBatches(hashtable, new_nbatch);
            Assert!((*hashtable).nbatch == (*pstate).nbatch);

            /* Replace or recycle batch 0's bucket array. */
            if (*pstate).old_nbatch == 1 {
                let dtuples: f64;
                let mut dbuckets: f64;
                let mut new_nbuckets: c_int;
                let max_buckets: uint32;

                /*
                 * We probably also need a smaller bucket array.  How many
                 * tuples do we expect per batch, assuming we have only
                 * half of them so far?  Normally we don't need to change
                 * the bucket array's size, because the size of each batch
                 * stays the same as we add more batches, but in this
                 * special case we move from a large batch to many smaller
                 * batches and it would be wasteful to keep the large
                 * array.
                 */
                dtuples = ((*old_batch0).ntuples as f64 * 2.0) / new_nbatch as f64;

                /*
                 * We need to calculate the maximum number of buckets to
                 * stay within the MaxAllocSize boundary.  Round the
                 * maximum number to the previous power of 2 given that
                 * later we round the number to the next power of 2.
                 */
                max_buckets =
                    pg_prevpower2_32((MaxAllocSize / size_of::<dsa_pointer_atomic>()) as uint32);
                dbuckets = ceil(dtuples / NTUP_PER_BUCKET as f64);
                dbuckets = Min(dbuckets, max_buckets as f64);
                /*
                 * In range: at most max_buckets by the Min just above, and
                 * not negative since ntuples is a size_t.
                 */
                new_nbuckets = dbuckets as c_int;
                new_nbuckets = Max(new_nbuckets, 1024);
                new_nbuckets = pg_nextpower2_32(new_nbuckets as uint32) as c_int;
                dsa_free((*hashtable).area, (*old_batch0).buckets);
                (*(*(*hashtable).batches.offset(0)).shared).buckets = dsa_allocate(
                    (*hashtable).area,
                    size_of::<dsa_pointer_atomic>().wrapping_mul(new_nbuckets as usize),
                );
                buckets = dsa_get_address(
                    (*hashtable).area,
                    (*(*(*hashtable).batches.offset(0)).shared).buckets,
                ) as *mut dsa_pointer_atomic;
                i = 0;
                while i < new_nbuckets {
                    dsa_pointer_atomic_init(buckets.offset(i as isize), InvalidDsaPointer);
                    i += 1;
                }
                (*pstate).nbuckets = new_nbuckets;
            } else {
                /* Recycle the existing bucket array. */
                (*(*(*hashtable).batches.offset(0)).shared).buckets = (*old_batch0).buckets;
                buckets = dsa_get_address((*hashtable).area, (*old_batch0).buckets)
                    as *mut dsa_pointer_atomic;
                i = 0;
                while i < (*hashtable).nbuckets {
                    dsa_pointer_atomic_write(buckets.offset(i as isize), InvalidDsaPointer);
                    i += 1;
                }
            }

            /* Move all chunks to the work queue for parallel processing. */
            (*pstate).chunk_work_queue = (*old_batch0).chunks;

            /* Disable further growth temporarily while we're growing. */
            (*pstate).growth = PHJ_GROWTH_DISABLED;
        } else {
            /* All other participants just flush their tuples to disk. */
            ExecParallelHashCloseBatchAccessors(hashtable);
        }
        /* pg_fallthrough; */
    }

    /* case PHJ_GROW_BATCHES_REALLOCATE: */
    if matches!(phase, PHJ_GROW_BATCHES_ELECT | PHJ_GROW_BATCHES_REALLOCATE) {
        /* Wait for the above to be finished. */
        BarrierArriveAndWait(
            &raw mut (*pstate).grow_batches_barrier,
            WAIT_EVENT_HASH_GROW_BATCHES_REALLOCATE,
        );
        /* pg_fallthrough; */
    }

    /* case PHJ_GROW_BATCHES_REPARTITION: */
    if matches!(
        phase,
        PHJ_GROW_BATCHES_ELECT | PHJ_GROW_BATCHES_REALLOCATE | PHJ_GROW_BATCHES_REPARTITION
    ) {
        /* Make sure that we have the current dimensions and buckets. */
        ExecParallelHashEnsureBatchAccessors(hashtable);
        ExecParallelHashTableSetCurrentBatch(hashtable, 0);
        /* Then partition, flush counters. */
        ExecParallelHashRepartitionFirst(hashtable);
        ExecParallelHashRepartitionRest(hashtable);
        ExecParallelHashMergeCounters(hashtable);
        /* Wait for the above to be finished. */
        BarrierArriveAndWait(
            &raw mut (*pstate).grow_batches_barrier,
            WAIT_EVENT_HASH_GROW_BATCHES_REPARTITION,
        );
        /* pg_fallthrough; */
    }

    /* case PHJ_GROW_BATCHES_DECIDE: */
    if matches!(
        phase,
        PHJ_GROW_BATCHES_ELECT
            | PHJ_GROW_BATCHES_REALLOCATE
            | PHJ_GROW_BATCHES_REPARTITION
            | PHJ_GROW_BATCHES_DECIDE
    ) {
        /*
         * Elect one participant to clean up and decide whether further
         * repartitioning is needed, or should be disabled because it's
         * not helping.
         */
        if BarrierArriveAndWait(
            &raw mut (*pstate).grow_batches_barrier,
            WAIT_EVENT_HASH_GROW_BATCHES_DECIDE,
        ) {
            let old_batches: *mut ParallelHashJoinBatch;
            let mut space_exhausted: bool = false;
            let mut extreme_skew_detected: bool = false;

            /* Make sure that we have the current dimensions and buckets. */
            ExecParallelHashEnsureBatchAccessors(hashtable);
            ExecParallelHashTableSetCurrentBatch(hashtable, 0);

            old_batches = dsa_get_address((*hashtable).area, (*pstate).old_batches)
                as *mut ParallelHashJoinBatch;

            /* Are any of the new generation of batches exhausted? */
            let mut i: c_int = 0;
            while i < (*hashtable).nbatch {
                let batch: *mut ParallelHashJoinBatch;
                let old_batch: *mut ParallelHashJoinBatch;
                let parent: c_int;

                batch = (*(*hashtable).batches.offset(i as isize)).shared;
                if (*batch).space_exhausted || (*batch).estimated_size > (*pstate).space_allowed {
                    space_exhausted = true;
                }

                parent = i % (*pstate).old_nbatch;
                old_batch = NthParallelHashJoinBatch(hashtable, old_batches, parent);
                if (*old_batch).space_exhausted || (*batch).estimated_size > (*pstate).space_allowed
                {
                    /*
                     * Did this batch receive ALL of the tuples from its
                     * parent batch?  That would indicate that further
                     * repartitioning isn't going to help (the hash values
                     * are probably all the same).
                     */
                    if (*batch).ntuples
                        == (*(*(*hashtable).batches.offset(parent as isize)).shared).old_ntuples
                    {
                        extreme_skew_detected = true;
                    }
                }
                i += 1;
            }

            /* Don't keep growing if it's not helping or we'd overflow. */
            if extreme_skew_detected || (*hashtable).nbatch >= INT_MAX / 2 {
                (*pstate).growth = PHJ_GROWTH_DISABLED;
            } else if space_exhausted {
                (*pstate).growth = PHJ_GROWTH_NEED_MORE_BATCHES;
            } else {
                (*pstate).growth = PHJ_GROWTH_OK;
            }

            /* Free the old batches in shared memory. */
            dsa_free((*hashtable).area, (*pstate).old_batches);
            (*pstate).old_batches = InvalidDsaPointer;
        }
        /* pg_fallthrough; */
    }

    /* case PHJ_GROW_BATCHES_FINISH: */
    if matches!(
        phase,
        PHJ_GROW_BATCHES_ELECT
            | PHJ_GROW_BATCHES_REALLOCATE
            | PHJ_GROW_BATCHES_REPARTITION
            | PHJ_GROW_BATCHES_DECIDE
            | PHJ_GROW_BATCHES_FINISH
    ) {
        /* Wait for the above to complete. */
        BarrierArriveAndWait(
            &raw mut (*pstate).grow_batches_barrier,
            WAIT_EVENT_HASH_GROW_BATCHES_FINISH,
        );
    }
}

/*
 * Repartition the tuples currently loaded into memory for inner batch 0
 * because the number of batches has been increased.  Some tuples are retained
 * in memory and some are written out to a later batch.
 */
unsafe fn ExecParallelHashRepartitionFirst(hashtable: HashJoinTable) {
    let mut chunk_shared: dsa_pointer = 0;
    let mut chunk: HashMemoryChunk;

    Assert!((*hashtable).nbatch == (*(*hashtable).parallel_state).nbatch);

    loop {
        chunk = ExecParallelHashPopChunkQueue(hashtable, &raw mut chunk_shared);
        if chunk.is_null() {
            break;
        }
        let mut idx: usize = 0;

        /* Repartition all tuples in this chunk. */
        while idx < (*chunk).used {
            let hashTuple: HashJoinTuple = HASH_CHUNK_DATA(chunk).add(idx) as HashJoinTuple;
            let tuple: MinimalTuple = HJTUPLE_MINTUPLE(hashTuple);
            let copyTuple: HashJoinTuple;
            let mut shared: dsa_pointer = 0;
            let mut bucketno: c_int = 0;
            let mut batchno: c_int = 0;

            ExecHashGetBucketAndBatch(
                hashtable,
                (*hashTuple).hashvalue,
                &raw mut bucketno,
                &raw mut batchno,
            );

            Assert!(batchno < (*hashtable).nbatch);
            if batchno == 0 {
                /* It still belongs in batch 0.  Copy to a new chunk. */
                copyTuple = ExecParallelHashTupleAlloc(
                    hashtable,
                    HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize),
                    &raw mut shared,
                );
                (*copyTuple).hashvalue = (*hashTuple).hashvalue;
                memcpy(
                    HJTUPLE_MINTUPLE(copyTuple) as *mut c_void,
                    tuple as *const c_void,
                    (*tuple).t_len as usize,
                );
                ExecParallelHashPushTuple(
                    (*hashtable).buckets.shared.offset(bucketno as isize),
                    copyTuple,
                    shared,
                );
            } else {
                let tuple_size: usize =
                    MAXALIGN(HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize));

                /* It belongs in a later batch. */
                (*(*hashtable).batches.offset(batchno as isize)).estimated_size =
                    (*(*hashtable).batches.offset(batchno as isize))
                        .estimated_size
                        .wrapping_add(tuple_size);
                sts_puttuple(
                    (*(*hashtable).batches.offset(batchno as isize)).inner_tuples,
                    &raw mut (*hashTuple).hashvalue as *mut c_void,
                    tuple,
                );
            }

            /* Count this tuple. */
            (*(*hashtable).batches.offset(0)).old_ntuples = (*(*hashtable).batches.offset(0))
                .old_ntuples
                .wrapping_add(1);
            (*(*hashtable).batches.offset(batchno as isize)).ntuples =
                (*(*hashtable).batches.offset(batchno as isize))
                    .ntuples
                    .wrapping_add(1);

            idx = idx.wrapping_add(MAXALIGN(
                HJTUPLE_OVERHEAD.wrapping_add((*HJTUPLE_MINTUPLE(hashTuple)).t_len as usize),
            ));
        }

        /* Free this chunk. */
        dsa_free((*hashtable).area, chunk_shared);

        CHECK_FOR_INTERRUPTS();
    }
}

/*
 * Help repartition inner batches 1..n.
 */
unsafe fn ExecParallelHashRepartitionRest(hashtable: HashJoinTable) {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
    let old_nbatch: c_int = (*pstate).old_nbatch;
    let old_inner_tuples: *mut *mut SharedTuplestoreAccessor;
    let old_batches: *mut ParallelHashJoinBatch;
    let mut i: c_int;

    /* Get our hands on the previous generation of batches. */
    old_batches =
        dsa_get_address((*hashtable).area, (*pstate).old_batches) as *mut ParallelHashJoinBatch;
    old_inner_tuples = palloc0_array::<*mut SharedTuplestoreAccessor>(old_nbatch as Size);
    i = 1;
    while i < old_nbatch {
        let shared: *mut ParallelHashJoinBatch =
            NthParallelHashJoinBatch(hashtable, old_batches, i);

        *old_inner_tuples.offset(i as isize) = sts_attach(
            ParallelHashJoinBatchInner(shared),
            ParallelWorkerNumber.wrapping_add(1),
            &raw mut (*pstate).fileset,
        );
        i += 1;
    }

    /* Join in the effort to repartition them. */
    i = 1;
    while i < old_nbatch {
        let mut tuple: MinimalTuple;
        let mut hashvalue: uint32 = 0;

        /* Scan one partition from the previous generation. */
        sts_begin_parallel_scan(*old_inner_tuples.offset(i as isize));
        loop {
            tuple = sts_parallel_scan_next(
                *old_inner_tuples.offset(i as isize),
                &raw mut hashvalue as *mut c_void,
            );
            if tuple.is_null() {
                break;
            }
            let tuple_size: usize =
                MAXALIGN(HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize));
            let mut bucketno: c_int = 0;
            let mut batchno: c_int = 0;

            /* Decide which partition it goes to in the new generation. */
            ExecHashGetBucketAndBatch(hashtable, hashvalue, &raw mut bucketno, &raw mut batchno);

            (*(*hashtable).batches.offset(batchno as isize)).estimated_size =
                (*(*hashtable).batches.offset(batchno as isize))
                    .estimated_size
                    .wrapping_add(tuple_size);
            (*(*hashtable).batches.offset(batchno as isize)).ntuples =
                (*(*hashtable).batches.offset(batchno as isize))
                    .ntuples
                    .wrapping_add(1);
            (*(*hashtable).batches.offset(i as isize)).old_ntuples =
                (*(*hashtable).batches.offset(i as isize))
                    .old_ntuples
                    .wrapping_add(1);

            /* Store the tuple its new batch. */
            sts_puttuple(
                (*(*hashtable).batches.offset(batchno as isize)).inner_tuples,
                &raw mut hashvalue as *mut c_void,
                tuple,
            );

            CHECK_FOR_INTERRUPTS();
        }
        sts_end_parallel_scan(*old_inner_tuples.offset(i as isize));
        i += 1;
    }

    pfree(old_inner_tuples as *mut c_void);
}

/*
 * Transfer the backend-local per-batch counters to the shared totals.
 */
unsafe fn ExecParallelHashMergeCounters(hashtable: HashJoinTable) {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
    let mut i: c_int;

    LWLockAcquire(&raw mut (*pstate).lock, LW_EXCLUSIVE);
    (*pstate).total_tuples = 0;
    i = 0;
    while i < (*hashtable).nbatch {
        let batch: *mut ParallelHashJoinBatchAccessor = (*hashtable).batches.offset(i as isize);

        (*(*batch).shared).size = (*(*batch).shared).size.wrapping_add((*batch).size);
        (*(*batch).shared).estimated_size = (*(*batch).shared)
            .estimated_size
            .wrapping_add((*batch).estimated_size);
        (*(*batch).shared).ntuples = (*(*batch).shared).ntuples.wrapping_add((*batch).ntuples);
        (*(*batch).shared).old_ntuples = (*(*batch).shared)
            .old_ntuples
            .wrapping_add((*batch).old_ntuples);
        (*batch).size = 0;
        (*batch).estimated_size = 0;
        (*batch).ntuples = 0;
        (*batch).old_ntuples = 0;
        (*pstate).total_tuples = (*pstate)
            .total_tuples
            .wrapping_add((*(*batch).shared).ntuples);
        i += 1;
    }
    LWLockRelease(&raw mut (*pstate).lock);
}

/*
 * ExecHashIncreaseNumBuckets
 *		increase the original number of buckets in order to reduce
 *		number of tuples per bucket
 */
unsafe fn ExecHashIncreaseNumBuckets(hashtable: HashJoinTable) {
    let mut chunk: HashMemoryChunk;

    /* do nothing if not an increase (it's called increase for a reason) */
    if (*hashtable).nbuckets >= (*hashtable).nbuckets_optimal {
        return;
    }

    #[cfg(HJDEBUG)]
    printf!(
        "Hashjoin %p: increasing nbuckets %d => %d\n",
        hashtable as *mut c_void,
        (*hashtable).nbuckets,
        (*hashtable).nbuckets_optimal
    );

    (*hashtable).nbuckets = (*hashtable).nbuckets_optimal;
    (*hashtable).log2_nbuckets = (*hashtable).log2_nbuckets_optimal;

    Assert!((*hashtable).nbuckets > 1);
    Assert!((*hashtable).nbuckets <= (INT_MAX / 2));
    Assert!((*hashtable).nbuckets == (1 << (*hashtable).log2_nbuckets));

    /*
     * Just reallocate the proper number of buckets - we don't need to walk
     * through them - we can walk the dense-allocated chunks (just like in
     * ExecHashIncreaseNumBatches, but without all the copying into new
     * chunks)
     */
    (*hashtable).buckets.unshared = repalloc_array::<HashJoinTuple>(
        (*hashtable).buckets.unshared,
        (*hashtable).nbuckets as Size,
    );

    memset(
        (*hashtable).buckets.unshared as *mut c_void,
        0,
        ((*hashtable).nbuckets as usize).wrapping_mul(size_of::<HashJoinTuple>()),
    );

    /* scan through all tuples in all chunks to rebuild the hash table */
    chunk = (*hashtable).chunks;
    while !chunk.is_null() {
        /* process all tuples stored in this chunk */
        let mut idx: usize = 0;

        while idx < (*chunk).used {
            let hashTuple: HashJoinTuple = HASH_CHUNK_DATA(chunk).add(idx) as HashJoinTuple;
            let mut bucketno: c_int = 0;
            let mut batchno: c_int = 0;

            ExecHashGetBucketAndBatch(
                hashtable,
                (*hashTuple).hashvalue,
                &raw mut bucketno,
                &raw mut batchno,
            );

            /* add the tuple to the proper bucket */
            (*hashTuple).next.unshared = *(*hashtable).buckets.unshared.offset(bucketno as isize);
            *(*hashtable).buckets.unshared.offset(bucketno as isize) = hashTuple;

            /* advance index past the tuple */
            idx = idx.wrapping_add(MAXALIGN(
                HJTUPLE_OVERHEAD.wrapping_add((*HJTUPLE_MINTUPLE(hashTuple)).t_len as usize),
            ));
        }

        /* allow this loop to be cancellable */
        CHECK_FOR_INTERRUPTS();
        chunk = (*chunk).next.unshared;
    }
}

unsafe fn ExecParallelHashIncreaseNumBuckets(hashtable: HashJoinTable) {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
    let mut i: c_int;
    let mut chunk: HashMemoryChunk;
    let mut chunk_s: dsa_pointer = 0;

    Assert!(BarrierPhase(&raw mut (*pstate).build_barrier) == PHJ_BUILD_HASH_INNER);

    /*
     * It's unlikely, but we need to be prepared for new participants to show
     * up while we're in the middle of this operation so we need to switch on
     * barrier phase here.
     */
    /*
     * The C's switch falls through from each case into the next.  Each case's
     * statements run here when the phase is that case or an earlier one: the
     * or-patterns below list the case labels from which control reaches each
     * block.  There is no default.
     */
    let phase: c_int =
        PHJ_GROW_BUCKETS_PHASE(BarrierPhase(&raw mut (*pstate).grow_buckets_barrier));

    /* case PHJ_GROW_BUCKETS_ELECT: */
    if matches!(phase, PHJ_GROW_BUCKETS_ELECT) {
        /* Elect one participant to prepare to increase nbuckets. */
        if BarrierArriveAndWait(
            &raw mut (*pstate).grow_buckets_barrier,
            WAIT_EVENT_HASH_GROW_BUCKETS_ELECT,
        ) {
            let size: usize;
            let buckets: *mut dsa_pointer_atomic;

            /* Double the size of the bucket array. */
            (*pstate).nbuckets = (*pstate).nbuckets.wrapping_mul(2);
            size = ((*pstate).nbuckets as usize).wrapping_mul(size_of::<dsa_pointer_atomic>());
            (*(*(*hashtable).batches.offset(0)).shared).size = (*(*(*hashtable).batches.offset(0))
                .shared)
                .size
                .wrapping_add(size / 2);
            dsa_free(
                (*hashtable).area,
                (*(*(*hashtable).batches.offset(0)).shared).buckets,
            );
            (*(*(*hashtable).batches.offset(0)).shared).buckets =
                dsa_allocate((*hashtable).area, size);
            buckets = dsa_get_address(
                (*hashtable).area,
                (*(*(*hashtable).batches.offset(0)).shared).buckets,
            ) as *mut dsa_pointer_atomic;
            i = 0;
            while i < (*pstate).nbuckets {
                dsa_pointer_atomic_init(buckets.offset(i as isize), InvalidDsaPointer);
                i += 1;
            }

            /* Put the chunk list onto the work queue. */
            (*pstate).chunk_work_queue = (*(*(*hashtable).batches.offset(0)).shared).chunks;

            /* Clear the flag. */
            (*pstate).growth = PHJ_GROWTH_OK;
        }
        /* pg_fallthrough; */
    }

    /* case PHJ_GROW_BUCKETS_REALLOCATE: */
    if matches!(phase, PHJ_GROW_BUCKETS_ELECT | PHJ_GROW_BUCKETS_REALLOCATE) {
        /* Wait for the above to complete. */
        BarrierArriveAndWait(
            &raw mut (*pstate).grow_buckets_barrier,
            WAIT_EVENT_HASH_GROW_BUCKETS_REALLOCATE,
        );
        /* pg_fallthrough; */
    }

    /* case PHJ_GROW_BUCKETS_REINSERT: */
    if matches!(
        phase,
        PHJ_GROW_BUCKETS_ELECT | PHJ_GROW_BUCKETS_REALLOCATE | PHJ_GROW_BUCKETS_REINSERT
    ) {
        /* Reinsert all tuples into the hash table. */
        ExecParallelHashEnsureBatchAccessors(hashtable);
        ExecParallelHashTableSetCurrentBatch(hashtable, 0);
        loop {
            chunk = ExecParallelHashPopChunkQueue(hashtable, &raw mut chunk_s);
            if chunk.is_null() {
                break;
            }
            let mut idx: usize = 0;

            while idx < (*chunk).used {
                let hashTuple: HashJoinTuple = HASH_CHUNK_DATA(chunk).add(idx) as HashJoinTuple;
                let shared: dsa_pointer = chunk_s
                    .wrapping_add(HASH_CHUNK_HEADER_SIZE as dsa_pointer)
                    .wrapping_add(idx as dsa_pointer);
                let mut bucketno: c_int = 0;
                let mut batchno: c_int = 0;

                ExecHashGetBucketAndBatch(
                    hashtable,
                    (*hashTuple).hashvalue,
                    &raw mut bucketno,
                    &raw mut batchno,
                );
                Assert!(batchno == 0);

                /* add the tuple to the proper bucket */
                ExecParallelHashPushTuple(
                    (*hashtable).buckets.shared.offset(bucketno as isize),
                    hashTuple,
                    shared,
                );

                /* advance index past the tuple */
                idx = idx.wrapping_add(MAXALIGN(
                    HJTUPLE_OVERHEAD.wrapping_add((*HJTUPLE_MINTUPLE(hashTuple)).t_len as usize),
                ));
            }

            /* allow this loop to be cancellable */
            CHECK_FOR_INTERRUPTS();
        }
        BarrierArriveAndWait(
            &raw mut (*pstate).grow_buckets_barrier,
            WAIT_EVENT_HASH_GROW_BUCKETS_REINSERT,
        );
    }
}

/*
 * ExecHashTableInsert
 *		insert a tuple into the hash table depending on the hash value
 *		it may just go to a temp file for later batches
 *
 * Note: the passed TupleTableSlot may contain a regular, minimal, or virtual
 * tuple; the minimal case in particular is certain to happen while reloading
 * tuples from batch files.  We could save some cycles in the regular-tuple
 * case by not forcing the slot contents into minimal form; not clear if it's
 * worth the messiness required.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashTableInsert(
    hashtable: HashJoinTable,
    slot: *mut TupleTableSlot,
    hashvalue: uint32,
) {
    /* PERF: a virtual tuple for the current batch is formed in place */
    if ExecHashTableInsertVirtual(hashtable, slot, hashvalue, null_mut()) {
        return;
    }

    let mut shouldFree: bool = false;
    let tuple: MinimalTuple = ExecFetchSlotMinimalTuple(slot, &raw mut shouldFree);
    let mut bucketno: c_int = 0;
    let mut batchno: c_int = 0;

    ExecHashGetBucketAndBatch(hashtable, hashvalue, &raw mut bucketno, &raw mut batchno);

    /*
     * decide whether to put the tuple in the hash table or a temp file
     */
    if batchno == (*hashtable).curbatch {
        /*
         * put the tuple in hash table
         */
        let hashTuple: HashJoinTuple;
        let hashTupleSize: c_int;

        /* Create the HashJoinTuple */
        hashTupleSize = HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize) as c_int;
        hashTuple = dense_alloc(hashtable, hashTupleSize as Size) as HashJoinTuple;

        (*hashTuple).hashvalue = hashvalue;
        memcpy(
            HJTUPLE_MINTUPLE(hashTuple) as *mut c_void,
            tuple as *const c_void,
            (*tuple).t_len as usize,
        );

        /*
         * We always reset the tuple-matched flag on insertion.  This is okay
         * even when reloading a tuple from a batch file, since the tuple
         * could not possibly have been matched to an outer tuple before it
         * went into the batch file.
         */
        HeapTupleHeaderClearMatch(HJTUPLE_MINTUPLE(hashTuple));

        /* Push it onto the front of the bucket's list */
        (*hashTuple).next.unshared = *(*hashtable).buckets.unshared.offset(bucketno as isize);
        *(*hashtable).buckets.unshared.offset(bucketno as isize) = hashTuple;

        ExecHashTableInsertAccount(hashtable, hashTupleSize, null_mut());
    } else {
        /*
         * put the tuple into a temp file for later batches
         */
        Assert!(batchno > (*hashtable).curbatch);
        ExecHashJoinSaveTuple(
            tuple,
            hashvalue,
            (*hashtable).innerBatchFile.offset(batchno as isize),
            hashtable,
        );
    }

    if shouldFree {
        heap_free_minimal_tuple(tuple);
    }
}

/*
 * The end of ExecHashTableInsert's in-memory branch, after the tuple has been
 * pushed onto its bucket: the bucket count and space accounting.  (PERF: a
 * function of its own only so that ExecHashTableInsertVirtual runs the same
 * code.)
 */
#[inline(always)]
unsafe fn ExecHashTableInsertAccount(
    hashtable: HashJoinTable,
    hashTupleSize: c_int,
    pending: *mut HashPending,
) {
    /*
     * Increase the (optimal) number of buckets if we just exceeded the
     * NTUP_PER_BUCKET threshold, but only when there's still a single
     * batch.  Note that totalTuples - skewTuples is a reliable indicator
     * of the hash table's size only as long as there's just one batch.
     */
    if (*hashtable).nbatch == 1
        && ((*hashtable).totalTuples - (*hashtable).skewTuples)
            > (*hashtable).nbuckets_optimal.wrapping_mul(NTUP_PER_BUCKET) as f64
    {
        /* Guard against integer overflow and alloc size overflow */
        if (*hashtable).nbuckets_optimal <= INT_MAX / 2
            && (*hashtable).nbuckets_optimal.wrapping_mul(2) as usize
                <= MaxAllocSize / size_of::<HashJoinTuple>()
        {
            (*hashtable).nbuckets_optimal = (*hashtable).nbuckets_optimal.wrapping_mul(2);
            (*hashtable).log2_nbuckets_optimal = (*hashtable).log2_nbuckets_optimal.wrapping_add(1);
        }
    }

    /* Account for space used, and back off if we've used too much */
    (*hashtable).spaceUsed = (*hashtable).spaceUsed.wrapping_add(hashTupleSize as usize);
    if (*hashtable).spaceUsed > (*hashtable).spacePeak {
        (*hashtable).spacePeak = (*hashtable).spaceUsed;
    }
    if (*hashtable).spaceUsed.wrapping_add(
        ((*hashtable).nbuckets_optimal as usize).wrapping_mul(size_of::<HashJoinTuple>()),
    ) > (*hashtable).spaceAllowed
    {
        /* PERF: the buckets complete before they are rebuilt */
        if !pending.is_null() {
            HashPendingFlush(hashtable, pending);
        }
        ExecHashIncreaseNumBatches(hashtable);
    }
}

/*
 * PERF: deferred links into the buckets, while MultiExecPrivateHash builds
 * the table.
 *
 * Pushing a tuple onto its bucket's list reads and writes a random entry of
 * the bucket array, which for a big table misses the cache on nearly every
 * tuple.  Instead the tuple's link is queued here with a prefetch of that
 * entry, and done HASH_PENDING tuples later, when the entry has arrived.
 * The links are done in the order the tuples came, and every other reader or
 * writer of the bucket array (a skew-table insert, which can move tuples into
 * the buckets; ExecHashTableInsert's own path; ExecHashIncreaseNumBatches and
 * ExecHashIncreaseNumBuckets, which rebuild them from the chunks) runs only
 * after the queue has been emptied.  So every bucket's list is the same, in
 * the same order, whenever anything looks at it, and the tuples are in the
 * same chunks in the same order (dense_alloc is not deferred).  A prefetch
 * reads nothing the program sees.  An error during the build abandons the
 * table, queue and all, as it would 19.0's.
 */
const HASH_PENDING: usize = 8;

struct HashPending {
    n: usize,
    head: usize,
    tuples: [HashJoinTuple; HASH_PENDING],
    bucketnos: [c_int; HASH_PENDING],
}

/* hint that the bucket array entry p is about to be read and written */
#[inline(always)]
unsafe fn HashPrefetchBucket(p: *const HashJoinTuple) {
    #[cfg(target_arch = "aarch64")]
    core::arch::asm!("prfm pstl1keep, [{0}]", in(reg) p,
                     options(nostack, preserves_flags, readonly));
    #[cfg(target_arch = "x86_64")]
    core::arch::x86_64::_mm_prefetch::<{ core::arch::x86_64::_MM_HINT_T0 }>(p as *const i8);
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    let _ = p;
}

/* do the oldest queued link */
#[inline(always)]
unsafe fn HashPendingLinkOldest(hashtable: HashJoinTable, pending: *mut HashPending) {
    let i: usize = (*pending).head;
    let hashTuple: HashJoinTuple = (*pending).tuples[i];
    let bucketno: c_int = (*pending).bucketnos[i];

    /* Push it onto the front of the bucket's list */
    (*hashTuple).next.unshared = *(*hashtable).buckets.unshared.offset(bucketno as isize);
    *(*hashtable).buckets.unshared.offset(bucketno as isize) = hashTuple;

    (*pending).head = (i + 1) % HASH_PENDING;
    (*pending).n -= 1;
}

/* queue the link of hashTuple into bucket bucketno */
#[inline(always)]
unsafe fn HashPendingPush(
    hashtable: HashJoinTable,
    pending: *mut HashPending,
    hashTuple: HashJoinTuple,
    bucketno: c_int,
) {
    let i: usize;

    if (*pending).n == HASH_PENDING {
        HashPendingLinkOldest(hashtable, pending);
    }
    HashPrefetchBucket((*hashtable).buckets.unshared.offset(bucketno as isize));
    i = ((*pending).head + (*pending).n) % HASH_PENDING;
    (*pending).tuples[i] = hashTuple;
    (*pending).bucketnos[i] = bucketno;
    (*pending).n += 1;
}

/* do all queued links, oldest first */
#[inline(always)]
unsafe fn HashPendingFlush(hashtable: HashJoinTable, pending: *mut HashPending) {
    let mut n: usize = (*pending).n;

    while n > 0 {
        HashPendingLinkOldest(hashtable, pending);
        n -= 1;
    }
}

/*
 * PERF: ExecHashTableInsert for a virtual slot whose tuple goes into the
 * in-memory table.  19.0 forms the minimal tuple with
 * ExecFetchSlotMinimalTuple (heap_form_minimal_tuple: palloc0, fill), copies
 * it into the dense_alloc'd HashJoinTuple, and frees it.  This forms it in
 * the HashJoinTuple directly: the same length, the same zeroed bytes, the
 * same header and heap_fill_tuple on the same values, so the bytes in the
 * table are the same; the bucket, the accounting and everything after are
 * the same code.  Returns false, having done nothing, for any other case:
 * not a virtual slot, more columns than heap_form_minimal_tuple accepts (it
 * raises the error then), a tuple for a later batch, or a tuple big enough
 * for a chunk of its own (where dense_alloc's request could fail with a
 * message showing a different size than palloc0's).  With pending not NULL
 * the link into the bucket is queued there (see HashPending).
 */
#[inline(always)]
unsafe fn ExecHashTableInsertVirtual(
    hashtable: HashJoinTable,
    slot: *mut TupleTableSlot,
    hashvalue: uint32,
    pending: *mut HashPending,
) -> bool {
    let tupleDescriptor: TupleDesc;
    let values: *const Datum;
    let isnull: *const bool;
    let numberOfAttributes: c_int;
    let mut hasnull: bool = false;
    let mut len: Size;
    let data_len: Size;
    let hoff: c_int;
    let hashTupleSize: c_int;
    let hashTuple: HashJoinTuple;
    let tuple: MinimalTuple;
    let mut bucketno: c_int = 0;
    let mut batchno: c_int = 0;
    let mut i: c_int;

    if (*slot).tts_ops != &raw const TTSOpsVirtual {
        return false;
    }
    tupleDescriptor = (*slot).tts_tupleDescriptor;
    numberOfAttributes = (*tupleDescriptor).natts;
    if numberOfAttributes > MaxTupleAttributeNumber {
        return false;
    }

    ExecHashGetBucketAndBatch(hashtable, hashvalue, &raw mut bucketno, &raw mut batchno);
    if batchno != (*hashtable).curbatch {
        return false;
    }

    /* heap_form_minimal_tuple's size computation */
    values = (*slot).tts_values;
    isnull = (*slot).tts_isnull;
    i = 0;
    while i < numberOfAttributes {
        if *isnull.offset(i as isize) {
            hasnull = true;
            break;
        }
        i += 1;
    }
    len = SizeofMinimalTupleHeader;
    if hasnull {
        len = len.wrapping_add(BITMAPLEN(numberOfAttributes) as Size);
    }
    len = MAXALIGN(len); /* align user data safely */
    hoff = len as c_int;
    data_len = heap_compute_data_size(tupleDescriptor, values, isnull);
    len = len.wrapping_add(data_len);

    if MAXALIGN(HJTUPLE_OVERHEAD.wrapping_add(len)) > HASH_CHUNK_THRESHOLD {
        return false;
    }

    /* Create the HashJoinTuple */
    hashTupleSize = HJTUPLE_OVERHEAD.wrapping_add(len) as c_int;
    hashTuple = dense_alloc(hashtable, hashTupleSize as Size) as HashJoinTuple;

    (*hashTuple).hashvalue = hashvalue;

    /* heap_form_minimal_tuple's palloc0 and fill, in place */
    tuple = HJTUPLE_MINTUPLE(hashTuple);
    memset(tuple as *mut c_void, 0, len);
    (*tuple).t_len = len as uint32;
    /* HeapTupleHeaderSetNatts(tuple, numberOfAttributes), written out: */
    (*tuple).t_infomask2 =
        (((*tuple).t_infomask2 as c_int & !HEAP_NATTS_MASK) | numberOfAttributes) as uint16;
    (*tuple).t_hoff = (hoff as Size).wrapping_add(MINIMAL_TUPLE_OFFSET) as uint8;
    heap_fill_tuple(
        tupleDescriptor,
        values,
        isnull,
        (tuple as *mut c_char).add(hoff as usize),
        data_len,
        &raw mut (*tuple).t_infomask,
        if hasnull {
            (&raw mut (*tuple).t_bits).cast::<uint8>()
        } else {
            null_mut()
        },
    );

    /*
     * We always reset the tuple-matched flag on insertion (a no-op on a
     * freshly formed tuple, kept as ExecHashTableInsert has it).
     */
    HeapTupleHeaderClearMatch(tuple);

    /* Push it onto the front of the bucket's list (or queue that) */
    if pending.is_null() {
        (*hashTuple).next.unshared = *(*hashtable).buckets.unshared.offset(bucketno as isize);
        *(*hashtable).buckets.unshared.offset(bucketno as isize) = hashTuple;
    } else {
        HashPendingPush(hashtable, pending, hashTuple, bucketno);
    }

    ExecHashTableInsertAccount(hashtable, hashTupleSize, pending);

    true
}

/*
 * ExecParallelHashTableInsert
 *		insert a tuple into a shared hash table or shared batch tuplestore
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelHashTableInsert(
    hashtable: HashJoinTable,
    slot: *mut TupleTableSlot,
    hashvalue: uint32,
) {
    let mut shouldFree: bool = false;
    let tuple: MinimalTuple = ExecFetchSlotMinimalTuple(slot, &raw mut shouldFree);
    let mut shared: dsa_pointer = 0;
    let mut bucketno: c_int = 0;
    let mut batchno: c_int = 0;

    /* retry: (the C's goto retry is a continue of this loop) */
    'retry: loop {
        ExecHashGetBucketAndBatch(hashtable, hashvalue, &raw mut bucketno, &raw mut batchno);

        if batchno == 0 {
            let hashTuple: HashJoinTuple;

            /* Try to load it into memory. */
            Assert!(
                BarrierPhase(&raw mut (*(*hashtable).parallel_state).build_barrier)
                    == PHJ_BUILD_HASH_INNER
            );
            hashTuple = ExecParallelHashTupleAlloc(
                hashtable,
                HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize),
                &raw mut shared,
            );
            if hashTuple.is_null() {
                continue 'retry;
            }

            /* Store the hash value in the HashJoinTuple header. */
            (*hashTuple).hashvalue = hashvalue;
            memcpy(
                HJTUPLE_MINTUPLE(hashTuple) as *mut c_void,
                tuple as *const c_void,
                (*tuple).t_len as usize,
            );
            HeapTupleHeaderClearMatch(HJTUPLE_MINTUPLE(hashTuple));

            /* Push it onto the front of the bucket's list */
            ExecParallelHashPushTuple(
                (*hashtable).buckets.shared.offset(bucketno as isize),
                hashTuple,
                shared,
            );
        } else {
            let tuple_size: usize =
                MAXALIGN(HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize));

            Assert!(batchno > 0);

            /* Try to preallocate space in the batch if necessary. */
            if (*(*hashtable).batches.offset(batchno as isize)).preallocated < tuple_size {
                if !ExecParallelHashTuplePrealloc(hashtable, batchno, tuple_size) {
                    continue 'retry;
                }
            }

            Assert!((*(*hashtable).batches.offset(batchno as isize)).preallocated >= tuple_size);
            (*(*hashtable).batches.offset(batchno as isize)).preallocated =
                (*(*hashtable).batches.offset(batchno as isize))
                    .preallocated
                    .wrapping_sub(tuple_size);
            sts_puttuple(
                (*(*hashtable).batches.offset(batchno as isize)).inner_tuples,
                &raw const hashvalue as *mut c_void,
                tuple,
            );
        }
        break;
    }
    (*(*hashtable).batches.offset(batchno as isize)).ntuples =
        (*(*hashtable).batches.offset(batchno as isize))
            .ntuples
            .wrapping_add(1);

    if shouldFree {
        heap_free_minimal_tuple(tuple);
    }
}

/*
 * Insert a tuple into the current hash table.  Unlike
 * ExecParallelHashTableInsert, this version is not prepared to send the tuple
 * to other batches or to run out of memory, and should only be called with
 * tuples that belong in the current batch once growth has been disabled.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelHashTableInsertCurrentBatch(
    hashtable: HashJoinTable,
    slot: *mut TupleTableSlot,
    hashvalue: uint32,
) {
    let mut shouldFree: bool = false;
    let tuple: MinimalTuple = ExecFetchSlotMinimalTuple(slot, &raw mut shouldFree);
    let hashTuple: HashJoinTuple;
    let mut shared: dsa_pointer = 0;
    let mut batchno: c_int = 0;
    let mut bucketno: c_int = 0;

    ExecHashGetBucketAndBatch(hashtable, hashvalue, &raw mut bucketno, &raw mut batchno);
    Assert!(batchno == (*hashtable).curbatch);
    hashTuple = ExecParallelHashTupleAlloc(
        hashtable,
        HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize),
        &raw mut shared,
    );
    (*hashTuple).hashvalue = hashvalue;
    memcpy(
        HJTUPLE_MINTUPLE(hashTuple) as *mut c_void,
        tuple as *const c_void,
        (*tuple).t_len as usize,
    );
    HeapTupleHeaderClearMatch(HJTUPLE_MINTUPLE(hashTuple));
    ExecParallelHashPushTuple(
        (*hashtable).buckets.shared.offset(bucketno as isize),
        hashTuple,
        shared,
    );

    if shouldFree {
        heap_free_minimal_tuple(tuple);
    }
}

/*
 * ExecHashGetBucketAndBatch
 *		Determine the bucket number and batch number for a hash value
 *
 * Note: on-the-fly increases of nbatch must not change the bucket number
 * for a given hash code (since we don't move tuples to different hash
 * chains), and must only cause the batch number to remain the same or
 * increase.  Our algorithm is
 *		bucketno = hashvalue MOD nbuckets
 *		batchno = ROR(hashvalue, log2_nbuckets) MOD nbatch
 * where nbuckets and nbatch are both expected to be powers of 2, so we can
 * do the computations by shifting and masking.  (This assumes that all hash
 * functions are good about randomizing all their output bits, else we are
 * likely to have very skewed bucket or batch occupancy.)
 *
 * nbuckets and log2_nbuckets may change while nbatch == 1 because of dynamic
 * bucket count growth.  Once we start batching, the value is fixed and does
 * not change over the course of the join (making it possible to compute batch
 * number the way we do here).
 *
 * nbatch is always a power of 2; we increase it only by doubling it.  This
 * effectively adds one more bit to the top of the batchno.  In very large
 * joins, we might run out of bits to add, so we do this by rotating the hash
 * value.  This causes batchno to steal bits from bucketno when the number of
 * virtual buckets exceeds 2^32.  It's better to have longer bucket chains
 * than to lose the ability to divide batches.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashGetBucketAndBatch(
    hashtable: HashJoinTable,
    hashvalue: uint32,
    bucketno: *mut c_int,
    batchno: *mut c_int,
) {
    let nbuckets: uint32 = (*hashtable).nbuckets as uint32;
    let nbatch: uint32 = (*hashtable).nbatch as uint32;

    if nbatch > 1 {
        *bucketno = (hashvalue & nbuckets.wrapping_sub(1)) as c_int;
        *batchno = (pg_rotate_right32(hashvalue, (*hashtable).log2_nbuckets)
            & nbatch.wrapping_sub(1)) as c_int;
    } else {
        *bucketno = (hashvalue & nbuckets.wrapping_sub(1)) as c_int;
        *batchno = 0;
    }
}

/*
 * ExecScanHashBucket
 *		scan a hash bucket for matches to the current outer tuple
 *
 * The current outer tuple must be stored in econtext->ecxt_outertuple.
 *
 * On success, the inner tuple is stored into hjstate->hj_CurTuple and
 * econtext->ecxt_innertuple, using hjstate->hj_HashTupleSlot as the slot
 * for the latter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecScanHashBucket(
    hjstate: *mut HashJoinState,
    econtext: *mut ExprContext,
) -> bool {
    ExecScanHashBucketInline(hjstate, econtext)
}

/*
 * PERF: ExecScanHashBucket's walk of the bucket chain, inlined into
 * ExecHashJoin.  19.0 calls ExecScanHashBucket for every outer tuple and
 * walks the chain there, comparing each tuple's stored hash value before
 * looking at the tuple.  Most probes find an empty bucket or no tuple with
 * an equal hash value; this walk is the same and returns the same false
 * without a call.  At the first tuple whose hash value is equal the rest of
 * 19.0's loop runs, out of line, from that tuple (ExecScanHashBucketFrom):
 * the same tuples are tested in the same order with the same state set.
 */
#[inline(always)]
pub(crate) unsafe fn ExecScanHashBucketInline(
    hjstate: *mut HashJoinState,
    econtext: *mut ExprContext,
) -> bool {
    let hashtable: HashJoinTable = (*hjstate).hj_HashTable;
    let mut hashTuple: HashJoinTuple = (*hjstate).hj_CurTuple;
    let hashvalue: uint32 = (*hjstate).hj_CurHashValue;

    /*
     * hj_CurTuple is the address of the tuple last returned from the current
     * bucket, or NULL if it's time to start scanning a new bucket.
     *
     * If the tuple hashed to a skew bucket then scan the skew bucket
     * otherwise scan the standard hashtable bucket.
     */
    if !hashTuple.is_null() {
        hashTuple = (*hashTuple).next.unshared;
    } else if (*hjstate).hj_CurSkewBucketNo != INVALID_SKEW_BUCKET_NO {
        hashTuple = (**(*hashtable)
            .skewBucket
            .offset((*hjstate).hj_CurSkewBucketNo as isize))
        .tuples;
    } else {
        hashTuple = *(*hashtable)
            .buckets
            .unshared
            .offset((*hjstate).hj_CurBucketNo as isize);
    }

    while !hashTuple.is_null() {
        if (*hashTuple).hashvalue == hashvalue {
            return ExecScanHashBucketFrom(hjstate, econtext, hashTuple);
        }
        hashTuple = (*hashTuple).next.unshared;
    }

    /*
     * no match
     */
    false
}

/*
 * The rest of ExecScanHashBucket's loop, from 'hashTuple', a tuple of the
 * bucket chain whose hash value equals the current outer tuple's.
 */
#[inline(never)]
unsafe fn ExecScanHashBucketFrom(
    hjstate: *mut HashJoinState,
    econtext: *mut ExprContext,
    mut hashTuple: HashJoinTuple,
) -> bool {
    let hjclauses: *mut ExprState = (*hjstate).hashclauses;
    let hashtable: HashJoinTable = (*hjstate).hj_HashTable;
    let hashvalue: uint32 = (*hjstate).hj_CurHashValue;

    while !hashTuple.is_null() {
        if (*hashTuple).hashvalue == hashvalue {
            let inntuple: *mut TupleTableSlot;

            /* PERF: the hash clause tested directly; see HashJoinFast */
            match HashJoinFastQual(hashtable, HJTUPLE_MINTUPLE(hashTuple), econtext) {
                HJ_FAST_FALSE => {
                    /* ExecQualAndReset's reset */
                    HashJoinResetPerTuple(econtext);
                    hashTuple = (*hashTuple).next.unshared;
                    continue;
                }
                HJ_FAST_TRUE => {
                    inntuple = ExecStoreMinimalTuple(
                        HJTUPLE_MINTUPLE(hashTuple),
                        (*hjstate).hj_HashTupleSlot,
                        false, /* do not pfree */
                    );
                    (*econtext).ecxt_innertuple = inntuple;
                    /* ExecQualAndReset's reset */
                    HashJoinResetPerTuple(econtext);
                    (*hjstate).hj_CurTuple = hashTuple;
                    return true;
                }
                _ => {}
            }

            /* insert hashtable's tuple into exec slot so ExecQual sees it */
            inntuple = ExecStoreMinimalTuple(
                HJTUPLE_MINTUPLE(hashTuple),
                (*hjstate).hj_HashTupleSlot,
                false, /* do not pfree */
            );
            (*econtext).ecxt_innertuple = inntuple;

            if ExecQualAndReset(hjclauses, econtext) {
                (*hjstate).hj_CurTuple = hashTuple;
                return true;
            }
        }

        hashTuple = (*hashTuple).next.unshared;
    }

    /*
     * no match
     */
    false
}

/* HashJoinFastQual's results */
const HJ_FAST_FALSE: c_int = 0;
const HJ_FAST_TRUE: c_int = 1;
const HJ_FAST_UNKNOWN: c_int = 2;

/*
 * PERF: the hash clause's value for the inner tuple tuple and the current
 * outer tuple, computed directly (see HashJoinFast): HJ_FAST_TRUE or
 * HJ_FAST_FALSE as ExecQual would give, or HJ_FAST_UNKNOWN where the caller
 * must run the ExprState (no fast comparison for this join, or a tuple with
 * NULLs or fewer attributes, where the key's offset is not the fixed one).
 * The operator is strict, so a NULL outer key makes the clause NULL: false.
 */
#[inline(always)]
unsafe fn HashJoinFastQual(
    hashtable: HashJoinTable,
    tuple: MinimalTuple,
    econtext: *mut ExprContext,
) -> c_int {
    let fast: *const HashJoinFast = HashJoinTableFast(hashtable);
    let mut isnull: bool = false;
    let d: Datum;
    let p: *const c_char;
    let equal: bool;

    if (*fast).eq_width == 0
        || ((*tuple).t_infomask as c_int & HEAP_HASNULL) != 0
        /* HeapTupleHeaderGetNatts(tuple), written out for a MinimalTuple */
        || ((*tuple).t_infomask2 as c_int & HEAP_NATTS_MASK) < (*fast).inner_attno as c_int
    {
        return HJ_FAST_UNKNOWN;
    }
    d = slot_getattr(
        (*econtext).ecxt_outertuple,
        (*fast).outer_attno as c_int,
        &raw mut isnull,
    );
    if isnull {
        return HJ_FAST_FALSE;
    }
    p = (tuple as *const c_char)
        .add((*tuple).t_hoff as usize - MINIMAL_TUPLE_OFFSET + (*fast).inner_off as usize);
    equal = match (*fast).eq_width {
        2 => DatumGetInt16(d) == p.cast::<int16>().read(),
        4 => DatumGetInt32(d) == p.cast::<int32>().read(),
        _ => DatumGetInt64(d) == p.cast::<int64>().read(),
    };
    if equal { HJ_FAST_TRUE } else { HJ_FAST_FALSE }
}

/*
 * MemoryContextReset(econtext->ecxt_per_tuple_memory), with its two tests
 * made here so that the common case (nothing to do) makes no call.
 */
#[inline(always)]
unsafe fn HashJoinResetPerTuple(econtext: *mut ExprContext) {
    let cxt: MemoryContext = (*econtext).ecxt_per_tuple_memory;

    if !(*cxt).firstchild.is_null() || !(*cxt).isReset {
        MemoryContextReset(cxt);
    }
}

/*
 * ExecParallelScanHashBucket
 *		scan a hash bucket for matches to the current outer tuple
 *
 * The current outer tuple must be stored in econtext->ecxt_outertuple.
 *
 * On success, the inner tuple is stored into hjstate->hj_CurTuple and
 * econtext->ecxt_innertuple, using hjstate->hj_HashTupleSlot as the slot
 * for the latter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelScanHashBucket(
    hjstate: *mut HashJoinState,
    econtext: *mut ExprContext,
) -> bool {
    let hjclauses: *mut ExprState = (*hjstate).hashclauses;
    let hashtable: HashJoinTable = (*hjstate).hj_HashTable;
    let mut hashTuple: HashJoinTuple = (*hjstate).hj_CurTuple;
    let hashvalue: uint32 = (*hjstate).hj_CurHashValue;

    /*
     * hj_CurTuple is the address of the tuple last returned from the current
     * bucket, or NULL if it's time to start scanning a new bucket.
     */
    if !hashTuple.is_null() {
        hashTuple = ExecParallelHashNextTuple(hashtable, hashTuple);
    } else {
        hashTuple = ExecParallelHashFirstTuple(hashtable, (*hjstate).hj_CurBucketNo);
    }

    while !hashTuple.is_null() {
        if (*hashTuple).hashvalue == hashvalue {
            let inntuple: *mut TupleTableSlot;

            /* insert hashtable's tuple into exec slot so ExecQual sees it */
            inntuple = ExecStoreMinimalTuple(
                HJTUPLE_MINTUPLE(hashTuple),
                (*hjstate).hj_HashTupleSlot,
                false, /* do not pfree */
            );
            (*econtext).ecxt_innertuple = inntuple;

            if ExecQualAndReset(hjclauses, econtext) {
                (*hjstate).hj_CurTuple = hashTuple;
                return true;
            }
        }

        hashTuple = ExecParallelHashNextTuple(hashtable, hashTuple);
    }

    /*
     * no match
     */
    false
}

/*
 * ExecPrepHashTableForUnmatched
 *		set up for a series of ExecScanHashTableForUnmatched calls
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecPrepHashTableForUnmatched(hjstate: *mut HashJoinState) {
    /*----------
     * During this scan we use the HashJoinState fields as follows:
     *
     * hj_CurBucketNo: next regular bucket to scan
     * hj_CurSkewBucketNo: next skew bucket (an index into skewBucketNums)
     * hj_CurTuple: last tuple returned, or NULL to start next bucket
     *----------
     */
    (*hjstate).hj_CurBucketNo = 0;
    (*hjstate).hj_CurSkewBucketNo = 0;
    (*hjstate).hj_CurTuple = null_mut();
}

/*
 * Decide if this process is allowed to run the unmatched scan.  If so, the
 * batch barrier is advanced to PHJ_BATCH_SCAN and true is returned.
 * Otherwise the batch is detached and false is returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelPrepHashTableForUnmatched(
    hjstate: *mut HashJoinState,
) -> bool {
    let hashtable: HashJoinTable = (*hjstate).hj_HashTable;
    let curbatch: c_int = (*hashtable).curbatch;
    let batch: *mut ParallelHashJoinBatch =
        (*(*hashtable).batches.offset(curbatch as isize)).shared;

    Assert!(BarrierPhase(&raw mut (*batch).batch_barrier) == PHJ_BATCH_PROBE);

    /*
     * It would not be deadlock-free to wait on the batch barrier, because it
     * is in PHJ_BATCH_PROBE phase, and thus processes attached to it have
     * already emitted tuples.  Therefore, we'll hold a wait-free election:
     * only one process can continue to the next phase, and all others detach
     * from this batch.  They can still go any work on other batches, if there
     * are any.
     */
    if !BarrierArriveAndDetachExceptLast(&raw mut (*batch).batch_barrier) {
        /* This process considers the batch to be done. */
        (*(*hashtable).batches.offset((*hashtable).curbatch as isize)).done = true;

        /* Make sure any temporary files are closed. */
        sts_end_parallel_scan((*(*hashtable).batches.offset(curbatch as isize)).inner_tuples);
        sts_end_parallel_scan((*(*hashtable).batches.offset(curbatch as isize)).outer_tuples);

        /*
         * Track largest batch we've seen, which would normally happen in
         * ExecHashTableDetachBatch().
         */
        (*hashtable).spacePeak = Max(
            (*hashtable).spacePeak,
            (*batch).size.wrapping_add(
                size_of::<dsa_pointer_atomic>().wrapping_mul((*hashtable).nbuckets as usize),
            ),
        );
        (*hashtable).curbatch = -1;
        return false;
    }

    /* Now we are alone with this batch. */
    Assert!(BarrierPhase(&raw mut (*batch).batch_barrier) == PHJ_BATCH_SCAN);

    /*
     * Has another process decided to give up early and command all processes
     * to skip the unmatched scan?
     */
    if (*batch).skip_unmatched {
        (*(*hashtable).batches.offset((*hashtable).curbatch as isize)).done = true;
        ExecHashTableDetachBatch(hashtable);
        return false;
    }

    /* Now prepare the process local state, just as for non-parallel join. */
    ExecPrepHashTableForUnmatched(hjstate);

    true
}

/*
 * ExecScanHashTableForUnmatched
 *		scan the hash table for unmatched inner tuples
 *
 * On success, the inner tuple is stored into hjstate->hj_CurTuple and
 * econtext->ecxt_innertuple, using hjstate->hj_HashTupleSlot as the slot
 * for the latter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecScanHashTableForUnmatched(
    hjstate: *mut HashJoinState,
    econtext: *mut ExprContext,
) -> bool {
    let hashtable: HashJoinTable = (*hjstate).hj_HashTable;
    let mut hashTuple: HashJoinTuple = (*hjstate).hj_CurTuple;

    loop {
        /*
         * hj_CurTuple is the address of the tuple last returned from the
         * current bucket, or NULL if it's time to start scanning a new
         * bucket.
         */
        if !hashTuple.is_null() {
            hashTuple = (*hashTuple).next.unshared;
        } else if (*hjstate).hj_CurBucketNo < (*hashtable).nbuckets {
            hashTuple = *(*hashtable)
                .buckets
                .unshared
                .offset((*hjstate).hj_CurBucketNo as isize);
            (*hjstate).hj_CurBucketNo += 1;
        } else if (*hjstate).hj_CurSkewBucketNo < (*hashtable).nSkewBuckets {
            let j: c_int = *(*hashtable)
                .skewBucketNums
                .offset((*hjstate).hj_CurSkewBucketNo as isize);

            hashTuple = (**(*hashtable).skewBucket.offset(j as isize)).tuples;
            (*hjstate).hj_CurSkewBucketNo += 1;
        } else {
            break; /* finished all buckets */
        }

        while !hashTuple.is_null() {
            if !HeapTupleHeaderHasMatch(HJTUPLE_MINTUPLE(hashTuple)) {
                let inntuple: *mut TupleTableSlot;

                /* insert hashtable's tuple into exec slot */
                inntuple = ExecStoreMinimalTuple(
                    HJTUPLE_MINTUPLE(hashTuple),
                    (*hjstate).hj_HashTupleSlot,
                    false, /* do not pfree */
                );
                (*econtext).ecxt_innertuple = inntuple;

                /*
                 * Reset temp memory each time; although this function doesn't
                 * do any qual eval, the caller will, so let's keep it
                 * parallel to ExecScanHashBucket.
                 */
                ResetExprContext(econtext);

                (*hjstate).hj_CurTuple = hashTuple;
                return true;
            }

            hashTuple = (*hashTuple).next.unshared;
        }

        /* allow this loop to be cancellable */
        CHECK_FOR_INTERRUPTS();
    }

    /*
     * no more unmatched tuples
     */
    false
}

/*
 * ExecParallelScanHashTableForUnmatched
 *		scan the hash table for unmatched inner tuples, in parallel join
 *
 * On success, the inner tuple is stored into hjstate->hj_CurTuple and
 * econtext->ecxt_innertuple, using hjstate->hj_HashTupleSlot as the slot
 * for the latter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelScanHashTableForUnmatched(
    hjstate: *mut HashJoinState,
    econtext: *mut ExprContext,
) -> bool {
    let hashtable: HashJoinTable = (*hjstate).hj_HashTable;
    let mut hashTuple: HashJoinTuple = (*hjstate).hj_CurTuple;

    loop {
        /*
         * hj_CurTuple is the address of the tuple last returned from the
         * current bucket, or NULL if it's time to start scanning a new
         * bucket.
         */
        if !hashTuple.is_null() {
            hashTuple = ExecParallelHashNextTuple(hashtable, hashTuple);
        } else if (*hjstate).hj_CurBucketNo < (*hashtable).nbuckets {
            /* hj_CurBucketNo++: the old value is passed */
            hashTuple = ExecParallelHashFirstTuple(hashtable, {
                let bucketno: c_int = (*hjstate).hj_CurBucketNo;
                (*hjstate).hj_CurBucketNo += 1;
                bucketno
            });
        } else {
            break; /* finished all buckets */
        }

        while !hashTuple.is_null() {
            if !HeapTupleHeaderHasMatch(HJTUPLE_MINTUPLE(hashTuple)) {
                let inntuple: *mut TupleTableSlot;

                /* insert hashtable's tuple into exec slot */
                inntuple = ExecStoreMinimalTuple(
                    HJTUPLE_MINTUPLE(hashTuple),
                    (*hjstate).hj_HashTupleSlot,
                    false, /* do not pfree */
                );
                (*econtext).ecxt_innertuple = inntuple;

                /*
                 * Reset temp memory each time; although this function doesn't
                 * do any qual eval, the caller will, so let's keep it
                 * parallel to ExecScanHashBucket.
                 */
                ResetExprContext(econtext);

                (*hjstate).hj_CurTuple = hashTuple;
                return true;
            }

            hashTuple = ExecParallelHashNextTuple(hashtable, hashTuple);
        }

        /* allow this loop to be cancellable */
        CHECK_FOR_INTERRUPTS();
    }

    /*
     * no more unmatched tuples
     */
    false
}

/*
 * ExecHashTableReset
 *
 *		reset hash table header for new batch
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashTableReset(hashtable: HashJoinTable) {
    let oldcxt: MemoryContext;
    let nbuckets: c_int = (*hashtable).nbuckets;

    /*
     * Release all the hash buckets and tuples acquired in the prior pass, and
     * reinitialize the context for a new pass.
     */
    MemoryContextReset((*hashtable).batchCxt);
    oldcxt = MemoryContextSwitchTo((*hashtable).batchCxt);

    /* Reallocate and reinitialize the hash bucket headers. */
    (*hashtable).buckets.unshared = palloc0_array::<HashJoinTuple>(nbuckets as Size);

    (*hashtable).spaceUsed = 0;

    MemoryContextSwitchTo(oldcxt);

    /* Forget the chunks (the memory was freed by the context reset above). */
    (*hashtable).chunks = null_mut();
}

/*
 * ExecHashTableResetMatchFlags
 *		Clear all the HeapTupleHeaderHasMatch flags in the table
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashTableResetMatchFlags(hashtable: HashJoinTable) {
    let mut tuple: HashJoinTuple;
    let mut i: c_int;

    /* Reset all flags in the main table ... */
    i = 0;
    while i < (*hashtable).nbuckets {
        tuple = *(*hashtable).buckets.unshared.offset(i as isize);
        while !tuple.is_null() {
            HeapTupleHeaderClearMatch(HJTUPLE_MINTUPLE(tuple));
            tuple = (*tuple).next.unshared;
        }
        i += 1;
    }

    /* ... and the same for the skew buckets, if any */
    i = 0;
    while i < (*hashtable).nSkewBuckets {
        let j: c_int = *(*hashtable).skewBucketNums.offset(i as isize);
        let skewBucket: *mut HashSkewBucket = *(*hashtable).skewBucket.offset(j as isize);

        tuple = (*skewBucket).tuples;
        while !tuple.is_null() {
            HeapTupleHeaderClearMatch(HJTUPLE_MINTUPLE(tuple));
            tuple = (*tuple).next.unshared;
        }
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanHash(node: *mut HashState) {
    let outerPlan: *mut PlanState = outerPlanState(node);

    /*
     * if chgParam of subnode is not null then plan will be re-scanned by
     * first ExecProcNode.
     */
    if (*outerPlan).chgParam.is_null() {
        ExecReScan(outerPlan);
    }
}

/*
 * ExecHashBuildSkewHash
 *
 *		Set up for skew optimization if we can identify the most common values
 *		(MCVs) of the outer relation's join key.  We make a skew hash bucket
 *		for the hash value of each MCV, up to the number of slots allowed
 *		based on available memory.
 */
unsafe fn ExecHashBuildSkewHash(
    hashstate: *mut HashState,
    hashtable: HashJoinTable,
    node: *mut Hash,
    mut mcvsToUse: c_int,
) {
    let statsTuple: *mut HeapTupleData;
    /* filled in by get_attstatsslot */
    let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

    /* Do nothing if planner didn't identify the outer relation's join key */
    if !OidIsValid((*node).skewTable) {
        return;
    }
    /* Also, do nothing if we don't have room for at least one skew bucket */
    if mcvsToUse <= 0 {
        return;
    }

    /*
     * Try to find the MCV statistics for the outer relation's join key.
     */
    statsTuple = SearchSysCache3(
        STATRELATTINH,
        ObjectIdGetDatum((*node).skewTable),
        Int16GetDatum((*node).skewColumn),
        BoolGetDatum((*node).skewInherit),
    );
    if !HeapTupleIsValid(statsTuple) {
        return;
    }

    if get_attstatsslot(
        sslot.as_mut_ptr(),
        statsTuple,
        STATISTIC_KIND_MCV,
        InvalidOid,
        ATTSTATSSLOT_VALUES | ATTSTATSSLOT_NUMBERS,
    ) {
        let mut frac: f64;
        let mut nbuckets: c_int;
        let mut i: c_int;

        if mcvsToUse > (*sslot.as_ptr()).nvalues {
            mcvsToUse = (*sslot.as_ptr()).nvalues;
        }

        /*
         * Calculate the expected fraction of outer relation that will
         * participate in the skew optimization.  If this isn't at least
         * SKEW_MIN_OUTER_FRACTION, don't use skew optimization.
         */
        frac = 0.0;
        i = 0;
        while i < mcvsToUse {
            frac += *(*sslot.as_ptr()).numbers.offset(i as isize) as f64;
            i += 1;
        }
        if frac < SKEW_MIN_OUTER_FRACTION {
            free_attstatsslot(sslot.as_mut_ptr());
            ReleaseSysCache(statsTuple);
            return;
        }

        /*
         * Okay, set up the skew hashtable.
         *
         * skewBucket[] is an open addressing hashtable with a power of 2 size
         * that is greater than the number of MCV values.  (This ensures there
         * will be at least one null entry, so searches will always
         * terminate.)
         *
         * Note: this code could fail if mcvsToUse exceeds INT_MAX/8 or
         * MaxAllocSize/sizeof(void *)/8, but that is not currently possible
         * since we limit pg_statistic entries to much less than that.
         */
        nbuckets = pg_nextpower2_32(mcvsToUse.wrapping_add(1) as uint32) as c_int;
        /* use two more bits just to help avoid collisions */
        nbuckets <<= 2;

        (*hashtable).skewEnabled = true;
        (*hashtable).skewBucketLen = nbuckets;

        /*
         * We allocate the bucket memory in the hashtable's batch context. It
         * is only needed during the first batch, and this ensures it will be
         * automatically removed once the first batch is done.
         */
        (*hashtable).skewBucket = MemoryContextAllocZero(
            (*hashtable).batchCxt,
            (nbuckets as usize).wrapping_mul(size_of::<*mut HashSkewBucket>()),
        ) as *mut *mut HashSkewBucket;
        (*hashtable).skewBucketNums = MemoryContextAllocZero(
            (*hashtable).batchCxt,
            (mcvsToUse as usize).wrapping_mul(size_of::<c_int>()),
        ) as *mut c_int;

        (*hashtable).spaceUsed = (*hashtable).spaceUsed.wrapping_add(
            (nbuckets as usize)
                .wrapping_mul(size_of::<*mut HashSkewBucket>())
                .wrapping_add((mcvsToUse as usize).wrapping_mul(size_of::<c_int>())),
        );
        (*hashtable).spaceUsedSkew = (*hashtable).spaceUsedSkew.wrapping_add(
            (nbuckets as usize)
                .wrapping_mul(size_of::<*mut HashSkewBucket>())
                .wrapping_add((mcvsToUse as usize).wrapping_mul(size_of::<c_int>())),
        );
        if (*hashtable).spaceUsed > (*hashtable).spacePeak {
            (*hashtable).spacePeak = (*hashtable).spaceUsed;
        }

        /*
         * Create a skew bucket for each MCV hash value.
         *
         * Note: it is very important that we create the buckets in order of
         * decreasing MCV frequency.  If we have to remove some buckets, they
         * must be removed in reverse order of creation (see notes in
         * ExecHashRemoveNextSkewBucket) and we want the least common MCVs to
         * be removed first.
         */

        i = 0;
        while i < mcvsToUse {
            let hashvalue: uint32;
            let mut bucket: c_int;

            hashvalue = DatumGetUInt32(FunctionCall1Coll(
                (*hashstate).skew_hashfunction,
                (*hashstate).skew_collation,
                *(*sslot.as_ptr()).values.offset(i as isize),
            ));

            /*
             * While we have not hit a hole in the hashtable and have not hit
             * the desired bucket, we have collided with some previous hash
             * value, so try the next bucket location.  NB: this code must
             * match ExecHashGetSkewBucket.
             */
            bucket = (hashvalue & (nbuckets.wrapping_sub(1) as uint32)) as c_int;
            while !(*(*hashtable).skewBucket.offset(bucket as isize)).is_null()
                && (**(*hashtable).skewBucket.offset(bucket as isize)).hashvalue != hashvalue
            {
                bucket = bucket.wrapping_add(1) & nbuckets.wrapping_sub(1);
            }

            /*
             * If we found an existing bucket with the same hashvalue, leave
             * it alone.  It's okay for two MCVs to share a hashvalue.
             */
            if !(*(*hashtable).skewBucket.offset(bucket as isize)).is_null() {
                i += 1;
                continue;
            }

            /* Okay, create a new skew bucket for this hashvalue. */
            *(*hashtable).skewBucket.offset(bucket as isize) =
                MemoryContextAlloc((*hashtable).batchCxt, size_of::<HashSkewBucket>())
                    as *mut HashSkewBucket;
            (**(*hashtable).skewBucket.offset(bucket as isize)).hashvalue = hashvalue;
            (**(*hashtable).skewBucket.offset(bucket as isize)).tuples = null_mut();
            *(*hashtable)
                .skewBucketNums
                .offset((*hashtable).nSkewBuckets as isize) = bucket;
            (*hashtable).nSkewBuckets += 1;
            (*hashtable).spaceUsed = (*hashtable).spaceUsed.wrapping_add(SKEW_BUCKET_OVERHEAD);
            (*hashtable).spaceUsedSkew = (*hashtable)
                .spaceUsedSkew
                .wrapping_add(SKEW_BUCKET_OVERHEAD);
            if (*hashtable).spaceUsed > (*hashtable).spacePeak {
                (*hashtable).spacePeak = (*hashtable).spaceUsed;
            }
            i += 1;
        }

        free_attstatsslot(sslot.as_mut_ptr());
    }

    ReleaseSysCache(statsTuple);
}

/*
 * ExecHashGetSkewBucket
 *
 *		Returns the index of the skew bucket for this hashvalue,
 *		or INVALID_SKEW_BUCKET_NO if the hashvalue is not
 *		associated with any active skew bucket.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashGetSkewBucket(
    hashtable: HashJoinTable,
    hashvalue: uint32,
) -> c_int {
    let mut bucket: c_int;

    /*
     * Always return INVALID_SKEW_BUCKET_NO if not doing skew optimization (in
     * particular, this happens after the initial batch is done).
     */
    if !(*hashtable).skewEnabled {
        return INVALID_SKEW_BUCKET_NO;
    }

    /*
     * Since skewBucketLen is a power of 2, we can do a modulo by ANDing.
     */
    bucket = (hashvalue & ((*hashtable).skewBucketLen.wrapping_sub(1) as uint32)) as c_int;

    /*
     * While we have not hit a hole in the hashtable and have not hit the
     * desired bucket, we have collided with some other hash value, so try the
     * next bucket location.
     */
    while !(*(*hashtable).skewBucket.offset(bucket as isize)).is_null()
        && (**(*hashtable).skewBucket.offset(bucket as isize)).hashvalue != hashvalue
    {
        bucket = bucket.wrapping_add(1) & (*hashtable).skewBucketLen.wrapping_sub(1);
    }

    /*
     * Found the desired bucket?
     */
    if !(*(*hashtable).skewBucket.offset(bucket as isize)).is_null() {
        return bucket;
    }

    /*
     * There must not be any hashtable entry for this hash value.
     */
    INVALID_SKEW_BUCKET_NO
}

/*
 * ExecHashSkewTableInsert
 *
 *		Insert a tuple into the skew hashtable.
 *
 * This should generally match up with the current-batch case in
 * ExecHashTableInsert.
 */
unsafe fn ExecHashSkewTableInsert(
    hashtable: HashJoinTable,
    slot: *mut TupleTableSlot,
    hashvalue: uint32,
    bucketNumber: c_int,
) {
    let mut shouldFree: bool = false;
    let tuple: MinimalTuple = ExecFetchSlotMinimalTuple(slot, &raw mut shouldFree);
    let hashTuple: HashJoinTuple;
    let hashTupleSize: c_int;

    /* Create the HashJoinTuple */
    hashTupleSize = HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize) as c_int;
    hashTuple = MemoryContextAlloc((*hashtable).batchCxt, hashTupleSize as Size) as HashJoinTuple;
    (*hashTuple).hashvalue = hashvalue;
    memcpy(
        HJTUPLE_MINTUPLE(hashTuple) as *mut c_void,
        tuple as *const c_void,
        (*tuple).t_len as usize,
    );
    HeapTupleHeaderClearMatch(HJTUPLE_MINTUPLE(hashTuple));

    /* Push it onto the front of the skew bucket's list */
    (*hashTuple).next.unshared = (**(*hashtable).skewBucket.offset(bucketNumber as isize)).tuples;
    (**(*hashtable).skewBucket.offset(bucketNumber as isize)).tuples = hashTuple;
    Assert!(hashTuple != (*hashTuple).next.unshared);

    /* Account for space used, and back off if we've used too much */
    (*hashtable).skewTuples += 1.0;
    (*hashtable).spaceUsed = (*hashtable).spaceUsed.wrapping_add(hashTupleSize as usize);
    (*hashtable).spaceUsedSkew = (*hashtable)
        .spaceUsedSkew
        .wrapping_add(hashTupleSize as usize);
    if (*hashtable).spaceUsed > (*hashtable).spacePeak {
        (*hashtable).spacePeak = (*hashtable).spaceUsed;
    }
    #[allow(clippy::while_immutable_condition)] /* the callee changes them */
    while (*hashtable).spaceUsedSkew > (*hashtable).spaceAllowedSkew {
        ExecHashRemoveNextSkewBucket(hashtable);
    }

    /* Check we are not over the total spaceAllowed, either */
    if (*hashtable).spaceUsed > (*hashtable).spaceAllowed {
        ExecHashIncreaseNumBatches(hashtable);
    }

    if shouldFree {
        heap_free_minimal_tuple(tuple);
    }
}

/*
 *		ExecHashRemoveNextSkewBucket
 *
 *		Remove the least valuable skew bucket by pushing its tuples into
 *		the main hash table.
 */
unsafe fn ExecHashRemoveNextSkewBucket(hashtable: HashJoinTable) {
    let bucketToRemove: c_int;
    let bucket: *mut HashSkewBucket;
    let hashvalue: uint32;
    let mut bucketno: c_int = 0;
    let mut batchno: c_int = 0;
    let mut hashTuple: HashJoinTuple;

    /* Locate the bucket to remove */
    bucketToRemove = *(*hashtable)
        .skewBucketNums
        .offset(((*hashtable).nSkewBuckets - 1) as isize);
    bucket = *(*hashtable).skewBucket.offset(bucketToRemove as isize);

    /*
     * Calculate which bucket and batch the tuples belong to in the main
     * hashtable.  They all have the same hash value, so it's the same for all
     * of them.  Also note that it's not possible for nbatch to increase while
     * we are processing the tuples.
     */
    hashvalue = (*bucket).hashvalue;
    ExecHashGetBucketAndBatch(hashtable, hashvalue, &raw mut bucketno, &raw mut batchno);

    /* Process all tuples in the bucket */
    hashTuple = (*bucket).tuples;
    while !hashTuple.is_null() {
        let nextHashTuple: HashJoinTuple = (*hashTuple).next.unshared;
        let tuple: MinimalTuple;
        let tupleSize: Size;

        /*
         * This code must agree with ExecHashTableInsert.  We do not use
         * ExecHashTableInsert directly as ExecHashTableInsert expects a
         * TupleTableSlot while we already have HashJoinTuples.
         */
        tuple = HJTUPLE_MINTUPLE(hashTuple);
        tupleSize = HJTUPLE_OVERHEAD.wrapping_add((*tuple).t_len as usize);

        /* Decide whether to put the tuple in the hash table or a temp file */
        if batchno == (*hashtable).curbatch {
            /* Move the tuple to the main hash table */
            let copyTuple: HashJoinTuple;

            /*
             * We must copy the tuple into the dense storage, else it will not
             * be found by, eg, ExecHashIncreaseNumBatches.
             */
            copyTuple = dense_alloc(hashtable, tupleSize) as HashJoinTuple;
            memcpy(
                copyTuple as *mut c_void,
                hashTuple as *const c_void,
                tupleSize,
            );
            pfree(hashTuple as *mut c_void);

            (*copyTuple).next.unshared = *(*hashtable).buckets.unshared.offset(bucketno as isize);
            *(*hashtable).buckets.unshared.offset(bucketno as isize) = copyTuple;

            /* We have reduced skew space, but overall space doesn't change */
            (*hashtable).spaceUsedSkew = (*hashtable).spaceUsedSkew.wrapping_sub(tupleSize);
        } else {
            /* Put the tuple into a temp file for later batches */
            Assert!(batchno > (*hashtable).curbatch);
            ExecHashJoinSaveTuple(
                tuple,
                hashvalue,
                (*hashtable).innerBatchFile.offset(batchno as isize),
                hashtable,
            );
            pfree(hashTuple as *mut c_void);
            (*hashtable).spaceUsed = (*hashtable).spaceUsed.wrapping_sub(tupleSize);
            (*hashtable).spaceUsedSkew = (*hashtable).spaceUsedSkew.wrapping_sub(tupleSize);
        }

        /*
         * We must reduce skewTuples, but totalTuples doesn't change since it
         * counts both main and skew tuples.
         */
        (*hashtable).skewTuples -= 1.0;

        hashTuple = nextHashTuple;

        /* allow this loop to be cancellable */
        CHECK_FOR_INTERRUPTS();
    }

    /*
     * Free the bucket struct itself and reset the hashtable entry to NULL.
     *
     * NOTE: this is not nearly as simple as it looks on the surface, because
     * of the possibility of collisions in the hashtable.  Suppose that hash
     * values A and B collide at a particular hashtable entry, and that A was
     * entered first so B gets shifted to a different table entry.  If we were
     * to remove A first then ExecHashGetSkewBucket would mistakenly start
     * reporting that B is not in the hashtable, because it would hit the NULL
     * before finding B.  However, we always remove entries in the reverse
     * order of creation, so this failure cannot happen.
     */
    *(*hashtable).skewBucket.offset(bucketToRemove as isize) = null_mut();
    (*hashtable).nSkewBuckets -= 1;
    pfree(bucket as *mut c_void);
    (*hashtable).spaceUsed = (*hashtable).spaceUsed.wrapping_sub(SKEW_BUCKET_OVERHEAD);
    (*hashtable).spaceUsedSkew = (*hashtable)
        .spaceUsedSkew
        .wrapping_sub(SKEW_BUCKET_OVERHEAD);

    /*
     * If we have removed all skew buckets then give up on skew optimization.
     * Release the arrays since they aren't useful any more.
     */
    if (*hashtable).nSkewBuckets == 0 {
        (*hashtable).skewEnabled = false;
        pfree((*hashtable).skewBucket as *mut c_void);
        pfree((*hashtable).skewBucketNums as *mut c_void);
        (*hashtable).skewBucket = null_mut();
        (*hashtable).skewBucketNums = null_mut();
        (*hashtable).spaceUsed = (*hashtable)
            .spaceUsed
            .wrapping_sub((*hashtable).spaceUsedSkew);
        (*hashtable).spaceUsedSkew = 0;
    }
}

/*
 * Build a tuplestore suitable for holding null-keyed input tuples.
 * (This function doesn't care whether it's for outer or inner tuples.)
 *
 * Note that in a parallel hash join, each worker has its own tuplestore(s)
 * for these.  There's no need to interact with other workers to decide
 * what to do with them.  So they're always in private storage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashBuildNullTupleStore(
    hashtable: HashJoinTable,
) -> *mut Tuplestorestate {
    let tstore: *mut Tuplestorestate;
    let oldcxt: MemoryContext;

    /*
     * We keep the tuplestore in the hashCxt to ensure it won't go away too
     * soon.  Size it at work_mem/16 so that it doesn't bloat the node's space
     * consumption too much.
     */
    oldcxt = MemoryContextSwitchTo((*hashtable).hashCxt);
    tstore = tuplestore_begin_heap(false, false, work_mem / 16);
    MemoryContextSwitchTo(oldcxt);
    tstore
}

/*
 * Reserve space in the DSM segment for instrumentation data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashEstimate(node: *mut HashState, pcxt: *mut ParallelContext) {
    let mut size: usize;

    /* don't need this if not instrumenting or no workers */
    if (*node).ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = mul_size((*pcxt).nworkers as Size, size_of::<HashInstrumentation>());
    size = add_size(size, offset_of!(SharedHashInfo, hinstrument));
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/*
 * Set up a space in the DSM for all workers to record instrumentation data
 * about their hash table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashInitializeDSM(node: *mut HashState, pcxt: *mut ParallelContext) {
    let size: usize;

    /* don't need this if not instrumenting or no workers */
    if (*node).ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    size = offset_of!(SharedHashInfo, hinstrument)
        .wrapping_add(((*pcxt).nworkers as usize).wrapping_mul(size_of::<HashInstrumentation>()));
    (*node).shared_info = shm_toc_allocate((*pcxt).toc, size) as *mut SharedHashInfo;

    /* Each per-worker area must start out as zeroes. */
    memset((*node).shared_info as *mut c_void, 0, size);

    (*(*node).shared_info).num_workers = (*pcxt).nworkers;
    shm_toc_insert(
        (*pcxt).toc,
        (*(*node).ps.plan).plan_node_id as uint64,
        (*node).shared_info as *mut c_void,
    );
}

/*
 * Locate the DSM space for hash table instrumentation data that we'll write
 * to at shutdown time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashInitializeWorker(
    node: *mut HashState,
    pwcxt: *mut ParallelWorkerContext,
) {
    let shared_info: *mut SharedHashInfo;

    /* don't need this if not instrumenting */
    if (*node).ps.instrument.is_null() {
        return;
    }

    /*
     * Find our entry in the shared area, and set up a pointer to it so that
     * we'll accumulate stats there when shutting down or rebuilding the hash
     * table.
     */
    shared_info = shm_toc_lookup(
        (*pwcxt).toc,
        (*(*node).ps.plan).plan_node_id as uint64,
        false,
    ) as *mut SharedHashInfo;
    /* &shared_info->hinstrument[ParallelWorkerNumber], through the flexible array member */
    (*node).hinstrument = (&raw mut (*shared_info).hinstrument)
        .cast::<HashInstrumentation>()
        .offset(ParallelWorkerNumber as isize);
}

/*
 * Collect EXPLAIN stats if needed, saving them into DSM memory if
 * ExecHashInitializeWorker was called, or local storage if not.  In the
 * parallel case, this must be done in ExecShutdownHash() rather than
 * ExecEndHash() because the latter runs after we've detached from the DSM
 * segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecShutdownHash(node: *mut HashState) {
    /* Allocate save space if EXPLAIN'ing and we didn't do so already */
    if !(*node).ps.instrument.is_null() && (*node).hinstrument.is_null() {
        (*node).hinstrument = palloc0_object::<HashInstrumentation>();
    }
    /* Now accumulate data for the current (final) hash table */
    if !(*node).hinstrument.is_null() && !(*node).hashtable.is_null() {
        ExecHashAccumInstrumentation((*node).hinstrument, (*node).hashtable);
    }
}

/*
 * Retrieve instrumentation data from workers before the DSM segment is
 * detached, so that EXPLAIN can access it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashRetrieveInstrumentation(node: *mut HashState) {
    let shared_info: *mut SharedHashInfo = (*node).shared_info;
    let size: usize;

    if shared_info.is_null() {
        return;
    }

    /* Replace node->shared_info with a copy in backend-local memory. */
    size = offset_of!(SharedHashInfo, hinstrument).wrapping_add(
        ((*shared_info).num_workers as usize).wrapping_mul(size_of::<HashInstrumentation>()),
    );
    (*node).shared_info = palloc(size) as *mut SharedHashInfo;
    memcpy(
        (*node).shared_info as *mut c_void,
        shared_info as *const c_void,
        size,
    );
}

/*
 * Accumulate instrumentation data from 'hashtable' into an
 * initially-zeroed HashInstrumentation struct.
 *
 * This is used to merge information across successive hash table instances
 * within a single plan node.  We take the maximum values of each interesting
 * number.  The largest nbuckets and largest nbatch values might have occurred
 * in different instances, so there's some risk of confusion from reporting
 * unrelated numbers; but there's a bigger risk of misdiagnosing a performance
 * issue if we don't report the largest values.  Similarly, we want to report
 * the largest spacePeak regardless of whether it happened in the same
 * instance as the largest nbuckets or nbatch.  All the instances should have
 * the same nbuckets_original and nbatch_original; but there's little value
 * in depending on that here, so handle them the same way.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashAccumInstrumentation(
    instrument: *mut HashInstrumentation,
    hashtable: HashJoinTable,
) {
    (*instrument).nbuckets = Max((*instrument).nbuckets, (*hashtable).nbuckets);
    (*instrument).nbuckets_original = Max(
        (*instrument).nbuckets_original,
        (*hashtable).nbuckets_original,
    );
    (*instrument).nbatch = Max((*instrument).nbatch, (*hashtable).nbatch);
    (*instrument).nbatch_original =
        Max((*instrument).nbatch_original, (*hashtable).nbatch_original);
    (*instrument).space_peak = Max((*instrument).space_peak, (*hashtable).spacePeak);
}

/*
 * Allocate 'size' bytes from the currently active HashMemoryChunk
 */
unsafe fn dense_alloc(hashtable: HashJoinTable, mut size: Size) -> *mut c_void {
    let newChunk: HashMemoryChunk;
    let ptr: *mut c_char;

    /* just in case the size is not already aligned properly */
    size = MAXALIGN(size);

    /*
     * If tuple size is larger than threshold, allocate a separate chunk.
     */
    if size > HASH_CHUNK_THRESHOLD {
        /* allocate new chunk and put it at the beginning of the list */
        newChunk = MemoryContextAlloc(
            (*hashtable).batchCxt,
            HASH_CHUNK_HEADER_SIZE.wrapping_add(size),
        ) as HashMemoryChunk;
        (*newChunk).maxlen = size;
        (*newChunk).used = size;
        (*newChunk).ntuples = 1;

        /*
         * Add this chunk to the list after the first existing chunk, so that
         * we don't lose the remaining space in the "current" chunk.
         */
        if !(*hashtable).chunks.is_null() {
            (*newChunk).next = (*(*hashtable).chunks).next;
            (*(*hashtable).chunks).next.unshared = newChunk;
        } else {
            (*newChunk).next.unshared = (*hashtable).chunks;
            (*hashtable).chunks = newChunk;
        }

        return HASH_CHUNK_DATA(newChunk) as *mut c_void;
    }

    /*
     * See if we have enough space for it in the current chunk (if any). If
     * not, allocate a fresh chunk.
     */
    if (*hashtable).chunks.is_null()
        || (*(*hashtable).chunks)
            .maxlen
            .wrapping_sub((*(*hashtable).chunks).used)
            < size
    {
        /* allocate new chunk and put it at the beginning of the list */
        newChunk = MemoryContextAlloc(
            (*hashtable).batchCxt,
            HASH_CHUNK_HEADER_SIZE + HASH_CHUNK_SIZE,
        ) as HashMemoryChunk;

        (*newChunk).maxlen = HASH_CHUNK_SIZE;
        (*newChunk).used = size;
        (*newChunk).ntuples = 1;

        (*newChunk).next.unshared = (*hashtable).chunks;
        (*hashtable).chunks = newChunk;

        return HASH_CHUNK_DATA(newChunk) as *mut c_void;
    }

    /* There is enough space in the current chunk, let's add the tuple */
    ptr = HASH_CHUNK_DATA((*hashtable).chunks).add((*(*hashtable).chunks).used);
    (*(*hashtable).chunks).used = (*(*hashtable).chunks).used.wrapping_add(size);
    (*(*hashtable).chunks).ntuples = (*(*hashtable).chunks).ntuples.wrapping_add(1);

    /* return pointer to the start of the tuple memory */
    ptr as *mut c_void
}

/*
 * Allocate space for a tuple in shared dense storage.  This is equivalent to
 * dense_alloc but for Parallel Hash using shared memory.
 *
 * While loading a tuple into shared memory, we might run out of memory and
 * decide to repartition, or determine that the load factor is too high and
 * decide to expand the bucket array, or discover that another participant has
 * commanded us to help do that.  Return NULL if number of buckets or batches
 * has changed, indicating that the caller must retry (considering the
 * possibility that the tuple no longer belongs in the same batch).
 */
unsafe fn ExecParallelHashTupleAlloc(
    hashtable: HashJoinTable,
    mut size: usize,
    shared: *mut dsa_pointer,
) -> HashJoinTuple {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
    let chunk_shared: dsa_pointer;
    let mut chunk: HashMemoryChunk;
    let chunk_size: Size;
    let result: HashJoinTuple;
    let curbatch: c_int = (*hashtable).curbatch;

    size = MAXALIGN(size);

    /*
     * Fast path: if there is enough space in this backend's current chunk,
     * then we can allocate without any locking.
     */
    chunk = (*hashtable).current_chunk;
    if !chunk.is_null()
        && size <= HASH_CHUNK_THRESHOLD
        && (*chunk).maxlen.wrapping_sub((*chunk).used) >= size
    {
        chunk_shared = (*hashtable).current_chunk_shared;
        Assert!(chunk as *mut c_void == dsa_get_address((*hashtable).area, chunk_shared));
        *shared = chunk_shared
            .wrapping_add(HASH_CHUNK_HEADER_SIZE as dsa_pointer)
            .wrapping_add((*chunk).used as dsa_pointer);
        result = HASH_CHUNK_DATA(chunk).add((*chunk).used) as HashJoinTuple;
        (*chunk).used = (*chunk).used.wrapping_add(size);

        Assert!((*chunk).used <= (*chunk).maxlen);
        Assert!(result as *mut c_void == dsa_get_address((*hashtable).area, *shared));

        return result;
    }

    /* Slow path: try to allocate a new chunk. */
    LWLockAcquire(&raw mut (*pstate).lock, LW_EXCLUSIVE);

    /*
     * Check if we need to help increase the number of buckets or batches.
     */
    if (*pstate).growth == PHJ_GROWTH_NEED_MORE_BATCHES
        || (*pstate).growth == PHJ_GROWTH_NEED_MORE_BUCKETS
    {
        let growth: ParallelHashGrowth = (*pstate).growth;

        (*hashtable).current_chunk = null_mut();
        LWLockRelease(&raw mut (*pstate).lock);

        /* Another participant has commanded us to help grow. */
        if growth == PHJ_GROWTH_NEED_MORE_BATCHES {
            ExecParallelHashIncreaseNumBatches(hashtable);
        } else if growth == PHJ_GROWTH_NEED_MORE_BUCKETS {
            ExecParallelHashIncreaseNumBuckets(hashtable);
        }

        /* The caller must retry. */
        return null_mut();
    }

    /* Oversized tuples get their own chunk. */
    if size > HASH_CHUNK_THRESHOLD {
        chunk_size = size.wrapping_add(HASH_CHUNK_HEADER_SIZE);
    } else {
        chunk_size = HASH_CHUNK_SIZE;
    }

    /* Check if it's time to grow batches or buckets. */
    if (*pstate).growth != PHJ_GROWTH_DISABLED {
        Assert!(curbatch == 0);
        Assert!(BarrierPhase(&raw mut (*pstate).build_barrier) == PHJ_BUILD_HASH_INNER);

        /*
         * Check if our space limit would be exceeded.  To avoid choking on
         * very large tuples or very low hash_mem setting, we'll always allow
         * each backend to allocate at least one chunk.
         */
        if (*(*hashtable).batches.offset(0)).at_least_one_chunk
            && (*(*(*hashtable).batches.offset(0)).shared)
                .size
                .wrapping_add(chunk_size)
                > (*pstate).space_allowed
        {
            (*pstate).growth = PHJ_GROWTH_NEED_MORE_BATCHES;
            (*(*(*hashtable).batches.offset(0)).shared).space_exhausted = true;
            LWLockRelease(&raw mut (*pstate).lock);

            return null_mut();
        }

        /* Check if our load factor limit would be exceeded. */
        if (*hashtable).nbatch == 1 {
            (*(*(*hashtable).batches.offset(0)).shared).ntuples =
                (*(*(*hashtable).batches.offset(0)).shared)
                    .ntuples
                    .wrapping_add((*(*hashtable).batches.offset(0)).ntuples);
            (*(*hashtable).batches.offset(0)).ntuples = 0;
            /* Guard against integer overflow and alloc size overflow */
            if (*(*(*hashtable).batches.offset(0)).shared)
                .ntuples
                .wrapping_add(1)
                > (*hashtable).nbuckets.wrapping_mul(NTUP_PER_BUCKET) as usize
                && (*hashtable).nbuckets < (INT_MAX / 2)
                && (*hashtable).nbuckets.wrapping_mul(2) as usize
                    <= MaxAllocSize / size_of::<dsa_pointer_atomic>()
            {
                (*pstate).growth = PHJ_GROWTH_NEED_MORE_BUCKETS;
                LWLockRelease(&raw mut (*pstate).lock);

                return null_mut();
            }
        }
    }

    /* We are cleared to allocate a new chunk. */
    chunk_shared = dsa_allocate((*hashtable).area, chunk_size);
    (*(*(*hashtable).batches.offset(curbatch as isize)).shared).size =
        (*(*(*hashtable).batches.offset(curbatch as isize)).shared)
            .size
            .wrapping_add(chunk_size);
    (*(*hashtable).batches.offset(curbatch as isize)).at_least_one_chunk = true;

    /* Set up the chunk. */
    chunk = dsa_get_address((*hashtable).area, chunk_shared) as HashMemoryChunk;
    *shared = chunk_shared.wrapping_add(HASH_CHUNK_HEADER_SIZE as dsa_pointer);
    (*chunk).maxlen = chunk_size.wrapping_sub(HASH_CHUNK_HEADER_SIZE);
    (*chunk).used = size;

    /*
     * Push it onto the list of chunks, so that it can be found if we need to
     * increase the number of buckets or batches (batch 0 only) and later for
     * freeing the memory (all batches).
     */
    (*chunk).next.shared = (*(*(*hashtable).batches.offset(curbatch as isize)).shared).chunks;
    (*(*(*hashtable).batches.offset(curbatch as isize)).shared).chunks = chunk_shared;

    if size <= HASH_CHUNK_THRESHOLD {
        /*
         * Make this the current chunk so that we can use the fast path to
         * fill the rest of it up in future calls.
         */
        (*hashtable).current_chunk = chunk;
        (*hashtable).current_chunk_shared = chunk_shared;
    }
    LWLockRelease(&raw mut (*pstate).lock);

    Assert!(HASH_CHUNK_DATA(chunk) as *mut c_void == dsa_get_address((*hashtable).area, *shared));
    result = HASH_CHUNK_DATA(chunk) as HashJoinTuple;

    result
}

/*
 * One backend needs to set up the shared batch state including tuplestores.
 * Other backends will ensure they have correctly configured accessors by
 * called ExecParallelHashEnsureBatchAccessors().
 */
unsafe fn ExecParallelHashJoinSetUpBatches(hashtable: HashJoinTable, nbatch: c_int) {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
    let batches: *mut ParallelHashJoinBatch;
    let oldcxt: MemoryContext;
    let mut i: c_int;

    Assert!((*hashtable).batches.is_null());

    /* Allocate space. */
    (*pstate).batches = dsa_allocate0(
        (*hashtable).area,
        EstimateParallelHashJoinBatch(hashtable).wrapping_mul(nbatch as usize),
    );
    (*pstate).nbatch = nbatch;
    batches = dsa_get_address((*hashtable).area, (*pstate).batches) as *mut ParallelHashJoinBatch;

    /*
     * Use hash join spill memory context to allocate accessors, including
     * buffers for the temporary files.
     */
    oldcxt = MemoryContextSwitchTo((*hashtable).spillCxt);

    /* Allocate this backend's accessor array. */
    (*hashtable).nbatch = nbatch;
    (*hashtable).batches =
        palloc0_array::<ParallelHashJoinBatchAccessor>((*hashtable).nbatch as Size);

    /* Set up the shared state, tuplestores and backend-local accessors. */
    i = 0;
    while i < (*hashtable).nbatch {
        let accessor: *mut ParallelHashJoinBatchAccessor = (*hashtable).batches.offset(i as isize);
        let shared: *mut ParallelHashJoinBatch = NthParallelHashJoinBatch(hashtable, batches, i);
        /* uninitialized in the C */
        let mut name: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        /*
         * All members of shared were zero-initialized.  We just need to set
         * up the Barrier.
         */
        BarrierInit(&raw mut (*shared).batch_barrier, 0);
        if i == 0 {
            /* Batch 0 doesn't need to be loaded. */
            BarrierAttach(&raw mut (*shared).batch_barrier);
            while BarrierPhase(&raw mut (*shared).batch_barrier) < PHJ_BATCH_PROBE {
                BarrierArriveAndWait(&raw mut (*shared).batch_barrier, 0);
            }
            BarrierDetach(&raw mut (*shared).batch_barrier);
        }

        /* Initialize accessor state.  All members were zero-initialized. */
        (*accessor).shared = shared;

        /* Initialize the shared tuplestores. */
        snprintf!(
            name.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize]>(),
            "i%dof%d",
            i,
            (*hashtable).nbatch
        );
        (*accessor).inner_tuples = sts_initialize(
            ParallelHashJoinBatchInner(shared),
            (*pstate).nparticipants,
            ParallelWorkerNumber.wrapping_add(1),
            size_of::<uint32>(),
            SHARED_TUPLESTORE_SINGLE_PASS,
            &raw mut (*pstate).fileset,
            name.as_ptr(),
        );
        snprintf!(
            name.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize]>(),
            "o%dof%d",
            i,
            (*hashtable).nbatch
        );
        (*accessor).outer_tuples = sts_initialize(
            ParallelHashJoinBatchOuter(shared, (*pstate).nparticipants),
            (*pstate).nparticipants,
            ParallelWorkerNumber.wrapping_add(1),
            size_of::<uint32>(),
            SHARED_TUPLESTORE_SINGLE_PASS,
            &raw mut (*pstate).fileset,
            name.as_ptr(),
        );
        i += 1;
    }

    MemoryContextSwitchTo(oldcxt);
}

/*
 * Free the current set of ParallelHashJoinBatchAccessor objects.
 */
unsafe fn ExecParallelHashCloseBatchAccessors(hashtable: HashJoinTable) {
    let mut i: c_int;

    i = 0;
    while i < (*hashtable).nbatch {
        /* Make sure no files are left open. */
        sts_end_write((*(*hashtable).batches.offset(i as isize)).inner_tuples);
        sts_end_write((*(*hashtable).batches.offset(i as isize)).outer_tuples);
        sts_end_parallel_scan((*(*hashtable).batches.offset(i as isize)).inner_tuples);
        sts_end_parallel_scan((*(*hashtable).batches.offset(i as isize)).outer_tuples);
        i += 1;
    }
    pfree((*hashtable).batches as *mut c_void);
    (*hashtable).batches = null_mut();
}

/*
 * Make sure this backend has up-to-date accessors for the current set of
 * batches.
 */
unsafe fn ExecParallelHashEnsureBatchAccessors(hashtable: HashJoinTable) {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
    let batches: *mut ParallelHashJoinBatch;
    let oldcxt: MemoryContext;
    let mut i: c_int;

    if !(*hashtable).batches.is_null() {
        if (*hashtable).nbatch == (*pstate).nbatch {
            return;
        }
        ExecParallelHashCloseBatchAccessors(hashtable);
    }

    /*
     * We should never see a state where the batch-tracking array is freed,
     * because we should have given up sooner if we join when the build
     * barrier has reached the PHJ_BUILD_FREE phase.
     */
    Assert!(DsaPointerIsValid((*pstate).batches));

    /*
     * Use hash join spill memory context to allocate accessors, including
     * buffers for the temporary files.
     */
    oldcxt = MemoryContextSwitchTo((*hashtable).spillCxt);

    /* Allocate this backend's accessor array. */
    (*hashtable).nbatch = (*pstate).nbatch;
    (*hashtable).batches =
        palloc0_array::<ParallelHashJoinBatchAccessor>((*hashtable).nbatch as Size);

    /* Find the base of the pseudo-array of ParallelHashJoinBatch objects. */
    batches = dsa_get_address((*hashtable).area, (*pstate).batches) as *mut ParallelHashJoinBatch;

    /* Set up the accessor array and attach to the tuplestores. */
    i = 0;
    while i < (*hashtable).nbatch {
        let accessor: *mut ParallelHashJoinBatchAccessor = (*hashtable).batches.offset(i as isize);
        let shared: *mut ParallelHashJoinBatch = NthParallelHashJoinBatch(hashtable, batches, i);

        (*accessor).shared = shared;
        (*accessor).preallocated = 0;
        (*accessor).done = false;
        (*accessor).outer_eof = false;
        (*accessor).inner_tuples = sts_attach(
            ParallelHashJoinBatchInner(shared),
            ParallelWorkerNumber.wrapping_add(1),
            &raw mut (*pstate).fileset,
        );
        (*accessor).outer_tuples = sts_attach(
            ParallelHashJoinBatchOuter(shared, (*pstate).nparticipants),
            ParallelWorkerNumber.wrapping_add(1),
            &raw mut (*pstate).fileset,
        );
        i += 1;
    }

    MemoryContextSwitchTo(oldcxt);
}

/*
 * Allocate an empty shared memory hash table for a given batch.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelHashTableAlloc(hashtable: HashJoinTable, batchno: c_int) {
    let batch: *mut ParallelHashJoinBatch = (*(*hashtable).batches.offset(batchno as isize)).shared;
    let buckets: *mut dsa_pointer_atomic;
    let nbuckets: c_int = (*(*hashtable).parallel_state).nbuckets;
    let mut i: c_int;

    (*batch).buckets = dsa_allocate(
        (*hashtable).area,
        size_of::<dsa_pointer_atomic>().wrapping_mul(nbuckets as usize),
    );
    buckets = dsa_get_address((*hashtable).area, (*batch).buckets) as *mut dsa_pointer_atomic;
    i = 0;
    while i < nbuckets {
        dsa_pointer_atomic_init(buckets.offset(i as isize), InvalidDsaPointer);
        i += 1;
    }
}

/*
 * If we are currently attached to a shared hash join batch, detach.  If we
 * are last to detach, clean up.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashTableDetachBatch(hashtable: HashJoinTable) {
    if !(*hashtable).parallel_state.is_null() && (*hashtable).curbatch >= 0 {
        let curbatch: c_int = (*hashtable).curbatch;
        let batch: *mut ParallelHashJoinBatch =
            (*(*hashtable).batches.offset(curbatch as isize)).shared;
        let mut attached: bool = true;

        /* Make sure any temporary files are closed. */
        sts_end_parallel_scan((*(*hashtable).batches.offset(curbatch as isize)).inner_tuples);
        sts_end_parallel_scan((*(*hashtable).batches.offset(curbatch as isize)).outer_tuples);

        /* After attaching we always get at least to PHJ_BATCH_PROBE. */
        Assert!(
            BarrierPhase(&raw mut (*batch).batch_barrier) == PHJ_BATCH_PROBE
                || BarrierPhase(&raw mut (*batch).batch_barrier) == PHJ_BATCH_SCAN
        );

        /*
         * If we're abandoning the PHJ_BATCH_PROBE phase early without having
         * reached the end of it, it means the plan doesn't want any more
         * tuples, and it is happy to abandon any tuples buffered in this
         * process's subplans.  For correctness, we can't allow any process to
         * execute the PHJ_BATCH_SCAN phase, because we will never have the
         * complete set of match bits.  Therefore we skip emitting unmatched
         * tuples in all backends (if this is a full/right join), as if those
         * tuples were all due to be emitted by this process and it has
         * abandoned them too.
         */
        if BarrierPhase(&raw mut (*batch).batch_barrier) == PHJ_BATCH_PROBE
            && !(*(*hashtable).batches.offset(curbatch as isize)).outer_eof
        {
            /*
             * This flag may be written to by multiple backends during
             * PHJ_BATCH_PROBE phase, but will only be read in PHJ_BATCH_SCAN
             * phase so requires no extra locking.
             */
            (*batch).skip_unmatched = true;
        }

        /*
         * Even if we aren't doing a full/right outer join, we'll step through
         * the PHJ_BATCH_SCAN phase just to maintain the invariant that
         * freeing happens in PHJ_BATCH_FREE, but that'll be wait-free.
         */
        if BarrierPhase(&raw mut (*batch).batch_barrier) == PHJ_BATCH_PROBE {
            attached = BarrierArriveAndDetachExceptLast(&raw mut (*batch).batch_barrier);
        }
        if attached && BarrierArriveAndDetach(&raw mut (*batch).batch_barrier) {
            /*
             * We are not longer attached to the batch barrier, but we're the
             * process that was chosen to free resources and it's safe to
             * assert the current phase.  The ParallelHashJoinBatch can't go
             * away underneath us while we are attached to the build barrier,
             * making this access safe.
             */
            Assert!(BarrierPhase(&raw mut (*batch).batch_barrier) == PHJ_BATCH_FREE);

            /* Free shared chunks and buckets. */
            while DsaPointerIsValid((*batch).chunks) {
                let chunk: HashMemoryChunk =
                    dsa_get_address((*hashtable).area, (*batch).chunks) as HashMemoryChunk;
                let next: dsa_pointer = (*chunk).next.shared;

                dsa_free((*hashtable).area, (*batch).chunks);
                (*batch).chunks = next;
            }
            if DsaPointerIsValid((*batch).buckets) {
                dsa_free((*hashtable).area, (*batch).buckets);
                (*batch).buckets = InvalidDsaPointer;
            }
        }

        /*
         * Track the largest batch we've been attached to.  Though each
         * backend might see a different subset of batches, explain.c will
         * scan the results from all backends to find the largest value.
         */
        (*hashtable).spacePeak = Max(
            (*hashtable).spacePeak,
            (*batch).size.wrapping_add(
                size_of::<dsa_pointer_atomic>().wrapping_mul((*hashtable).nbuckets as usize),
            ),
        );

        /* Remember that we are not attached to a batch. */
        (*hashtable).curbatch = -1;
    }
}

/*
 * Detach from all shared resources.  If we are last to detach, clean up.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecHashTableDetach(hashtable: HashJoinTable) {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;

    /*
     * If we're involved in a parallel query, we must either have gotten all
     * the way to PHJ_BUILD_RUN, or joined too late and be in PHJ_BUILD_FREE.
     */
    Assert!(pstate.is_null() || BarrierPhase(&raw mut (*pstate).build_barrier) >= PHJ_BUILD_RUN);

    if !pstate.is_null() && BarrierPhase(&raw mut (*pstate).build_barrier) == PHJ_BUILD_RUN {
        let mut i: c_int;

        /* Make sure any temporary files are closed. */
        if !(*hashtable).batches.is_null() {
            i = 0;
            while i < (*hashtable).nbatch {
                sts_end_write((*(*hashtable).batches.offset(i as isize)).inner_tuples);
                sts_end_write((*(*hashtable).batches.offset(i as isize)).outer_tuples);
                sts_end_parallel_scan((*(*hashtable).batches.offset(i as isize)).inner_tuples);
                sts_end_parallel_scan((*(*hashtable).batches.offset(i as isize)).outer_tuples);
                i += 1;
            }
        }

        /* If we're last to detach, clean up shared memory. */
        if BarrierArriveAndDetach(&raw mut (*pstate).build_barrier) {
            /*
             * Late joining processes will see this state and give up
             * immediately.
             */
            Assert!(BarrierPhase(&raw mut (*pstate).build_barrier) == PHJ_BUILD_FREE);

            if DsaPointerIsValid((*pstate).batches) {
                dsa_free((*hashtable).area, (*pstate).batches);
                (*pstate).batches = InvalidDsaPointer;
            }
        }
    }
    (*hashtable).parallel_state = null_mut();
}

/*
 * Get the first tuple in a given bucket identified by number.
 */
#[inline]
unsafe fn ExecParallelHashFirstTuple(hashtable: HashJoinTable, bucketno: c_int) -> HashJoinTuple {
    let tuple: HashJoinTuple;
    let p: dsa_pointer;

    Assert!(!(*hashtable).parallel_state.is_null());
    p = dsa_pointer_atomic_read((*hashtable).buckets.shared.offset(bucketno as isize));
    tuple = dsa_get_address((*hashtable).area, p) as HashJoinTuple;

    tuple
}

/*
 * Get the next tuple in the same bucket as 'tuple'.
 */
#[inline]
unsafe fn ExecParallelHashNextTuple(
    hashtable: HashJoinTable,
    tuple: HashJoinTuple,
) -> HashJoinTuple {
    let next: HashJoinTuple;

    Assert!(!(*hashtable).parallel_state.is_null());
    next = dsa_get_address((*hashtable).area, (*tuple).next.shared) as HashJoinTuple;

    next
}

/*
 * Insert a tuple at the front of a chain of tuples in DSA memory atomically.
 */
#[inline]
unsafe fn ExecParallelHashPushTuple(
    head: *mut dsa_pointer_atomic,
    tuple: HashJoinTuple,
    tuple_shared: dsa_pointer,
) {
    loop {
        (*tuple).next.shared = dsa_pointer_atomic_read(head);
        if dsa_pointer_atomic_compare_exchange(head, &raw mut (*tuple).next.shared, tuple_shared) {
            break;
        }
    }
}

/*
 * Prepare to work on a given batch.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecParallelHashTableSetCurrentBatch(
    hashtable: HashJoinTable,
    batchno: c_int,
) {
    Assert!(
        (*(*(*hashtable).batches.offset(batchno as isize)).shared).buckets != InvalidDsaPointer
    );

    (*hashtable).curbatch = batchno;
    (*hashtable).buckets.shared = dsa_get_address(
        (*hashtable).area,
        (*(*(*hashtable).batches.offset(batchno as isize)).shared).buckets,
    ) as *mut dsa_pointer_atomic;
    (*hashtable).nbuckets = (*(*hashtable).parallel_state).nbuckets;
    (*hashtable).log2_nbuckets = pg_ceil_log2_32((*hashtable).nbuckets as uint32) as c_int;
    (*hashtable).current_chunk = null_mut();
    (*hashtable).current_chunk_shared = InvalidDsaPointer;
    (*(*hashtable).batches.offset(batchno as isize)).at_least_one_chunk = false;
}

/*
 * Take the next available chunk from the queue of chunks being worked on in
 * parallel.  Return NULL if there are none left.  Otherwise return a pointer
 * to the chunk, and set *shared to the DSA pointer to the chunk.
 */
unsafe fn ExecParallelHashPopChunkQueue(
    hashtable: HashJoinTable,
    shared: *mut dsa_pointer,
) -> HashMemoryChunk {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
    let chunk: HashMemoryChunk;

    LWLockAcquire(&raw mut (*pstate).lock, LW_EXCLUSIVE);
    if DsaPointerIsValid((*pstate).chunk_work_queue) {
        *shared = (*pstate).chunk_work_queue;
        chunk = dsa_get_address((*hashtable).area, *shared) as HashMemoryChunk;
        (*pstate).chunk_work_queue = (*chunk).next.shared;
    } else {
        chunk = null_mut();
    }
    LWLockRelease(&raw mut (*pstate).lock);

    chunk
}

/*
 * Increase the space preallocated in this backend for a given inner batch by
 * at least a given amount.  This allows us to track whether a given batch
 * would fit in memory when loaded back in.  Also increase the number of
 * batches or buckets if required.
 *
 * This maintains a running estimation of how much space will be taken when we
 * load the batch back into memory by simulating the way chunks will be handed
 * out to workers.  It's not perfectly accurate because the tuples will be
 * packed into memory chunks differently by ExecParallelHashTupleAlloc(), but
 * it should be pretty close.  It tends to overestimate by a fraction of a
 * chunk per worker since all workers gang up to preallocate during hashing,
 * but workers tend to reload batches alone if there are enough to go around,
 * leaving fewer partially filled chunks.  This effect is bounded by
 * nparticipants.
 *
 * Return false if the number of batches or buckets has changed, and the
 * caller should reconsider which batch a given tuple now belongs in and call
 * again.
 */
unsafe fn ExecParallelHashTuplePrealloc(
    hashtable: HashJoinTable,
    batchno: c_int,
    size: usize,
) -> bool {
    let pstate: *mut ParallelHashJoinState = (*hashtable).parallel_state;
    let batch: *mut ParallelHashJoinBatchAccessor = (*hashtable).batches.offset(batchno as isize);
    let want: usize = Max(size, HASH_CHUNK_SIZE - HASH_CHUNK_HEADER_SIZE);

    Assert!(batchno > 0);
    Assert!(batchno < (*hashtable).nbatch);
    Assert!(size == MAXALIGN(size));

    LWLockAcquire(&raw mut (*pstate).lock, LW_EXCLUSIVE);

    /* Has another participant commanded us to help grow? */
    if (*pstate).growth == PHJ_GROWTH_NEED_MORE_BATCHES
        || (*pstate).growth == PHJ_GROWTH_NEED_MORE_BUCKETS
    {
        let growth: ParallelHashGrowth = (*pstate).growth;

        LWLockRelease(&raw mut (*pstate).lock);
        if growth == PHJ_GROWTH_NEED_MORE_BATCHES {
            ExecParallelHashIncreaseNumBatches(hashtable);
        } else if growth == PHJ_GROWTH_NEED_MORE_BUCKETS {
            ExecParallelHashIncreaseNumBuckets(hashtable);
        }

        return false;
    }

    if (*pstate).growth != PHJ_GROWTH_DISABLED
        && (*batch).at_least_one_chunk
        && ((*(*batch).shared)
            .estimated_size
            .wrapping_add(want)
            .wrapping_add(HASH_CHUNK_HEADER_SIZE)
            > (*pstate).space_allowed)
    {
        /*
         * We have determined that this batch would exceed the space budget if
         * loaded into memory.  Command all participants to help repartition.
         */
        (*(*batch).shared).space_exhausted = true;
        (*pstate).growth = PHJ_GROWTH_NEED_MORE_BATCHES;
        LWLockRelease(&raw mut (*pstate).lock);

        return false;
    }

    (*batch).at_least_one_chunk = true;
    (*(*batch).shared).estimated_size = (*(*batch).shared)
        .estimated_size
        .wrapping_add(want)
        .wrapping_add(HASH_CHUNK_HEADER_SIZE);
    (*batch).preallocated = want;
    LWLockRelease(&raw mut (*pstate).lock);

    true
}

/*
 * Calculate the limit on how much memory can be used by Hash and similar
 * plan types.  This is work_mem times hash_mem_multiplier, and is
 * expressed in bytes.
 *
 * Exported for use by the planner, as well as other hash-like executor
 * nodes.  This is a rather random place for this, but there is no better
 * place.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_hash_memory_limit() -> usize {
    let mut mem_limit: f64;

    /* Do initial calculation in double arithmetic */
    mem_limit = work_mem as f64 * hash_mem_multiplier * 1024.0;

    /* Clamp in case it doesn't fit in size_t */
    mem_limit = Min(mem_limit, SIZE_MAX as f64);

    /*
     * Clamped just above to (double) SIZE_MAX; work_mem and
     * hash_mem_multiplier are bounded by their GUC limits (at most about
     * 2.2e15 bytes), so the value is in range.
     */
    mem_limit as usize
}
