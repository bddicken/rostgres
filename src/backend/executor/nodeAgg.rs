/*-------------------------------------------------------------------------
 *
 * nodeAgg.rs
 *	  Routines to handle aggregate nodes.
 *
 *	  ExecAgg normally evaluates each aggregate in the following steps:
 *
 *		 transvalue = initcond
 *		 foreach input_tuple do
 *			transvalue = transfunc(transvalue, input_value(s))
 *		 result = finalfunc(transvalue, direct_argument(s))
 *
 *	  If a finalfunc is not supplied then the result is just the ending
 *	  value of transvalue.
 *
 *	  Other behaviors can be selected by the "aggsplit" mode, which exists
 *	  to support partial aggregation.  It is possible to:
 *	  * Skip running the finalfunc, so that the output is always the
 *	  final transvalue state.
 *	  * Substitute the combinefunc for the transfunc, so that transvalue
 *	  states (propagated up from a child partial-aggregation step) are merged
 *	  rather than processing raw input rows.  (The statements below about
 *	  the transfunc apply equally to the combinefunc, when it's selected.)
 *	  * Apply the serializefunc to the output values (this only makes sense
 *	  when skipping the finalfunc, since the serializefunc works on the
 *	  transvalue data type).
 *	  * Apply the deserializefunc to the input values (this only makes sense
 *	  when using the combinefunc, for similar reasons).
 *	  It is the planner's responsibility to connect up Agg nodes using these
 *	  alternate behaviors in a way that makes sense, with partial aggregation
 *	  results being fed to nodes that expect them.
 *
 *	  If a normal aggregate call specifies DISTINCT or ORDER BY, we sort the
 *	  input tuples and eliminate duplicates (if required) before performing
 *	  the above-depicted process.  (However, we don't do that for ordered-set
 *	  aggregates; their "ORDER BY" inputs are ordinary aggregate arguments
 *	  so far as this module is concerned.)	Note that partial aggregation
 *	  is not supported in these cases, since we couldn't ensure global
 *	  ordering or distinctness of the inputs.
 *
 *	  If transfunc is marked "strict" in pg_proc and initcond is NULL,
 *	  then the first non-NULL input_value is assigned directly to transvalue,
 *	  and transfunc isn't applied until the second non-NULL input_value.
 *	  The agg's first input type and transtype must be the same in this case!
 *
 *	  If transfunc is marked "strict" then NULL input_values are skipped,
 *	  keeping the previous transvalue.  If transfunc is not strict then it
 *	  is called for every input tuple and must deal with NULL initcond
 *	  or NULL input_values for itself.
 *
 *	  If finalfunc is marked "strict" then it is not called when the
 *	  ending transvalue is NULL, instead a NULL result is created
 *	  automatically (this is just the usual handling of strict functions,
 *	  of course).  A non-strict finalfunc can make its own choice of
 *	  what to return for a NULL ending transvalue.
 *
 *	  Ordered-set aggregates are treated specially in one other way: we
 *	  evaluate any "direct" arguments and pass them to the finalfunc along
 *	  with the transition value.
 *
 *	  A finalfunc can have additional arguments beyond the transvalue and
 *	  any "direct" arguments, corresponding to the input arguments of the
 *	  aggregate.  These are always just passed as NULL.  Such arguments may be
 *	  needed to allow resolution of a polymorphic aggregate's result type.
 *
 *	  We compute aggregate input expressions and run the transition functions
 *	  in a temporary econtext (aggstate->tmpcontext).  This is reset at least
 *	  once per input tuple, so when the transvalue datatype is
 *	  pass-by-reference, we have to be careful to copy it into a longer-lived
 *	  memory context, and free the prior value to avoid memory leakage.  We
 *	  store transvalues in another set of econtexts, aggstate->aggcontexts
 *	  (one per grouping set, see below), which are also used for the hashtable
 *	  structures in AGG_HASHED mode.  These econtexts are rescanned, not just
 *	  reset, at group boundaries so that aggregate transition functions can
 *	  register shutdown callbacks via AggRegisterCallback.
 *
 *	  The node's regular econtext (aggstate->ss.ps.ps_ExprContext) is used to
 *	  run finalize functions and compute the output tuple; this context can be
 *	  reset once per output tuple.
 *
 *	  The executor's AggState node is passed as the fmgr "context" value in
 *	  all transfunc and finalfunc calls.  It is not recommended that the
 *	  transition functions look at the AggState node directly, but they can
 *	  use AggCheckCallContext() to verify that they are being called by
 *	  nodeAgg.c (and not as ordinary SQL functions).  The main reason a
 *	  transition function might want to know this is so that it can avoid
 *	  palloc'ing a fixed-size pass-by-ref transition value on every call:
 *	  it can instead just scribble on and return its left input.  Ordinarily
 *	  it is completely forbidden for functions to modify pass-by-ref inputs,
 *	  but in the aggregate case we know the left input is either the initial
 *	  transition value or a previous function result, and in either case its
 *	  value need not be preserved.  See int8inc() for an example.  Notice that
 *	  the EEOP_AGG_PLAIN_TRANS step is coded to avoid a data copy step when
 *	  the previous transition value pointer is returned.  It is also possible
 *	  to avoid repeated data copying when the transition value is an expanded
 *	  object: to do that, the transition function must take care to return
 *	  an expanded object that is in a child context of the memory context
 *	  returned by AggCheckCallContext().  Also, some transition functions want
 *	  to store working state in addition to the nominal transition value; they
 *	  can use the memory context returned by AggCheckCallContext() to do that.
 *
 *	  Note: AggCheckCallContext() is available as of PostgreSQL 9.0.  The
 *	  AggState is available as context in earlier releases (back to 8.1),
 *	  but direct examination of the node is needed to use it before 9.0.
 *
 *	  As of 9.4, aggregate transition functions can also use AggGetAggref()
 *	  to get hold of the Aggref expression node for their aggregate call.
 *	  This is mainly intended for ordered-set aggregates, which are not
 *	  supported as window functions.  (A regular aggregate function would
 *	  need some fallback logic to use this, since there's no Aggref node
 *	  for a window function.)
 *
 *	  Grouping sets:
 *
 *	  A list of grouping sets which is structurally equivalent to a ROLLUP
 *	  clause (e.g. (a,b,c), (a,b), (a)) can be processed in a single pass over
 *	  ordered data.  We do this by keeping a separate set of transition values
 *	  for each grouping set being concurrently processed; for each input tuple
 *	  we update them all, and on group boundaries we reset those states
 *	  (starting at the front of the list) whose grouping values have changed
 *	  (the list of grouping sets is ordered from most specific to least
 *	  specific).
 *
 *	  Where more complex grouping sets are used, we break them down into
 *	  "phases", where each phase has a different sort order (except phase 0
 *	  which is reserved for hashing).  During each phase but the last, the
 *	  input tuples are additionally stored in a tuplesort which is keyed to the
 *	  next phase's sort order; during each phase but the first, the input
 *	  tuples are drawn from the previously sorted data.  (The sorting of the
 *	  data for the first phase is handled by the planner, as it might be
 *	  satisfied by underlying nodes.)
 *
 *	  Hashing can be mixed with sorted grouping.  To do this, we have an
 *	  AGG_MIXED strategy that populates the hashtables during the first sorted
 *	  phase, and switches to reading them out after completing all sort phases.
 *	  We can also support AGG_HASHED with multiple hash tables and no sorting
 *	  at all.
 *
 *	  From the perspective of aggregate transition and final functions, the
 *	  only issue regarding grouping sets is this: a single call site (flinfo)
 *	  of an aggregate function may be used for updating several different
 *	  transition values in turn. So the function must not cache in the flinfo
 *	  anything which logically belongs as part of the transition value (most
 *	  importantly, the memory context in which the transition value exists).
 *	  The support API functions (AggCheckCallContext, AggRegisterCallback) are
 *	  sensitive to the grouping set for which the aggregate function is
 *	  currently being called.
 *
 *	  Plan structure:
 *
 *	  What we get from the planner is actually one "real" Agg node which is
 *	  part of the plan tree proper, but which optionally has an additional list
 *	  of Agg nodes hung off the side via the "chain" field.  This is because an
 *	  Agg node happens to be a convenient representation of all the data we
 *	  need for grouping sets.
 *
 *	  For many purposes, we treat the "real" node as if it were just the first
 *	  node in the chain.  The chain must be ordered such that hashed entries
 *	  come before sorted/plain entries; the real node is marked AGG_MIXED if
 *	  there are both types present (in which case the real node describes one
 *	  of the hashed groupings, other AGG_HASHED nodes may optionally follow in
 *	  the chain, followed in turn by AGG_SORTED or (one) AGG_PLAIN node).  If
 *	  the real node is marked AGG_HASHED or AGG_SORTED, then all the chained
 *	  nodes must be of the same type; if it is AGG_PLAIN, there can be no
 *	  chained nodes.
 *
 *	  We collect all hashed nodes into a single "phase", numbered 0, and create
 *	  a sorted phase (numbered 1..n) for each AGG_SORTED or AGG_PLAIN node.
 *	  Phase 0 is allocated even if there are no hashes, but remains unused in
 *	  that case.
 *
 *	  AGG_HASHED nodes actually refer to only a single grouping set each,
 *	  because for each hashed grouping we need a separate grpColIdx and
 *	  numGroups estimate.  AGG_SORTED nodes represent a "rollup", a list of
 *	  grouping sets that share a sort order.  Each AGG_SORTED node other than
 *	  the first one has an associated Sort node which describes the sort order
 *	  to be used; the first sorted node takes its input from the outer subtree,
 *	  which the planner has already arranged to provide ordered data.
 *
 *	  Memory and ExprContext usage:
 *
 *	  Because we're accumulating aggregate values across input rows, we need to
 *	  use more memory contexts than just simple input/output tuple contexts.
 *	  In fact, for a rollup, we need a separate context for each grouping set
 *	  so that we can reset the inner (finer-grained) aggregates on their group
 *	  boundaries while continuing to accumulate values for outer
 *	  (coarser-grained) groupings.  On top of this, we might be simultaneously
 *	  populating hashtables; however, we only need one context for all the
 *	  hashtables.
 *
 *	  So we create an array, aggcontexts, with an ExprContext for each grouping
 *	  set in the largest rollup that we're going to process, and use the
 *	  per-tuple memory context of those ExprContexts to store the aggregate
 *	  transition values.  hashcontext is the single context created to support
 *	  all hash tables.
 *
 *	  Spilling To Disk
 *
 *	  When performing hash aggregation, if the hash table memory exceeds the
 *	  limit (see hash_agg_check_limits()), we enter "spill mode". In spill
 *	  mode, we advance the transition states only for groups already in the
 *	  hash table. For tuples that would need to create a new hash table
 *	  entries (and initialize new transition states), we instead spill them to
 *	  disk to be processed later. The tuples are spilled in a partitioned
 *	  manner, so that subsequent batches are smaller and less likely to exceed
 *	  hash_mem (if a batch does exceed hash_mem, it must be spilled
 *	  recursively).
 *
 *	  Spilled data is written to logical tapes. These provide better control
 *	  over memory usage, disk space, and the number of files than if we were
 *	  to use a BufFile for each spill.  We don't know the number of tapes needed
 *	  at the start of the algorithm (because it can recurse), so a tape set is
 *	  allocated at the beginning, and individual tapes are created as needed.
 *	  As a particular tape is read, logtape.c recycles its disk space. When a
 *	  tape is read to completion, it is destroyed entirely.
 *
 *	  Tapes' buffers can take up substantial memory when many tapes are open at
 *	  once. We only need one tape open at a time in read mode (using a buffer
 *	  that's a multiple of BLCKSZ); but we need one tape open in write mode (each
 *	  requiring a buffer of size BLCKSZ) for each partition.
 *
 *	  Note that it's possible for transition states to start small but then
 *	  grow very large; for instance in the case of ARRAY_AGG. In such cases,
 *	  it's still possible to significantly exceed hash_mem. We try to avoid
 *	  this situation by estimating what will fit in the available memory, and
 *	  imposing a limit on the number of groups separately from the amount of
 *	  memory consumed.
 *
 *    Transition / Combine function invocation:
 *
 *    For performance reasons transition functions, including combine
 *    functions, aren't invoked one-by-one from nodeAgg.c after computing
 *    arguments using the expression evaluation engine. Instead
 *    ExecBuildAggTrans() builds one large expression that does both argument
 *    evaluation and transition function invocation. That avoids performance
 *    issues due to repeated uses of expression evaluation, complications due
 *    to filter expressions having to be evaluated early, and allows to JIT
 *    the entire expression into one native function.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/executor/nodeAgg.rs
 *
 * Ported from nodeAgg.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_short, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ExecInitAgg(_, _, _));
pg_check_decl!(ExecEndAgg(_));
pg_check_decl!(ExecReScanAgg(_));
pg_check_decl!(hash_agg_entry_size(_, _, _));
pg_check_decl!(hash_agg_set_limits(_, _, _, _, _, _));
pg_check_decl!(ExecAggEstimate(_, _));
pg_check_decl!(ExecAggInitializeDSM(_, _));
pg_check_decl!(ExecAggInitializeWorker(_, _));
pg_check_decl!(ExecAggRetrieveInstrumentation(_));
pg_check_decl!(AggCheckCallContext(_, _));
pg_check_decl!(AggGetAggref(_));
pg_check_decl!(AggGetTempMemoryContext(_));
pg_check_decl!(AggStateIsShared(_));
pg_check_decl!(AggRegisterCallback(_, _, _));

/*
 * Control how many partitions are created when spilling HashAgg to
 * disk.
 *
 * HASHAGG_PARTITION_FACTOR is multiplied by the estimated number of
 * partitions needed such that each partition will fit in memory. The factor
 * is set higher than one because there's not a high cost to having a few too
 * many partitions, and it makes it less likely that a partition will need to
 * be spilled recursively. Another benefit of having more, smaller partitions
 * is that small hash tables may perform better than large ones due to memory
 * caching effects.
 *
 * We also specify a min and max number of partitions per spill. Too few might
 * mean a lot of wasted I/O from repeated spilling of the same tuples. Too
 * many will result in lots of memory wasted buffering the spill files (which
 * could instead be spent on a larger hash table).
 */
const HASHAGG_PARTITION_FACTOR: f64 = 1.50;
const HASHAGG_MIN_PARTITIONS: c_int = 4;
const HASHAGG_MAX_PARTITIONS: c_int = 1024;

/*
 * For reading from tapes, the buffer size must be a multiple of
 * BLCKSZ. Larger values help when reading from multiple tapes concurrently,
 * but that doesn't happen in HashAgg, so we simply use BLCKSZ. Writing to a
 * tape always uses a buffer of size BLCKSZ.
 */
/* BLCKSZ is a plain int in pg_config.h */
const HASHAGG_READ_BUFFER_SIZE: c_int = BLCKSZ;
const HASHAGG_WRITE_BUFFER_SIZE: c_int = BLCKSZ;

/*
 * HyperLogLog is used for estimating the cardinality of the spilled tuples in
 * a given partition. 5 bits corresponds to a size of about 32 bytes and a
 * worst-case error of around 18%. That's effective enough to choose a
 * reasonable number of partitions when recursing.
 */
const HASHAGG_HLL_BIT_WIDTH: c_int = 5;

/*
 * Assume the palloc overhead always uses sizeof(MemoryChunk) bytes.
 */
const CHUNKHDRSZ: usize = size_of::<MemoryChunk>();

/*
 * Represents partitioned spill data for a single hashtable. Contains the
 * necessary information to route tuples to the correct partition, and to
 * transform the spilled data into new batches.
 *
 * The high bits are used for partition selection (when recursing, we ignore
 * the bits that have already been used for partition selection at an earlier
 * level).
 */
/*
 * Declared, not defined, in nodes/execnodes.h (struct HashAggSpill, the
 * type of AggState.hash_spills); this definition shadows the opaque one of
 * the bindings.
 */
#[repr(C)]
struct HashAggSpill {
    npartitions: c_int,                /* number of partitions */
    partitions: *mut *mut LogicalTape, /* spill partition tapes */
    ntuples: *mut int64,               /* number of tuples in each partition */
    mask: uint32,                      /* mask to find partition from hash value */
    shift: c_int,                      /* after masking, shift by this amount */
    hll_card: *mut hyperLogLogState,   /* cardinality estimate for contents */
}

/* sizes and offsets from a C program compiled against the 19.0 headers */
const _: () = assert!(size_of::<HashAggSpill>() == 40);
const _: () = assert!(offset_of!(HashAggSpill, npartitions) == 0);
const _: () = assert!(offset_of!(HashAggSpill, partitions) == 8);
const _: () = assert!(offset_of!(HashAggSpill, ntuples) == 16);
const _: () = assert!(offset_of!(HashAggSpill, mask) == 24);
const _: () = assert!(offset_of!(HashAggSpill, shift) == 28);
const _: () = assert!(offset_of!(HashAggSpill, hll_card) == 32);

/*
 * Represents work to be done for one pass of hash aggregation (with only one
 * grouping set).
 *
 * Also tracks the bits of the hash already used for partition selection by
 * earlier iterations, so that this batch can use new bits. If all bits have
 * already been used, no partitioning will be done (any spilled data will go
 * to a single output tape).
 */
#[repr(C)]
struct HashAggBatch {
    setno: c_int,                 /* grouping set */
    used_bits: c_int,             /* number of bits of hash already used */
    input_tape: *mut LogicalTape, /* input partition tape */
    input_tuples: int64,          /* number of tuples in this batch */
    input_card: f64,              /* estimated group cardinality */
}

const _: () = assert!(size_of::<HashAggBatch>() == 32);
const _: () = assert!(offset_of!(HashAggBatch, setno) == 0);
const _: () = assert!(offset_of!(HashAggBatch, used_bits) == 4);
const _: () = assert!(offset_of!(HashAggBatch, input_tape) == 8);
const _: () = assert!(offset_of!(HashAggBatch, input_tuples) == 16);
const _: () = assert!(offset_of!(HashAggBatch, input_card) == 24);

/* used to find referenced colnos */
#[repr(C)]
struct FindColsContext {
    is_aggref: bool,              /* is under an aggref */
    aggregated: *mut Bitmapset,   /* column references under an aggref */
    unaggregated: *mut Bitmapset, /* other column references */
}

const _: () = assert!(size_of::<FindColsContext>() == 24);
const _: () = assert!(offset_of!(FindColsContext, is_aggref) == 0);
const _: () = assert!(offset_of!(FindColsContext, aggregated) == 8);
const _: () = assert!(offset_of!(FindColsContext, unaggregated) == 16);

/// `fcinfo->args[n]`, through a raw pointer to the flexible array member.
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, n: c_int) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args)
        .cast::<NullableDatum>()
        .offset(n as isize)
}

/*
 * Select the current grouping set; affects current_set and
 * curaggcontext.
 */
unsafe fn select_current_set(aggstate: *mut AggState, setno: c_int, is_hash: bool) {
    /*
     * When changing this, also adapt ExecAggPlainTransByVal() and
     * ExecAggPlainTransByRef().
     */
    if is_hash {
        (*aggstate).curaggcontext = (*aggstate).hashcontext;
    } else {
        (*aggstate).curaggcontext = *(*aggstate).aggcontexts.offset(setno as isize);
    }

    (*aggstate).current_set = setno;
}

/*
 * Switch to phase "newphase", which must either be 0 or 1 (to reset) or
 * current_phase + 1. Juggle the tuplesorts accordingly.
 *
 * Phase 0 is for hashing, which we currently handle last in the AGG_MIXED
 * case, so when entering phase 0, all we need to do is drop open sorts.
 */
unsafe fn initialize_phase(aggstate: *mut AggState, newphase: c_int) {
    Assert!(newphase <= 1 || newphase == (*aggstate).current_phase.wrapping_add(1));

    /*
     * Whatever the previous state, we're now done with whatever input
     * tuplesort was in use.
     */
    if !(*aggstate).sort_in.is_null() {
        tuplesort_end((*aggstate).sort_in);
        (*aggstate).sort_in = null_mut();
    }

    if newphase <= 1 {
        /*
         * Discard any existing output tuplesort.
         */
        if !(*aggstate).sort_out.is_null() {
            tuplesort_end((*aggstate).sort_out);
            (*aggstate).sort_out = null_mut();
        }
    } else {
        /*
         * The old output tuplesort becomes the new input one, and this is the
         * right time to actually sort it.
         */
        (*aggstate).sort_in = (*aggstate).sort_out;
        (*aggstate).sort_out = null_mut();
        Assert!(!(*aggstate).sort_in.is_null());
        tuplesort_performsort((*aggstate).sort_in);
    }

    /*
     * If this isn't the last phase, we need to sort appropriately for the
     * next phase in sequence.
     */
    if newphase > 0 && newphase < (*aggstate).numphases.wrapping_sub(1) {
        /* newphase + 1 < numphases: an index into phases[] */
        let sortnode: *mut Sort = (*(*aggstate).phases.offset((newphase + 1) as isize)).sortnode;
        let outerNode: *mut PlanState = outerPlanState(aggstate);
        let tupDesc: TupleDesc = ExecGetResultType(outerNode);

        (*aggstate).sort_out = tuplesort_begin_heap(
            tupDesc,
            (*sortnode).numCols,
            (*sortnode).sortColIdx,
            (*sortnode).sortOperators,
            (*sortnode).collations,
            (*sortnode).nullsFirst,
            work_mem,
            null_mut(),
            TUPLESORT_NONE,
        );
    }

    (*aggstate).current_phase = newphase;
    (*aggstate).phase = (*aggstate).phases.offset(newphase as isize);
}

/*
 * Fetch a tuple from either the outer plan (for phase 1) or from the sorter
 * populated by the previous phase.  Copy it to the sorter for the next phase
 * if any.
 *
 * Callers cannot rely on memory for tuple in returned slot remaining valid
 * past any subsequently fetched tuple.
 */
unsafe fn fetch_input_tuple(aggstate: *mut AggState) -> *mut TupleTableSlot {
    let slot: *mut TupleTableSlot;

    if !(*aggstate).sort_in.is_null() {
        /* make sure we check for interrupts in either path through here */
        CHECK_FOR_INTERRUPTS();
        if !tuplesort_gettupleslot(
            (*aggstate).sort_in,
            true,
            false,
            (*aggstate).sort_slot,
            null_mut(),
        ) {
            return null_mut();
        }
        slot = (*aggstate).sort_slot;
    } else {
        slot = ExecProcNode(outerPlanState(aggstate));
    }

    if !TupIsNull(slot) && !(*aggstate).sort_out.is_null() {
        tuplesort_puttupleslot((*aggstate).sort_out, slot);
    }

    slot
}

/*
 * (Re)Initialize an individual aggregate.
 *
 * This function handles only one grouping set, already set in
 * aggstate->current_set.
 *
 * When called, CurrentMemoryContext should be the per-query context.
 */
unsafe fn initialize_aggregate(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
    pergroupstate: AggStatePerGroup,
) {
    /*
     * Start a fresh sort operation for each DISTINCT/ORDER BY aggregate.
     */
    if (*pertrans).aggsortrequired {
        /*
         * In case of rescan, maybe there could be an uncompleted sort
         * operation?  Clean it up if so.
         */
        if !(*(*pertrans)
            .sortstates
            .offset((*aggstate).current_set as isize))
        .is_null()
        {
            tuplesort_end(
                *(*pertrans)
                    .sortstates
                    .offset((*aggstate).current_set as isize),
            );
        }

        /*
         * We use a plain Datum sorter when there's a single input column and
         * a single sort key; otherwise sort the full tuple.  (See comments
         * for process_ordered_aggregate_single.)
         */
        if (*pertrans).numInputs == 1 && (*pertrans).numSortCols == 1 {
            let attr: Form_pg_attribute = TupleDescAttr((*pertrans).sortdesc, 0);

            *(*pertrans)
                .sortstates
                .offset((*aggstate).current_set as isize) = tuplesort_begin_datum(
                (*attr).atttypid,
                *(*pertrans).sortOperators.offset(0),
                *(*pertrans).sortCollations.offset(0),
                *(*pertrans).sortNullsFirst.offset(0),
                work_mem,
                null_mut(),
                TUPLESORT_NONE,
            );
        } else {
            *(*pertrans)
                .sortstates
                .offset((*aggstate).current_set as isize) = tuplesort_begin_heap(
                (*pertrans).sortdesc,
                (*pertrans).numSortCols,
                (*pertrans).sortColIdx,
                (*pertrans).sortOperators,
                (*pertrans).sortCollations,
                (*pertrans).sortNullsFirst,
                work_mem,
                null_mut(),
                TUPLESORT_NONE,
            );
        }
    }

    /*
     * (Re)set transValue to the initial value.
     *
     * Note that when the initial value is pass-by-ref, we must copy it (into
     * the aggcontext) since we will pfree the transValue later.
     */
    if (*pertrans).initValueIsNull {
        (*pergroupstate).transValue = (*pertrans).initValue;
    } else {
        let oldContext: MemoryContext;

        oldContext = MemoryContextSwitchTo((*(*aggstate).curaggcontext).ecxt_per_tuple_memory);
        (*pergroupstate).transValue = datumCopy(
            (*pertrans).initValue,
            (*pertrans).transtypeByVal,
            (*pertrans).transtypeLen as c_int,
        );
        MemoryContextSwitchTo(oldContext);
    }
    (*pergroupstate).transValueIsNull = (*pertrans).initValueIsNull;

    /*
     * If the initial value for the transition state doesn't exist in the
     * pg_aggregate table then we will let the first non-NULL value returned
     * from the outer procNode become the initial value. (This is useful for
     * aggregates like max() and min().) The noTransValue flag signals that we
     * still need to do this.
     */
    (*pergroupstate).noTransValue = (*pertrans).initValueIsNull;
}

/*
 * Initialize all aggregate transition states for a new group of input values.
 *
 * If there are multiple grouping sets, we initialize only the first numReset
 * of them (the grouping sets are ordered so that the most specific one, which
 * is reset most often, is first). As a convenience, if numReset is 0, we
 * reinitialize all sets.
 *
 * NB: This cannot be used for hash aggregates, as for those the grouping set
 * number has to be specified from further up.
 *
 * When called, CurrentMemoryContext should be the per-query context.
 */
unsafe fn initialize_aggregates(
    aggstate: *mut AggState,
    pergroups: *mut AggStatePerGroup,
    mut numReset: c_int,
) {
    let mut transno: c_int;
    let numGroupingSets: c_int = Max((*(*aggstate).phase).numsets, 1);
    let mut setno: c_int = 0;
    let numTrans: c_int = (*aggstate).numtrans;
    let transstates: AggStatePerTrans = (*aggstate).pertrans;

    if numReset == 0 {
        numReset = numGroupingSets;
    }

    /* for (setno = 0; ...): setno is already 0 */
    while setno < numReset {
        let pergroup: AggStatePerGroup = *pergroups.offset(setno as isize);

        select_current_set(aggstate, setno, false);

        transno = 0;
        while transno < numTrans {
            let pertrans: AggStatePerTrans = transstates.offset(transno as isize);
            let pergroupstate: AggStatePerGroup = pergroup.offset(transno as isize);

            initialize_aggregate(aggstate, pertrans, pergroupstate);
            transno += 1;
        }
        setno += 1;
    }
}

/*
 * Given new input value(s), advance the transition function of one aggregate
 * state within one grouping set only (already set in aggstate->current_set)
 *
 * The new values (and null flags) have been preloaded into argument positions
 * 1 and up in pertrans->transfn_fcinfo, so that we needn't copy them again to
 * pass to the transition function.  We also expect that the static fields of
 * the fcinfo are already initialized; that was done by ExecInitAgg().
 *
 * It doesn't matter which memory context this is called in.
 */
unsafe fn advance_transition_function(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
    pergroupstate: AggStatePerGroup,
) {
    let fcinfo: FunctionCallInfo = (*pertrans).transfn_fcinfo;
    let oldContext: MemoryContext;
    let mut newVal: Datum;

    if (*pertrans).transfn.fn_strict {
        /*
         * For a strict transfn, nothing happens when there's a NULL input; we
         * just keep the prior transValue.
         */
        let numTransInputs: c_int = (*pertrans).numTransInputs;
        let mut i: c_int;

        i = 1;
        while i <= numTransInputs {
            if (*fcinfo_arg(fcinfo, i)).isnull {
                return;
            }
            i += 1;
        }
        if (*pergroupstate).noTransValue {
            /*
             * transValue has not been initialized. This is the first non-NULL
             * input value. We use it as the initial value for transValue. (We
             * already checked that the agg's input type is binary-compatible
             * with its transtype, so straight copy here is OK.)
             *
             * We must copy the datum into aggcontext if it is pass-by-ref. We
             * do not need to pfree the old transValue, since it's NULL.
             */
            oldContext = MemoryContextSwitchTo((*(*aggstate).curaggcontext).ecxt_per_tuple_memory);
            (*pergroupstate).transValue = datumCopy(
                (*fcinfo_arg(fcinfo, 1)).value,
                (*pertrans).transtypeByVal,
                (*pertrans).transtypeLen as c_int,
            );
            (*pergroupstate).transValueIsNull = false;
            (*pergroupstate).noTransValue = false;
            MemoryContextSwitchTo(oldContext);
            return;
        }
        if (*pergroupstate).transValueIsNull {
            /*
             * Don't call a strict function with NULL inputs.  Note it is
             * possible to get here despite the above tests, if the transfn is
             * strict *and* returned a NULL on a prior cycle. If that happens
             * we will propagate the NULL all the way to the end.
             */
            return;
        }
    }

    /* We run the transition functions in per-input-tuple memory context */
    oldContext = MemoryContextSwitchTo((*(*aggstate).tmpcontext).ecxt_per_tuple_memory);

    /* set up aggstate->curpertrans for AggGetAggref() */
    (*aggstate).curpertrans = pertrans;

    /*
     * OK to call the transition function
     */
    (*fcinfo_arg(fcinfo, 0)).value = (*pergroupstate).transValue;
    (*fcinfo_arg(fcinfo, 0)).isnull = (*pergroupstate).transValueIsNull;
    (*fcinfo).isnull = false; /* just in case transfn doesn't set it */

    newVal = FunctionCallInvoke(fcinfo);

    (*aggstate).curpertrans = null_mut();

    /*
     * If pass-by-ref datatype, must copy the new value into aggcontext and
     * free the prior transValue.  But if transfn returned a pointer to its
     * first input, we don't need to do anything.
     *
     * It's safe to compare newVal with pergroup->transValue without regard
     * for either being NULL, because ExecAggCopyTransValue takes care to set
     * transValue to 0 when NULL. Otherwise we could end up accidentally not
     * reparenting, when the transValue has the same numerical value as
     * newValue, despite being NULL.  This is a somewhat hot path, making it
     * undesirable to instead solve this with another branch for the common
     * case of the transition function returning its (modified) input
     * argument.
     */
    if !(*pertrans).transtypeByVal
        && DatumGetPointer(newVal) != DatumGetPointer((*pergroupstate).transValue)
    {
        newVal = ExecAggCopyTransValue(
            aggstate,
            pertrans,
            newVal,
            (*fcinfo).isnull,
            (*pergroupstate).transValue,
            (*pergroupstate).transValueIsNull,
        );
    }

    (*pergroupstate).transValue = newVal;
    (*pergroupstate).transValueIsNull = (*fcinfo).isnull;

    MemoryContextSwitchTo(oldContext);
}

/*
 * Advance each aggregate transition state for one input tuple.  The input
 * tuple has been stored in tmpcontext->ecxt_outertuple, so that it is
 * accessible to ExecEvalExpr.
 *
 * We have two sets of transition states to handle: one for sorted aggregation
 * and one for hashed; we do them both here, to avoid multiple evaluation of
 * the inputs.
 *
 * When called, CurrentMemoryContext should be the per-query context.
 */
unsafe fn advance_aggregates(aggstate: *mut AggState) {
    ExecEvalExprNoReturnSwitchContext((*(*aggstate).phase).evaltrans, (*aggstate).tmpcontext);
}

/*
 * Run the transition function for a DISTINCT or ORDER BY aggregate
 * with only one input.  This is called after we have completed
 * entering all the input values into the sort object.  We complete the
 * sort, read out the values in sorted order, and run the transition
 * function on each value (applying DISTINCT if appropriate).
 *
 * Note that the strictness of the transition function was checked when
 * entering the values into the sort, so we don't check it again here;
 * we just apply standard SQL DISTINCT logic.
 *
 * The one-input case is handled separately from the multi-input case
 * for performance reasons: for single by-value inputs, such as the
 * common case of count(distinct id), the tuplesort_getdatum code path
 * is around 300% faster.  (The speedup for by-reference types is less
 * but still noticeable.)
 *
 * This function handles only one grouping set (already set in
 * aggstate->current_set).
 *
 * When called, CurrentMemoryContext should be the per-query context.
 */
unsafe fn process_ordered_aggregate_single(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
    pergroupstate: AggStatePerGroup,
) {
    let mut oldVal: Datum = 0 as Datum;
    let mut oldIsNull: bool = true;
    let mut haveOldVal: bool = false;
    let workcontext: MemoryContext = (*(*aggstate).tmpcontext).ecxt_per_tuple_memory;
    let mut oldContext: MemoryContext;
    let isDistinct: bool = (*pertrans).numDistinctCols > 0;
    let mut newAbbrevVal: Datum = 0 as Datum;
    let mut oldAbbrevVal: Datum = 0 as Datum;
    let fcinfo: FunctionCallInfo = (*pertrans).transfn_fcinfo;
    let newVal: *mut Datum;
    let isNull: *mut bool;

    Assert!((*pertrans).numDistinctCols < 2);

    tuplesort_performsort(
        *(*pertrans)
            .sortstates
            .offset((*aggstate).current_set as isize),
    );

    /* Load the column into argument 1 (arg 0 will be transition value) */
    newVal = &raw mut (*fcinfo_arg(fcinfo, 1)).value;
    isNull = &raw mut (*fcinfo_arg(fcinfo, 1)).isnull;

    /*
     * Note: if input type is pass-by-ref, the datums returned by the sort are
     * freshly palloc'd in the per-query context, so we must be careful to
     * pfree them when they are no longer needed.
     */

    while tuplesort_getdatum(
        *(*pertrans)
            .sortstates
            .offset((*aggstate).current_set as isize),
        true,
        false,
        newVal,
        isNull,
        &raw mut newAbbrevVal,
    ) {
        /*
         * Clear and select the working context for evaluation of the equality
         * function and transition function.
         */
        MemoryContextReset(workcontext);
        oldContext = MemoryContextSwitchTo(workcontext);

        /*
         * If DISTINCT mode, and not distinct from prior, skip it.
         */
        if isDistinct
            && haveOldVal
            && ((oldIsNull && *isNull)
                || (!oldIsNull
                    && !*isNull
                    && oldAbbrevVal == newAbbrevVal
                    && DatumGetBool(FunctionCall2Coll(
                        &raw mut (*pertrans).equalfnOne,
                        (*pertrans).aggCollation,
                        oldVal,
                        *newVal,
                    ))))
        {
            MemoryContextSwitchTo(oldContext);
            continue;
        } else {
            advance_transition_function(aggstate, pertrans, pergroupstate);

            MemoryContextSwitchTo(oldContext);

            /*
             * Forget the old value, if any, and remember the new one for
             * subsequent equality checks.
             */
            if !(*pertrans).inputtypeByVal {
                if !oldIsNull {
                    pfree(DatumGetPointer(oldVal));
                }
                if !*isNull {
                    oldVal = datumCopy(
                        *newVal,
                        (*pertrans).inputtypeByVal,
                        (*pertrans).inputtypeLen as c_int,
                    );
                }
            } else {
                oldVal = *newVal;
            }
            oldAbbrevVal = newAbbrevVal;
            oldIsNull = *isNull;
            haveOldVal = true;
        }
    }

    if !oldIsNull && !(*pertrans).inputtypeByVal {
        pfree(DatumGetPointer(oldVal));
    }

    tuplesort_end(
        *(*pertrans)
            .sortstates
            .offset((*aggstate).current_set as isize),
    );
    *(*pertrans)
        .sortstates
        .offset((*aggstate).current_set as isize) = null_mut();
}

/*
 * Run the transition function for a DISTINCT or ORDER BY aggregate
 * with multiple inputs or sort keys.  This is called after we have completed
 * entering all the input values into the sort object.  We complete the
 * sort, read out the values in sorted order, and run the transition
 * function on each value (applying DISTINCT if appropriate).
 *
 * This function handles only one grouping set (already set in
 * aggstate->current_set).
 *
 * When called, CurrentMemoryContext should be the per-query context.
 */
#[allow(clippy::manual_swap)] /* as the C has it */
unsafe fn process_ordered_aggregate_multi(
    aggstate: *mut AggState,
    pertrans: AggStatePerTrans,
    pergroupstate: AggStatePerGroup,
) {
    let tmpcontext: *mut ExprContext = (*aggstate).tmpcontext;
    let fcinfo: FunctionCallInfo = (*pertrans).transfn_fcinfo;
    let mut slot1: *mut TupleTableSlot = (*pertrans).sortslot;
    let mut slot2: *mut TupleTableSlot = (*pertrans).uniqslot;
    let numTransInputs: c_int = (*pertrans).numTransInputs;
    let numDistinctCols: c_int = (*pertrans).numDistinctCols;
    let mut newAbbrevVal: Datum = 0 as Datum;
    let mut oldAbbrevVal: Datum = 0 as Datum;
    let mut haveOldValue: bool = false;
    let save: *mut TupleTableSlot = (*(*aggstate).tmpcontext).ecxt_outertuple;
    let mut i: c_int;

    tuplesort_performsort(
        *(*pertrans)
            .sortstates
            .offset((*aggstate).current_set as isize),
    );

    ExecClearTuple(slot1);
    if !slot2.is_null() {
        ExecClearTuple(slot2);
    }

    while tuplesort_gettupleslot(
        *(*pertrans)
            .sortstates
            .offset((*aggstate).current_set as isize),
        true,
        true,
        slot1,
        &raw mut newAbbrevVal,
    ) {
        CHECK_FOR_INTERRUPTS();

        (*tmpcontext).ecxt_outertuple = slot1;
        (*tmpcontext).ecxt_innertuple = slot2;

        if numDistinctCols == 0
            || !haveOldValue
            || newAbbrevVal != oldAbbrevVal
            || !ExecQual((*pertrans).equalfnMulti, tmpcontext)
        {
            /*
             * Extract the first numTransInputs columns as datums to pass to
             * the transfn.
             */
            slot_getsomeattrs(slot1, numTransInputs);

            /* Load values into fcinfo */
            /* Start from 1, since the 0th arg will be the transition value */
            i = 0;
            while i < numTransInputs {
                (*fcinfo_arg(fcinfo, i + 1)).value = *(*slot1).tts_values.offset(i as isize);
                (*fcinfo_arg(fcinfo, i + 1)).isnull = *(*slot1).tts_isnull.offset(i as isize);
                i += 1;
            }

            advance_transition_function(aggstate, pertrans, pergroupstate);

            if numDistinctCols > 0 {
                /* swap the slot pointers to retain the current tuple */
                let tmpslot: *mut TupleTableSlot = slot2;

                slot2 = slot1;
                slot1 = tmpslot;
                /* avoid ExecQual() calls by reusing abbreviated keys */
                oldAbbrevVal = newAbbrevVal;
                haveOldValue = true;
            }
        }

        /* Reset context each time */
        ResetExprContext(tmpcontext);

        ExecClearTuple(slot1);
    }

    if !slot2.is_null() {
        ExecClearTuple(slot2);
    }

    tuplesort_end(
        *(*pertrans)
            .sortstates
            .offset((*aggstate).current_set as isize),
    );
    *(*pertrans)
        .sortstates
        .offset((*aggstate).current_set as isize) = null_mut();

    /* restore previous slot, potentially in use for grouping sets */
    (*tmpcontext).ecxt_outertuple = save;
}

/*
 * Compute the final value of one aggregate.
 *
 * This function handles only one grouping set (already set in
 * aggstate->current_set).
 *
 * The finalfn will be run, and the result delivered, in the
 * output-tuple context; caller's CurrentMemoryContext does not matter.
 * (But note that in some cases, such as when there is no finalfn, the
 * result might be a pointer to or into the agg's transition value.)
 *
 * The finalfn uses the state as set in the transno.  This also might be
 * being used by another aggregate function, so it's important that we do
 * nothing destructive here.  Moreover, the aggregate's final value might
 * get used in multiple places, so we mustn't return a R/W expanded datum.
 */
unsafe fn finalize_aggregate(
    aggstate: *mut AggState,
    peragg: AggStatePerAgg,
    pergroupstate: AggStatePerGroup,
    resultVal: *mut Datum,
    resultIsNull: *mut bool,
) {
    LOCAL_FCINFO!(fcinfo, FUNC_MAX_ARGS);
    let mut anynull: bool = false;
    let oldContext: MemoryContext;
    let mut i: c_int;
    let mut lc: *mut ListCell;
    let pertrans: AggStatePerTrans = (*aggstate).pertrans.offset((*peragg).transno as isize);

    oldContext = MemoryContextSwitchTo((*(*aggstate).ss.ps.ps_ExprContext).ecxt_per_tuple_memory);

    /*
     * Evaluate any direct arguments.  We do this even if there's no finalfn
     * (which is unlikely anyway), so that side-effects happen as expected.
     * The direct arguments go into arg positions 1 and up, leaving position 0
     * for the transition state value.
     */
    i = 1;
    foreach!(lc, (*peragg).aggdirectargs, {
        let expr: *mut ExprState = *lfirst(lc) as *mut ExprState;

        (*fcinfo_arg(fcinfo, i)).value = ExecEvalExpr(
            expr,
            (*aggstate).ss.ps.ps_ExprContext,
            &raw mut (*fcinfo_arg(fcinfo, i)).isnull,
        );
        anynull |= (*fcinfo_arg(fcinfo, i)).isnull;
        i += 1;
    });

    /*
     * Apply the agg's finalfn if one is provided, else return transValue.
     */
    if OidIsValid((*peragg).finalfn_oid) {
        let numFinalArgs: c_int = (*peragg).numFinalArgs;

        /* set up aggstate->curperagg for AggGetAggref() */
        (*aggstate).curperagg = peragg;

        InitFunctionCallInfoData(
            fcinfo,
            &raw mut (*peragg).finalfn,
            numFinalArgs as c_short,
            (*pertrans).aggCollation,
            aggstate as *mut Node,
            null_mut(),
        );

        /* Fill in the transition state value */
        (*fcinfo_arg(fcinfo, 0)).value = MakeExpandedObjectReadOnly(
            (*pergroupstate).transValue,
            (*pergroupstate).transValueIsNull,
            (*pertrans).transtypeLen,
        );
        (*fcinfo_arg(fcinfo, 0)).isnull = (*pergroupstate).transValueIsNull;
        anynull |= (*pergroupstate).transValueIsNull;

        /* Fill any remaining argument positions with nulls */
        while i < numFinalArgs {
            (*fcinfo_arg(fcinfo, i)).value = 0 as Datum;
            (*fcinfo_arg(fcinfo, i)).isnull = true;
            anynull = true;
            i += 1;
        }

        if (*(*fcinfo).flinfo).fn_strict && anynull {
            /* don't call a strict function with NULL inputs */
            *resultVal = 0 as Datum;
            *resultIsNull = true;
        } else {
            let result: Datum;

            result = FunctionCallInvoke(fcinfo);
            *resultIsNull = (*fcinfo).isnull;
            *resultVal =
                MakeExpandedObjectReadOnly(result, (*fcinfo).isnull, (*peragg).resulttypeLen);
        }
        (*aggstate).curperagg = null_mut();
    } else {
        *resultVal = MakeExpandedObjectReadOnly(
            (*pergroupstate).transValue,
            (*pergroupstate).transValueIsNull,
            (*pertrans).transtypeLen,
        );
        *resultIsNull = (*pergroupstate).transValueIsNull;
    }

    MemoryContextSwitchTo(oldContext);
}

/*
 * Compute the output value of one partial aggregate.
 *
 * The serialization function will be run, and the result delivered, in the
 * output-tuple context; caller's CurrentMemoryContext does not matter.
 */
unsafe fn finalize_partialaggregate(
    aggstate: *mut AggState,
    peragg: AggStatePerAgg,
    pergroupstate: AggStatePerGroup,
    resultVal: *mut Datum,
    resultIsNull: *mut bool,
) {
    let pertrans: AggStatePerTrans = (*aggstate).pertrans.offset((*peragg).transno as isize);
    let oldContext: MemoryContext;

    oldContext = MemoryContextSwitchTo((*(*aggstate).ss.ps.ps_ExprContext).ecxt_per_tuple_memory);

    /*
     * serialfn_oid will be set if we must serialize the transvalue before
     * returning it
     */
    if OidIsValid((*pertrans).serialfn_oid) {
        /* Don't call a strict serialization function with NULL input. */
        if (*pertrans).serialfn.fn_strict && (*pergroupstate).transValueIsNull {
            *resultVal = 0 as Datum;
            *resultIsNull = true;
        } else {
            let fcinfo: FunctionCallInfo = (*pertrans).serialfn_fcinfo;
            let result: Datum;

            (*fcinfo_arg(fcinfo, 0)).value = MakeExpandedObjectReadOnly(
                (*pergroupstate).transValue,
                (*pergroupstate).transValueIsNull,
                (*pertrans).transtypeLen,
            );
            (*fcinfo_arg(fcinfo, 0)).isnull = (*pergroupstate).transValueIsNull;
            (*fcinfo).isnull = false;

            result = FunctionCallInvoke(fcinfo);
            *resultIsNull = (*fcinfo).isnull;
            *resultVal =
                MakeExpandedObjectReadOnly(result, (*fcinfo).isnull, (*peragg).resulttypeLen);
        }
    } else {
        *resultVal = MakeExpandedObjectReadOnly(
            (*pergroupstate).transValue,
            (*pergroupstate).transValueIsNull,
            (*pertrans).transtypeLen,
        );
        *resultIsNull = (*pergroupstate).transValueIsNull;
    }

    MemoryContextSwitchTo(oldContext);
}

/*
 * Extract the attributes that make up the grouping key into the
 * hashslot. This is necessary to compute the hash or perform a lookup.
 */
#[inline(always)]
unsafe fn prepare_hash_slot(
    perhash: AggStatePerHash,
    inputslot: *mut TupleTableSlot,
    hashslot: *mut TupleTableSlot,
) {
    let mut i: c_int;

    /* transfer just the needed columns into hashslot */
    slot_getsomeattrs(inputslot, (*perhash).largestGrpColIdx);
    ExecClearTuple(hashslot);

    i = 0;
    while i < (*perhash).numhashGrpCols {
        let varNumber: c_int =
            (*(*perhash).hashGrpColIdxInput.offset(i as isize) as c_int).wrapping_sub(1);

        *(*hashslot).tts_values.offset(i as isize) =
            *(*inputslot).tts_values.offset(varNumber as isize);
        *(*hashslot).tts_isnull.offset(i as isize) =
            *(*inputslot).tts_isnull.offset(varNumber as isize);
        i += 1;
    }
    ExecStoreVirtualTuple(hashslot);
}

/*
 * Prepare to finalize and project based on the specified representative tuple
 * slot and grouping set.
 *
 * In the specified tuple slot, force to null all attributes that should be
 * read as null in the context of the current grouping set.  Also stash the
 * current group bitmap where GroupingExpr can get at it.
 *
 * This relies on four conditions:
 *
 * 1) Nothing is ever going to try and extract the whole tuple from this slot,
 * only reference it in evaluations, which will only access individual
 * attributes.
 *
 * 2) No system columns are going to need to be nulled. (If a system column is
 * referenced in a group clause, it is actually projected in the outer plan
 * tlist.)
 *
 * 3) Within a given phase, we never need to recover the value of an attribute
 * once it has been set to null.
 *
 * 4) We must extract all remaining required attributes from the tuple before
 * manually adjusting the tts_isnull elements.  This is required to prevent
 * further deforming that might be required for the HAVING clause or
 * projection step from re-extracting the NULL bitmap into the tts_isnull
 * array and overwriting our manual adjustments.
 *
 * Poking into the slot this way is a bit ugly, but the consensus is that the
 * alternative was worse.
 */
unsafe fn prepare_projection_slot(
    aggstate: *mut AggState,
    slot: *mut TupleTableSlot,
    currentSet: c_int,
) {
    if !(*(*aggstate).phase).grouped_cols.is_null() {
        let grouped_cols: *mut Bitmapset = *(*(*aggstate).phase)
            .grouped_cols
            .offset(currentSet as isize);

        (*aggstate).grouped_cols = grouped_cols;

        if TTS_EMPTY(slot) {
            /*
             * Force all values to be NULL if working on an empty input tuple
             * (i.e. an empty grouping set for which no input rows were
             * supplied).
             */
            ExecStoreAllNullTuple(slot);
        } else if !(*aggstate).all_grouped_cols.is_null() {
            let mut lc: *mut ListCell;

            /*
             * Sanity check on max_colno_needed value.  all_grouped_cols is
             * arranged in desc order.
             */
            Assert!((*aggstate).max_colno_needed >= *linitial_int((*aggstate).all_grouped_cols));

            /* deform all remaining columns, per condition #4 above */
            slot_getsomeattrs(slot, (*aggstate).max_colno_needed);

            foreach!(lc, (*aggstate).all_grouped_cols, {
                let attnum: c_int = *lfirst_int(lc);

                if !bms_is_member(attnum, grouped_cols) {
                    *(*slot).tts_isnull.offset(attnum.wrapping_sub(1) as isize) = true;
                }
            });
        }
    }
}

/*
 * Compute the final value of all aggregates for one group.
 *
 * This function handles only one grouping set at a time, which the caller must
 * have selected.  It's also the caller's responsibility to adjust the supplied
 * pergroup parameter to point to the current set's transvalues.
 *
 * Results are stored in the output econtext aggvalues/aggnulls.
 */
unsafe fn finalize_aggregates(
    aggstate: *mut AggState,
    peraggs: AggStatePerAgg,
    pergroup: AggStatePerGroup,
) {
    let econtext: *mut ExprContext = (*aggstate).ss.ps.ps_ExprContext;
    let aggvalues: *mut Datum = (*econtext).ecxt_aggvalues;
    let aggnulls: *mut bool = (*econtext).ecxt_aggnulls;
    let mut aggno: c_int;

    /*
     * If there were any DISTINCT and/or ORDER BY aggregates, sort their
     * inputs and run the transition functions.
     */
    let mut transno: c_int = 0;
    while transno < (*aggstate).numtrans {
        let pertrans: AggStatePerTrans = (*aggstate).pertrans.offset(transno as isize);
        let pergroupstate: AggStatePerGroup;

        pergroupstate = pergroup.offset(transno as isize);

        if (*pertrans).aggsortrequired {
            Assert!((*aggstate).aggstrategy != AGG_HASHED && (*aggstate).aggstrategy != AGG_MIXED);

            if (*pertrans).numInputs == 1 && (*pertrans).numSortCols == 1 {
                process_ordered_aggregate_single(aggstate, pertrans, pergroupstate);
            } else {
                process_ordered_aggregate_multi(aggstate, pertrans, pergroupstate);
            }
        } else if (*pertrans).numDistinctCols > 0 && (*pertrans).haslast {
            (*pertrans).haslast = false;

            if (*pertrans).numDistinctCols == 1 {
                if !(*pertrans).inputtypeByVal && !(*pertrans).lastisnull {
                    pfree(DatumGetPointer((*pertrans).lastdatum));
                }

                (*pertrans).lastisnull = false;
                (*pertrans).lastdatum = 0 as Datum;
            } else {
                ExecClearTuple((*pertrans).uniqslot);
            }
        }
        transno += 1;
    }

    /*
     * Run the final functions.
     */
    aggno = 0;
    while aggno < (*aggstate).numaggs {
        let peragg: AggStatePerAgg = peraggs.offset(aggno as isize);
        let transno: c_int = (*peragg).transno;
        let pergroupstate: AggStatePerGroup;

        pergroupstate = pergroup.offset(transno as isize);

        if DO_AGGSPLIT_SKIPFINAL((*aggstate).aggsplit) {
            finalize_partialaggregate(
                aggstate,
                peragg,
                pergroupstate,
                aggvalues.offset(aggno as isize),
                aggnulls.offset(aggno as isize),
            );
        } else {
            finalize_aggregate(
                aggstate,
                peragg,
                pergroupstate,
                aggvalues.offset(aggno as isize),
                aggnulls.offset(aggno as isize),
            );
        }
        aggno += 1;
    }
}

/*
 * Project the result of a group (whose aggs have already been calculated by
 * finalize_aggregates). Returns the result slot, or NULL if no row is
 * projected (suppressed by qual).
 */
unsafe fn project_aggregates(aggstate: *mut AggState) -> *mut TupleTableSlot {
    let econtext: *mut ExprContext = (*aggstate).ss.ps.ps_ExprContext;

    /*
     * Check the qual (HAVING clause); if the group does not match, ignore it.
     */
    if ExecQual((*aggstate).ss.ps.qual, econtext) {
        /*
         * Form and return projection tuple using the aggregate results and
         * the representative input tuple.
         */
        return ExecProject((*aggstate).ss.ps.ps_ProjInfo);
    } else {
        /* the int 1 is converted to the double nfiltered1 */
        InstrCountFiltered1(aggstate, 1.0);
    }

    null_mut()
}

/*
 * Find input-tuple columns that are needed, dividing them into
 * aggregated and unaggregated sets.
 */
unsafe fn find_cols(
    aggstate: *mut AggState,
    aggregated: *mut *mut Bitmapset,
    unaggregated: *mut *mut Bitmapset,
) {
    let agg: *mut Agg = (*aggstate).ss.ps.plan as *mut Agg;
    /* uninitialized in the C */
    let mut context: FindColsContext = FindColsContext {
        is_aggref: false,
        aggregated: null_mut(),
        unaggregated: null_mut(),
    };

    context.is_aggref = false;
    context.aggregated = null_mut();
    context.unaggregated = null_mut();

    /* Examine tlist and quals */
    let _ = find_cols_walker((*agg).plan.targetlist as *mut Node, &raw mut context);
    let _ = find_cols_walker((*agg).plan.qual as *mut Node, &raw mut context);

    /* In some cases, grouping columns will not appear in the tlist */
    let mut i: c_int = 0;
    while i < (*agg).numCols {
        context.unaggregated = bms_add_member(
            context.unaggregated,
            *(*agg).grpColIdx.offset(i as isize) as c_int,
        );
        i += 1;
    }

    *aggregated = context.aggregated;
    *unaggregated = context.unaggregated;
}

unsafe extern "C" fn find_cols_walker(node: *mut Node, context: *mut FindColsContext) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;

        /* setrefs.c should have set the varno to OUTER_VAR */
        Assert!((*var).varno == OUTER_VAR);
        Assert!((*var).varlevelsup == 0);
        if (*context).is_aggref {
            (*context).aggregated = bms_add_member((*context).aggregated, (*var).varattno as c_int);
        } else {
            (*context).unaggregated =
                bms_add_member((*context).unaggregated, (*var).varattno as c_int);
        }
        return false;
    }
    if IsA(node, T_Aggref) {
        Assert!(!(*context).is_aggref);
        (*context).is_aggref = true;
        expression_tree_walker(node, find_cols_walker, context);
        (*context).is_aggref = false;
        return false;
    }
    expression_tree_walker(node, find_cols_walker, context)
}

/*
 * (Re-)initialize the hash table(s) to empty.
 *
 * To implement hashed aggregation, we need a hashtable that stores a
 * representative tuple and an array of AggStatePerGroup structs for each
 * distinct set of GROUP BY column values.  We compute the hash key from the
 * GROUP BY columns.  The per-group data is allocated in initialize_hash_entry(),
 * for each entry.
 *
 * We have a separate hashtable and associated perhash data structure for each
 * grouping set for which we're doing hashing.
 *
 * The contents of the hash tables live in the aggstate's hash_tuplescxt
 * memory context (there is only one of these for all tables together, since
 * they are all reset at the same time).
 */
unsafe fn build_hash_tables(aggstate: *mut AggState) {
    let mut setno: c_int;

    setno = 0;
    while setno < (*aggstate).num_hashes {
        let perhash: AggStatePerHash = (*aggstate).perhash.offset(setno as isize);
        #[allow(unused_mut)]
        let mut nbuckets: f64;
        let memory: Size;

        if !(*perhash).hashtable.is_null() {
            ResetTupleHashTable((*perhash).hashtable);
            setno += 1;
            continue;
        }

        /* num_hashes > 0 here; the int is converted to size_t */
        memory = (*aggstate).hash_mem_limit / (*aggstate).num_hashes as Size;

        /* choose reasonable number of buckets per hashtable */
        nbuckets = hash_choose_num_buckets(
            (*aggstate).hashentrysize,
            (*(*perhash).aggnode).numGroups,
            memory,
        );

        #[cfg(USE_INJECTION_POINTS)]
        {
            if IS_INJECTION_POINT_ATTACHED(c"hash-aggregate-oversize-table".as_ptr()) {
                /* size_t division, converted to double */
                nbuckets = (memory / TupleHashEntrySize()) as f64;
                INJECTION_POINT_CACHED(c"hash-aggregate-oversize-table".as_ptr(), null_mut());
            }
        }

        build_hash_table(aggstate, setno, nbuckets);
        setno += 1;
    }

    (*aggstate).hash_ngroups_current = 0;
}

/*
 * Build a single hashtable for this grouping set.
 */
unsafe fn build_hash_table(aggstate: *mut AggState, setno: c_int, nbuckets: f64) {
    let perhash: AggStatePerHash = (*aggstate).perhash.offset(setno as isize);
    let metacxt: MemoryContext = (*aggstate).hash_metacxt;
    let tuplescxt: MemoryContext = (*aggstate).hash_tuplescxt;
    let tmpcxt: MemoryContext = (*(*aggstate).tmpcontext).ecxt_per_tuple_memory;
    let additionalsize: Size;

    Assert!((*aggstate).aggstrategy == AGG_HASHED || (*aggstate).aggstrategy == AGG_MIXED);

    /*
     * Used to make sure initial hash table allocation does not exceed
     * hash_mem. Note that the estimate does not include space for
     * pass-by-reference transition data values, nor for the representative
     * tuple of each group.
     */
    additionalsize = ((*aggstate).numtrans as Size).wrapping_mul(size_of::<AggStatePerGroupData>());

    (*perhash).hashtable = BuildTupleHashTable(
        &raw mut (*aggstate).ss.ps,
        (*(*perhash).hashslot).tts_tupleDescriptor,
        (*(*perhash).hashslot).tts_ops,
        (*perhash).numCols,
        (*perhash).hashGrpColIdxHash,
        (*perhash).eqfuncoids,
        (*perhash).hashfunctions,
        (*(*perhash).aggnode).grpCollations,
        nbuckets,
        additionalsize,
        metacxt,
        tuplescxt,
        tmpcxt,
        DO_AGGSPLIT_SKIPFINAL((*aggstate).aggsplit),
    );
}

/*
 * Compute columns that actually need to be stored in hashtable entries.  The
 * incoming tuples from the child plan node will contain grouping columns,
 * other columns referenced in our targetlist and qual, columns used to
 * compute the aggregate functions, and perhaps just junk columns we don't use
 * at all.  Only columns of the first two types need to be stored in the
 * hashtable, and getting rid of the others can make the table entries
 * significantly smaller.  The hashtable only contains the relevant columns,
 * and is packed/unpacked in lookup_hash_entries() / agg_retrieve_hash_table()
 * into the format of the normal input descriptor.
 *
 * Additional columns, in addition to the columns grouped by, come from two
 * sources: Firstly functionally dependent columns that we don't need to group
 * by themselves, and secondly ctids for row-marks.
 *
 * To eliminate duplicates, we build a bitmapset of the needed columns, and
 * then build an array of the columns included in the hashtable. We might
 * still have duplicates if the passed-in grpColIdx has them, which can happen
 * in edge cases from semijoins/distinct; these can't always be removed,
 * because it's not certain that the duplicate cols will be using the same
 * hash function.
 *
 * Note that the array is preserved over ExecReScanAgg, so we allocate it in
 * the per-query context (unlike the hash table itself).
 */
unsafe fn find_hash_columns(aggstate: *mut AggState) {
    let mut base_colnos: *mut Bitmapset = null_mut();
    let mut aggregated_colnos: *mut Bitmapset = null_mut();
    let scanDesc: TupleDesc = (*(*aggstate).ss.ss_ScanTupleSlot).tts_tupleDescriptor;
    let outerTlist: *mut List = (*(*outerPlanState(aggstate)).plan).targetlist;
    let numHashes: c_int = (*aggstate).num_hashes;
    let estate: *mut EState = (*aggstate).ss.ps.state;
    let mut j: c_int;

    /* Find Vars that will be needed in tlist and qual */
    find_cols(aggstate, &raw mut aggregated_colnos, &raw mut base_colnos);
    (*aggstate).colnos_needed = bms_union(base_colnos, aggregated_colnos);
    (*aggstate).max_colno_needed = 0;
    (*aggstate).all_cols_needed = true;

    let mut i: c_int = 0;
    while i < (*scanDesc).natts {
        let colno: c_int = i + 1;

        if bms_is_member(colno, (*aggstate).colnos_needed) {
            (*aggstate).max_colno_needed = colno;
        } else {
            (*aggstate).all_cols_needed = false;
        }
        i += 1;
    }

    j = 0;
    while j < numHashes {
        let perhash: AggStatePerHash = (*aggstate).perhash.offset(j as isize);
        let mut colnos: *mut Bitmapset = bms_copy(base_colnos);
        let grpColIdx: *mut AttrNumber = (*(*perhash).aggnode).grpColIdx;
        let mut hashTlist: *mut List = NIL;
        let hashDesc: TupleDesc;
        let maxCols: c_int;
        let mut i: c_int;

        (*perhash).largestGrpColIdx = 0;

        /*
         * If we're doing grouping sets, then some Vars might be referenced in
         * tlist/qual for the benefit of other grouping sets, but not needed
         * when hashing; i.e. prepare_projection_slot will null them out, so
         * there'd be no point storing them.  Use prepare_projection_slot's
         * logic to determine which.
         */
        if !(*(*aggstate).phases.offset(0)).grouped_cols.is_null() {
            let grouped_cols: *mut Bitmapset = *(*(*aggstate).phases.offset(0))
                .grouped_cols
                .offset(j as isize);
            let mut lc: *mut ListCell;

            foreach!(lc, (*aggstate).all_grouped_cols, {
                let attnum: c_int = *lfirst_int(lc);

                if !bms_is_member(attnum, grouped_cols) {
                    colnos = bms_del_member(colnos, attnum);
                }
            });
        }

        /*
         * Compute maximum number of input columns accounting for possible
         * duplications in the grpColIdx array, which can happen in some edge
         * cases where HashAggregate was generated as part of a semijoin or a
         * DISTINCT.
         */
        maxCols = bms_num_members(colnos).wrapping_add((*perhash).numCols);

        (*perhash).hashGrpColIdxInput =
            palloc((maxCols as Size).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
        (*perhash).hashGrpColIdxHash =
            palloc(((*perhash).numCols as Size).wrapping_mul(size_of::<AttrNumber>()))
                as *mut AttrNumber;

        /* Add all the grouping columns to colnos */
        i = 0;
        while i < (*perhash).numCols {
            colnos = bms_add_member(colnos, *grpColIdx.offset(i as isize) as c_int);
            i += 1;
        }

        /*
         * First build mapping for columns directly hashed. These are the
         * first, because they'll be accessed when computing hash values and
         * comparing tuples for exact matches. We also build simple mapping
         * for execGrouping, so it knows where to find the to-be-hashed /
         * compared columns in the input.
         */
        i = 0;
        while i < (*perhash).numCols {
            *(*perhash).hashGrpColIdxInput.offset(i as isize) = *grpColIdx.offset(i as isize);
            /* the int i + 1 is converted to AttrNumber */
            *(*perhash).hashGrpColIdxHash.offset(i as isize) = (i + 1) as AttrNumber;
            (*perhash).numhashGrpCols = (*perhash).numhashGrpCols.wrapping_add(1);
            /* delete already mapped columns */
            colnos = bms_del_member(colnos, *grpColIdx.offset(i as isize) as c_int);
            i += 1;
        }

        /* and add the remaining columns */
        i = -1;
        loop {
            i = bms_next_member(colnos, i);
            if i < 0 {
                break;
            }
            /* the int is converted to AttrNumber */
            *(*perhash)
                .hashGrpColIdxInput
                .offset((*perhash).numhashGrpCols as isize) = i as AttrNumber;
            (*perhash).numhashGrpCols = (*perhash).numhashGrpCols.wrapping_add(1);
        }

        /* and build a tuple descriptor for the hashtable */
        i = 0;
        while i < (*perhash).numhashGrpCols {
            let varNumber: c_int =
                (*(*perhash).hashGrpColIdxInput.offset(i as isize) as c_int).wrapping_sub(1);

            hashTlist = lappend(hashTlist, list_nth(outerTlist, varNumber));
            (*perhash).largestGrpColIdx =
                Max(varNumber.wrapping_add(1), (*perhash).largestGrpColIdx);
            i += 1;
        }

        hashDesc = ExecTypeFromTL(hashTlist);

        execTuplesHashPrepare(
            (*perhash).numCols,
            (*(*perhash).aggnode).grpOperators,
            &raw mut (*perhash).eqfuncoids,
            &raw mut (*perhash).hashfunctions,
        );
        (*perhash).hashslot = ExecAllocTableSlot(
            &raw mut (*estate).es_tupleTable,
            hashDesc,
            &raw const TTSOpsMinimalTuple,
            0,
        );

        list_free(hashTlist);
        bms_free(colnos);
        j += 1;
    }

    bms_free(base_colnos);
}

/*
 * Estimate per-hash-table-entry overhead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_agg_entry_size(
    numTrans: c_int,
    tupleWidth: Size,
    transitionSpace: Size,
) -> Size {
    let tupleChunkSize: Size;
    let pergroupChunkSize: Size;
    let transitionChunkSize: Size;
    let tupleSize: Size = MAXALIGN(SizeofMinimalTupleHeader).wrapping_add(tupleWidth);
    /* the int numTrans is converted to size_t */
    let pergroupSize: Size = (numTrans as Size).wrapping_mul(size_of::<AggStatePerGroupData>());

    /*
     * Entries use the Bump allocator, so the chunk sizes are the same as the
     * requested sizes.
     */
    tupleChunkSize = MAXALIGN(tupleSize);
    pergroupChunkSize = pergroupSize;

    /*
     * Transition values use AllocSet, which has a chunk header and also uses
     * power-of-two allocations.
     */
    if transitionSpace > 0 {
        transitionChunkSize = CHUNKHDRSZ.wrapping_add(pg_nextpower2_size_t(transitionSpace));
    } else {
        transitionChunkSize = 0;
    }

    TupleHashEntrySize()
        .wrapping_add(tupleChunkSize)
        .wrapping_add(pergroupChunkSize)
        .wrapping_add(transitionChunkSize)
}

/*
 * hashagg_recompile_expressions()
 *
 * Identifies the right phase, compiles the right expression given the
 * arguments, and then sets phase->evalfunc to that expression.
 *
 * Different versions of the compiled expression are needed depending on
 * whether hash aggregation has spilled or not, and whether it's reading from
 * the outer plan or a tape. Before spilling to disk, the expression reads
 * from the outer plan and does not need to perform a NULL check. After
 * HashAgg begins to spill, new groups will not be created in the hash table,
 * and the AggStatePerGroup array may be NULL; therefore we need to add a null
 * pointer check to the expression. Then, when reading spilled data from a
 * tape, we change the outer slot type to be a fixed minimal tuple slot.
 *
 * It would be wasteful to recompile every time, so cache the compiled
 * expressions in the AggStatePerPhase, and reuse when appropriate.
 */
unsafe fn hashagg_recompile_expressions(aggstate: *mut AggState, minslot: bool, nullcheck: bool) {
    let phase: AggStatePerPhase;
    let i: c_int = if minslot { 1 } else { 0 };
    let j: c_int = if nullcheck { 1 } else { 0 };
    /* &phase->evaltrans_cache[i][j]; i and j are 0 or 1 */
    let cache_ij: *mut *mut ExprState;

    Assert!((*aggstate).aggstrategy == AGG_HASHED || (*aggstate).aggstrategy == AGG_MIXED);

    if (*aggstate).aggstrategy == AGG_HASHED {
        phase = (*aggstate).phases.offset(0);
    } else {
        /* AGG_MIXED */
        phase = (*aggstate).phases.offset(1);
    }

    cache_ij = (&raw mut (*phase).evaltrans_cache)
        .cast::<[*mut ExprState; 2]>()
        .offset(i as isize)
        .cast::<*mut ExprState>()
        .offset(j as isize);

    if (*cache_ij).is_null() {
        let outerops: *const TupleTableSlotOps = (*aggstate).ss.ps.outerops;
        let outerfixed: bool = (*aggstate).ss.ps.outeropsfixed;
        let dohash: bool = true;
        let mut dosort: bool = false;

        /*
         * If minslot is true, that means we are processing a spilled batch
         * (inside agg_refill_hash_table()), and we must not advance the
         * sorted grouping sets.
         */
        if (*aggstate).aggstrategy == AGG_MIXED && !minslot {
            dosort = true;
        }

        /* temporarily change the outerops while compiling the expression */
        if minslot {
            (*aggstate).ss.ps.outerops = &raw const TTSOpsMinimalTuple;
            (*aggstate).ss.ps.outeropsfixed = true;
        }

        *cache_ij = ExecBuildAggTrans(aggstate, phase, dosort, dohash, nullcheck);

        /* change back */
        (*aggstate).ss.ps.outerops = outerops;
        (*aggstate).ss.ps.outeropsfixed = outerfixed;
    }

    (*phase).evaltrans = *cache_ij;
}

/*
 * Set limits that trigger spilling to avoid exceeding hash_mem. Consider the
 * number of partitions we expect to create (if we do spill).
 *
 * There are two limits: a memory limit, and also an ngroups limit. The
 * ngroups limit becomes important when we expect transition values to grow
 * substantially larger than the initial value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_agg_set_limits(
    hashentrysize: f64,
    input_groups: f64,
    used_bits: c_int,
    mem_limit: *mut Size,
    ngroups_limit: *mut uint64,
    num_partitions: *mut c_int,
) {
    let npartitions: c_int;
    let partition_mem: Size;
    let hash_mem_limit: Size = get_hash_memory_limit();

    /* if not expected to spill, use all of hash_mem */
    if input_groups * hashentrysize <= hash_mem_limit as f64 {
        if !num_partitions.is_null() {
            *num_partitions = 0;
        }
        *mem_limit = hash_mem_limit;
        /*
         * double to uint64.  Every caller passes a hashentrysize of at least
         * TupleHashEntrySize() (hash_agg_entry_size(), or the estimate of
         * hash_agg_update_metrics()), so the quotient is below 2^64; for the
         * out-of-range values no caller produces, `as` saturates, which is
         * what arm64's fcvtzu does.
         */
        *ngroups_limit = (hash_mem_limit as f64 / hashentrysize) as uint64;
        return;
    }

    /*
     * Calculate expected memory requirements for spilling, which is the size
     * of the buffers needed for all the tapes that need to be open at once.
     * Then, subtract that from the memory available for holding hash tables.
     */
    npartitions = hash_choose_num_partitions(input_groups, hashentrysize, used_bits, null_mut());
    if !num_partitions.is_null() {
        *num_partitions = npartitions;
    }

    /* computed in int, converted to size_t */
    partition_mem = HASHAGG_READ_BUFFER_SIZE
        .wrapping_add(HASHAGG_WRITE_BUFFER_SIZE.wrapping_mul(npartitions))
        as Size;

    /*
     * Don't set the limit below 3/4 of hash_mem. In that case, we are at the
     * minimum number of partitions, so we aren't going to dramatically exceed
     * work mem anyway.
     */
    if hash_mem_limit > (4 as Size).wrapping_mul(partition_mem) {
        *mem_limit = hash_mem_limit.wrapping_sub(partition_mem);
    } else {
        /* double to size_t: at most 3/4 of a size_t, in range */
        *mem_limit = (hash_mem_limit as f64 * 0.75) as Size;
    }

    if *mem_limit as f64 > hashentrysize {
        /* double to uint64: as above */
        *ngroups_limit = (*mem_limit as f64 / hashentrysize) as uint64;
    } else {
        *ngroups_limit = 1;
    }
}

/*
 * hash_agg_check_limits
 *
 * After adding a new group to the hash table, check whether we need to enter
 * spill mode. Allocations may happen without adding new groups (for instance,
 * if the transition state size grows), so this check is imperfect.
 */
unsafe fn hash_agg_check_limits(aggstate: *mut AggState) {
    let ngroups: uint64 = (*aggstate).hash_ngroups_current;
    let meta_mem: Size = MemoryContextMemAllocated((*aggstate).hash_metacxt, true);
    let entry_mem: Size = MemoryContextMemAllocated((*aggstate).hash_tuplescxt, true);
    let tval_mem: Size =
        MemoryContextMemAllocated((*(*aggstate).hashcontext).ecxt_per_tuple_memory, true);
    let total_mem: Size = meta_mem.wrapping_add(entry_mem).wrapping_add(tval_mem);
    let mut do_spill: bool = false;

    #[cfg(USE_INJECTION_POINTS)]
    {
        if ngroups >= 1000 {
            if IS_INJECTION_POINT_ATTACHED(c"hash-aggregate-spill-1000".as_ptr()) {
                do_spill = true;
                INJECTION_POINT_CACHED(c"hash-aggregate-spill-1000".as_ptr(), null_mut());
            }
        }
    }

    /*
     * Don't spill unless there's at least one group in the hash table so we
     * can be sure to make progress even in edge cases.
     */
    if (*aggstate).hash_ngroups_current > 0
        && (total_mem > (*aggstate).hash_mem_limit || ngroups > (*aggstate).hash_ngroups_limit)
    {
        do_spill = true;
    }

    if do_spill {
        hash_agg_enter_spill_mode(aggstate);
    }
}

/*
 * Enter "spill mode", meaning that no new groups are added to any of the hash
 * tables. Tuples that would create a new group are instead spilled, and
 * processed later.
 */
unsafe fn hash_agg_enter_spill_mode(aggstate: *mut AggState) {
    INJECTION_POINT(c"hash-aggregate-enter-spill-mode".as_ptr(), null_mut());
    (*aggstate).hash_spill_mode = true;
    hashagg_recompile_expressions(aggstate, (*aggstate).table_filled, true);

    if !(*aggstate).hash_ever_spilled {
        Assert!((*aggstate).hash_tapeset.is_null());
        Assert!((*aggstate).hash_spills.is_null());

        (*aggstate).hash_ever_spilled = true;

        (*aggstate).hash_tapeset = LogicalTapeSetCreate(true, null_mut(), -1);

        (*aggstate).hash_spills = palloc_array::<HashAggSpill>((*aggstate).num_hashes as Size)
            as *mut pg_sys::HashAggSpill;

        let mut setno: c_int = 0;
        while setno < (*aggstate).num_hashes {
            let perhash: AggStatePerHash = (*aggstate).perhash.offset(setno as isize);
            let spill: *mut HashAggSpill =
                ((*aggstate).hash_spills as *mut HashAggSpill).offset(setno as isize);

            hashagg_spill_init(
                spill,
                (*aggstate).hash_tapeset,
                0,
                (*(*perhash).aggnode).numGroups,
                (*aggstate).hashentrysize,
            );
            setno += 1;
        }
    }
}

/*
 * Update metrics after filling the hash table.
 *
 * If reading from the outer plan, from_tape should be false; if reading from
 * another tape, from_tape should be true.
 */
unsafe fn hash_agg_update_metrics(aggstate: *mut AggState, from_tape: bool, npartitions: c_int) {
    let meta_mem: Size;
    let entry_mem: Size;
    let hashkey_mem: Size;
    let mut buffer_mem: Size;
    let total_mem: Size;

    if (*aggstate).aggstrategy != AGG_MIXED && (*aggstate).aggstrategy != AGG_HASHED {
        return;
    }

    /* memory for the hash table itself */
    meta_mem = MemoryContextMemAllocated((*aggstate).hash_metacxt, true);

    /* memory for hash entries */
    entry_mem = MemoryContextMemAllocated((*aggstate).hash_tuplescxt, true);

    /* memory for byref transition states */
    hashkey_mem = MemoryContextMemAllocated((*(*aggstate).hashcontext).ecxt_per_tuple_memory, true);

    /* memory for read/write tape buffers, if spilled */
    /* computed in int, converted to size_t */
    buffer_mem = npartitions.wrapping_mul(HASHAGG_WRITE_BUFFER_SIZE) as Size;
    if from_tape {
        buffer_mem = buffer_mem.wrapping_add(HASHAGG_READ_BUFFER_SIZE as Size);
    }

    /* update peak mem */
    total_mem = meta_mem
        .wrapping_add(entry_mem)
        .wrapping_add(hashkey_mem)
        .wrapping_add(buffer_mem);
    if total_mem > (*aggstate).hash_mem_peak {
        (*aggstate).hash_mem_peak = total_mem;
    }

    /* update disk usage */
    if !(*aggstate).hash_tapeset.is_null() {
        /* computed in int64, converted to uint64 */
        let disk_used: uint64 = LogicalTapeSetBlocks((*aggstate).hash_tapeset)
            .wrapping_mul((BLCKSZ / 1024) as int64) as uint64;

        if (*aggstate).hash_disk_used < disk_used {
            (*aggstate).hash_disk_used = disk_used;
        }
    }

    /* update hashentrysize estimate based on contents */
    if (*aggstate).hash_ngroups_current > 0 {
        (*aggstate).hashentrysize = TupleHashEntrySize() as f64
            + (hashkey_mem as f64 / (*aggstate).hash_ngroups_current as f64);
    }
}

/*
 * Create memory contexts used for hash aggregation.
 */
unsafe fn hash_create_memory(aggstate: *mut AggState) {
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut maxBlockSize: Size = ALLOCSET_DEFAULT_MAXSIZE as Size;

    /*
     * The hashcontext's per-tuple memory will be used for byref transition
     * values and returned by AggCheckCallContext().
     */
    (*aggstate).hashcontext = CreateWorkExprContext((*aggstate).ss.ps.state);

    /*
     * The meta context will be used for the bucket array of
     * TupleHashEntryData (or arrays, in the case of grouping sets). As the
     * hash table grows, the bucket array will double in size and the old one
     * will be freed, so an AllocSet is appropriate. For large bucket arrays,
     * the large allocation path will be used, so it's not worth worrying
     * about wasting space due to power-of-two allocations.
     */
    (*aggstate).hash_metacxt = AllocSetContextCreate(
        (*(*aggstate).ss.ps.state).es_query_cxt,
        c"HashAgg meta context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * The hash entries themselves, which include the grouping key
     * (firstTuple) and pergroup data, are stored in the table context. The
     * bump allocator can be used because the entries are not freed until the
     * entire hash table is reset. The bump allocator is faster for
     * allocations and avoids wasting space on the chunk header or
     * power-of-two allocations.
     *
     * Like CreateWorkExprContext(), use smaller sizings for smaller work_mem,
     * to avoid large jumps in memory usage.
     */

    /*
     * Like CreateWorkExprContext(), use smaller sizings for smaller work_mem,
     * to avoid large jumps in memory usage.
     */
    /* the int work_mem is converted to size_t */
    maxBlockSize = pg_prevpower2_size_t((work_mem as Size).wrapping_mul(1024 as Size) / 16);

    /* But no bigger than ALLOCSET_DEFAULT_MAXSIZE */
    maxBlockSize = Min(maxBlockSize, ALLOCSET_DEFAULT_MAXSIZE as Size);

    /* and no smaller than ALLOCSET_DEFAULT_INITSIZE */
    maxBlockSize = Max(maxBlockSize, ALLOCSET_DEFAULT_INITSIZE as Size);

    (*aggstate).hash_tuplescxt = BumpContextCreate(
        (*(*aggstate).ss.ps.state).es_query_cxt,
        c"HashAgg hashed tuples".as_ptr(),
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        maxBlockSize,
    );
}

/*
 * Choose a reasonable number of buckets for the initial hash table size.
 */
unsafe fn hash_choose_num_buckets(hashentrysize: f64, ngroups: f64, memory: Size) -> f64 {
    let mut max_nbuckets: f64;
    let mut nbuckets: f64 = ngroups;

    max_nbuckets = memory as f64 / hashentrysize;

    /*
     * Underestimating is better than overestimating. Too many buckets crowd
     * out space for group keys and transition state values.
     */
    /* the int 2 is converted to double */
    max_nbuckets /= 2.0;

    if nbuckets > max_nbuckets {
        nbuckets = max_nbuckets;
    }

    /*
     * BuildTupleHashTable will clamp any obviously-insane result, so we don't
     * need to be too careful here.
     */
    nbuckets
}

/*
 * Determine the number of partitions to create when spilling, which will
 * always be a power of two. If log2_npartitions is non-NULL, set
 * *log2_npartitions to the log2() of the number of partitions.
 */
unsafe fn hash_choose_num_partitions(
    input_groups: f64,
    hashentrysize: f64,
    used_bits: c_int,
    log2_npartitions: *mut c_int,
) -> c_int {
    let hash_mem_limit: Size = get_hash_memory_limit();
    let partition_limit: f64;
    let mem_wanted: f64;
    let mut dpartitions: f64;
    let mut npartitions: c_int;
    let mut partition_bits: c_int;

    /*
     * Avoid creating so many partitions that the memory requirements of the
     * open partition files are greater than 1/4 of hash_mem.
     */
    partition_limit = (hash_mem_limit as f64 * 0.25 - HASHAGG_READ_BUFFER_SIZE as f64)
        / HASHAGG_WRITE_BUFFER_SIZE as f64;

    mem_wanted = HASHAGG_PARTITION_FACTOR * input_groups * hashentrysize;

    /* make enough partitions so that each one is likely to fit in memory */
    /* the int 1 is converted to double */
    dpartitions = 1.0 + (mem_wanted / hash_mem_limit as f64);

    if dpartitions > partition_limit {
        dpartitions = partition_limit;
    }

    if dpartitions < HASHAGG_MIN_PARTITIONS as f64 {
        dpartitions = HASHAGG_MIN_PARTITIONS as f64;
    }
    if dpartitions > HASHAGG_MAX_PARTITIONS as f64 {
        dpartitions = HASHAGG_MAX_PARTITIONS as f64;
    }

    /* HASHAGG_MAX_PARTITIONS limit makes this safe */
    /* the two clamps above keep dpartitions within 4..1024 */
    npartitions = dpartitions as c_int;

    /* ceil(log2(npartitions)) */
    /* int to uint32 and back; the result is at most 10 */
    partition_bits = pg_ceil_log2_32(npartitions as uint32) as c_int;

    /* make sure that we don't exhaust the hash bits */
    if partition_bits.wrapping_add(used_bits) >= 32 {
        partition_bits = 32_i32.wrapping_sub(used_bits);
    }

    if !log2_npartitions.is_null() {
        *log2_npartitions = partition_bits;
    }

    /* number of partitions will be a power of two */
    /* partition_bits is 0..10 for the used_bits (0..32) every caller passes */
    npartitions = 1 << partition_bits;

    npartitions
}

/*
 * Initialize a freshly-created TupleHashEntry.
 */
unsafe fn initialize_hash_entry(
    aggstate: *mut AggState,
    hashtable: TupleHashTable,
    entry: TupleHashEntry,
) {
    let pergroup: AggStatePerGroup;
    let mut transno: c_int;

    (*aggstate).hash_ngroups_current = (*aggstate).hash_ngroups_current.wrapping_add(1);
    hash_agg_check_limits(aggstate);

    /* no need to allocate or initialize per-group state */
    if (*aggstate).numtrans == 0 {
        return;
    }

    pergroup = TupleHashEntryGetAdditional(hashtable, entry) as AggStatePerGroup;

    /*
     * Initialize aggregates for new tuple group, lookup_hash_entries()
     * already has selected the relevant grouping set.
     */
    transno = 0;
    while transno < (*aggstate).numtrans {
        let pertrans: AggStatePerTrans = (*aggstate).pertrans.offset(transno as isize);
        let pergroupstate: AggStatePerGroup = pergroup.offset(transno as isize);

        initialize_aggregate(aggstate, pertrans, pergroupstate);
        transno += 1;
    }
}

/*
 * Look up hash entries for the current tuple in all hashed grouping sets.
 *
 * Some entries may be left NULL if we are in "spill mode". The same tuple
 * will belong to different groups for each grouping set, so may match a group
 * already in memory for one set and match a group not in memory for another
 * set. When in "spill mode", the tuple will be spilled for each grouping set
 * where it doesn't match a group in memory.
 *
 * NB: It's possible to spill the same tuple for several different grouping
 * sets. This may seem wasteful, but it's actually a trade-off: if we spill
 * the tuple multiple times for multiple grouping sets, it can be partitioned
 * for each grouping set, making the refilling of the hash table very
 * efficient.
 */
unsafe fn lookup_hash_entries(aggstate: *mut AggState) {
    let pergroup: *mut AggStatePerGroup = (*aggstate).hash_pergroup;
    let outerslot: *mut TupleTableSlot = (*(*aggstate).tmpcontext).ecxt_outertuple;
    let mut setno: c_int;

    setno = 0;
    while setno < (*aggstate).num_hashes {
        let perhash: AggStatePerHash = (*aggstate).perhash.offset(setno as isize);
        let hashtable: TupleHashTable = (*perhash).hashtable;
        let hashslot: *mut TupleTableSlot = (*perhash).hashslot;
        let entry: TupleHashEntry;
        /* uninitialized in the C; set by LookupTupleHashEntry */
        let mut hash: uint32 = 0;
        let mut isnew: bool = false;
        let p_isnew: *mut bool;

        /* if hash table already spilled, don't create new entries */
        p_isnew = if (*aggstate).hash_spill_mode {
            null_mut()
        } else {
            &raw mut isnew
        };

        select_current_set(aggstate, setno, true);
        prepare_hash_slot(perhash, outerslot, hashslot);

        entry = LookupTupleHashEntry(hashtable, hashslot, p_isnew, &raw mut hash);

        if !entry.is_null() {
            if isnew {
                initialize_hash_entry(aggstate, hashtable, entry);
            }
            *pergroup.offset(setno as isize) =
                TupleHashEntryGetAdditional(hashtable, entry) as AggStatePerGroup;
        } else {
            let spill: *mut HashAggSpill =
                ((*aggstate).hash_spills as *mut HashAggSpill).offset(setno as isize);
            let slot: *mut TupleTableSlot = (*(*aggstate).tmpcontext).ecxt_outertuple;

            if (*spill).partitions.is_null() {
                hashagg_spill_init(
                    spill,
                    (*aggstate).hash_tapeset,
                    0,
                    (*(*perhash).aggnode).numGroups,
                    (*aggstate).hashentrysize,
                );
            }

            hashagg_spill_tuple(aggstate, spill, slot, hash);
            *pergroup.offset(setno as isize) = null_mut();
        }
        setno += 1;
    }
}

/*
 * ExecAgg -
 *
 *	  ExecAgg receives tuples from its outer subplan and aggregates over
 *	  the appropriate attribute for each aggregate function use (Aggref
 *	  node) appearing in the targetlist or qual of the node.  The number
 *	  of tuples to aggregate over depends on whether grouped or plain
 *	  aggregation is selected.  In grouped aggregation, we produce a result
 *	  row for each group; in plain aggregation there's a single result row
 *	  for the whole query.  In either case, the value of each aggregate is
 *	  stored in the expression context to be used when ExecProject evaluates
 *	  the result tuple.
 */
unsafe extern "C" fn ExecAgg(pstate: *mut PlanState) -> *mut TupleTableSlot {
    let node: *mut AggState = castNode::<AggState, PlanState>(T_AggState, pstate);
    let mut result: *mut TupleTableSlot = null_mut();

    CHECK_FOR_INTERRUPTS();

    if !(*node).agg_done {
        /* Dispatch based on strategy */
        match (*(*node).phase).aggstrategy {
            AGG_HASHED => {
                if !(*node).table_filled {
                    agg_fill_hash_table(node);
                }
                /* pg_fallthrough: the AGG_MIXED case's code, duplicated */
                result = agg_retrieve_hash_table(node);
            }
            AGG_MIXED => {
                result = agg_retrieve_hash_table(node);
            }
            AGG_PLAIN | AGG_SORTED => {
                result = agg_retrieve_direct(node);
            }
            _ => {}
        }

        if !TupIsNull(result) {
            return result;
        }
    }

    null_mut()
}

/*
 * ExecAgg for non-hashed case
 */
unsafe fn agg_retrieve_direct(aggstate: *mut AggState) -> *mut TupleTableSlot {
    let mut node: *mut Agg = (*(*aggstate).phase).aggnode;
    let econtext: *mut ExprContext;
    let tmpcontext: *mut ExprContext;
    let peragg: AggStatePerAgg;
    let pergroups: *mut AggStatePerGroup;
    let mut outerslot: *mut TupleTableSlot;
    let firstSlot: *mut TupleTableSlot;
    let mut result: *mut TupleTableSlot;
    let hasGroupingSets: bool = (*(*aggstate).phase).numsets > 0;
    let mut numGroupingSets: c_int = Max((*(*aggstate).phase).numsets, 1);
    let mut currentSet: c_int;
    let mut nextSetSize: c_int;
    let mut numReset: c_int;
    let mut i: c_int;

    /*
     * get state info from node
     *
     * econtext is the per-output-tuple expression context
     *
     * tmpcontext is the per-input-tuple expression context
     */
    econtext = (*aggstate).ss.ps.ps_ExprContext;
    tmpcontext = (*aggstate).tmpcontext;

    peragg = (*aggstate).peragg;
    pergroups = (*aggstate).pergroups;
    firstSlot = (*aggstate).ss.ss_ScanTupleSlot;

    /*
     * We loop retrieving groups until we find one matching
     * aggstate->ss.ps.qual
     *
     * For grouping sets, we have the invariant that aggstate->projected_set
     * is either -1 (initial call) or the index (starting from 0) in
     * gset_lengths for the group we just completed (either by projecting a
     * row or by discarding it in the qual).
     */
    while !(*aggstate).agg_done {
        /*
         * Clear the per-output-tuple context for each group, as well as
         * aggcontext (which contains any pass-by-ref transvalues of the old
         * group).  Some aggregate functions store working state in child
         * contexts; those now get reset automatically without us needing to
         * do anything special.
         *
         * We use ReScanExprContext not just ResetExprContext because we want
         * any registered shutdown callbacks to be called.  That allows
         * aggregate functions to ensure they've cleaned up any non-memory
         * resources.
         */
        ReScanExprContext(econtext);

        /*
         * Determine how many grouping sets need to be reset at this boundary.
         */
        if (*aggstate).projected_set >= 0 && (*aggstate).projected_set < numGroupingSets {
            /* projected_set < numGroupingSets: no overflow */
            numReset = (*aggstate).projected_set + 1;
        } else {
            numReset = numGroupingSets;
        }

        /*
         * numReset can change on a phase boundary, but that's OK; we want to
         * reset the contexts used in _this_ phase, and later, after possibly
         * changing phase, initialize the right number of aggregates for the
         * _new_ phase.
         */

        i = 0;
        while i < numReset {
            ReScanExprContext(*(*aggstate).aggcontexts.offset(i as isize));
            i += 1;
        }

        /*
         * Check if input is complete and there are no more groups to project
         * in this phase; move to next phase or mark as done.
         */
        if (*aggstate).input_done && (*aggstate).projected_set >= numGroupingSets.wrapping_sub(1) {
            if (*aggstate).current_phase < (*aggstate).numphases.wrapping_sub(1) {
                initialize_phase(aggstate, (*aggstate).current_phase.wrapping_add(1));
                (*aggstate).input_done = false;
                (*aggstate).projected_set = -1;
                numGroupingSets = Max((*(*aggstate).phase).numsets, 1);
                node = (*(*aggstate).phase).aggnode;
                numReset = numGroupingSets;
            } else if (*aggstate).aggstrategy == AGG_MIXED {
                /*
                 * Mixed mode; we've output all the grouped stuff and have
                 * full hashtables, so switch to outputting those.
                 */
                initialize_phase(aggstate, 0);
                (*aggstate).table_filled = true;
                ResetTupleHashIterator(
                    (*(*aggstate).perhash.offset(0)).hashtable,
                    &raw mut (*(*aggstate).perhash.offset(0)).hashiter,
                );
                select_current_set(aggstate, 0, true);
                return agg_retrieve_hash_table(aggstate);
            } else {
                (*aggstate).agg_done = true;
                break;
            }
        }

        /*
         * Get the number of columns in the next grouping set after the last
         * projected one (if any). This is the number of columns to compare to
         * see if we reached the boundary of that set too.
         */
        if (*aggstate).projected_set >= 0
            && (*aggstate).projected_set < numGroupingSets.wrapping_sub(1)
        {
            /* projected_set + 1 < numGroupingSets: an index into gset_lengths */
            nextSetSize = *(*(*aggstate).phase)
                .gset_lengths
                .offset(((*aggstate).projected_set + 1) as isize);
        } else {
            nextSetSize = 0;
        }

        /*----------
         * If a subgroup for the current grouping set is present, project it.
         *
         * We have a new group if:
         *	- we're out of input but haven't projected all grouping sets
         *	  (checked above)
         * OR
         *	  - we already projected a row that wasn't from the last grouping
         *		set
         *	  AND
         *	  - the next grouping set has at least one grouping column (since
         *		empty grouping sets project only once input is exhausted)
         *	  AND
         *	  - the previous and pending rows differ on the grouping columns
         *		of the next grouping set
         *----------
         */
        (*tmpcontext).ecxt_innertuple = (*econtext).ecxt_outertuple;
        if (*aggstate).input_done
            || ((*node).aggstrategy != AGG_PLAIN
                && (*aggstate).projected_set != -1
                && (*aggstate).projected_set < numGroupingSets.wrapping_sub(1)
                && nextSetSize > 0
                && !ExecQualAndReset(
                    /* nextSetSize > 0 here: an index into eqfunctions */
                    *(*(*aggstate).phase)
                        .eqfunctions
                        .offset((nextSetSize - 1) as isize),
                    tmpcontext,
                ))
        {
            (*aggstate).projected_set = (*aggstate).projected_set.wrapping_add(1);

            Assert!((*aggstate).projected_set < numGroupingSets);
            Assert!(nextSetSize > 0 || (*aggstate).input_done);
        } else {
            /*
             * We no longer care what group we just projected, the next
             * projection will always be the first (or only) grouping set
             * (unless the input proves to be empty).
             */
            (*aggstate).projected_set = 0;

            /*
             * If we don't already have the first tuple of the new group,
             * fetch it from the outer plan.
             */
            if (*aggstate).grp_firstTuple.is_null() {
                outerslot = fetch_input_tuple(aggstate);
                if !TupIsNull(outerslot) {
                    /*
                     * Make a copy of the first input tuple; we will use this
                     * for comparisons (in group mode) and for projection.
                     */
                    (*aggstate).grp_firstTuple = ExecCopySlotHeapTuple(outerslot);
                } else {
                    /* outer plan produced no tuples at all */
                    if hasGroupingSets {
                        /*
                         * If there was no input at all, we need to project
                         * rows only if there are grouping sets of size 0.
                         * Note that this implies that there can't be any
                         * references to ungrouped Vars, which would otherwise
                         * cause issues with the empty output slot.
                         *
                         * XXX: This is no longer true, we currently deal with
                         * this in finalize_aggregates().
                         */
                        (*aggstate).input_done = true;

                        while *(*(*aggstate).phase)
                            .gset_lengths
                            .offset((*aggstate).projected_set as isize)
                            > 0
                        {
                            (*aggstate).projected_set = (*aggstate).projected_set.wrapping_add(1);
                            if (*aggstate).projected_set >= numGroupingSets {
                                /*
                                 * We can't set agg_done here because we might
                                 * have more phases to do, even though the
                                 * input is empty. So we need to restart the
                                 * whole outer loop.
                                 */
                                break;
                            }
                        }

                        if (*aggstate).projected_set >= numGroupingSets {
                            continue;
                        }
                    } else {
                        (*aggstate).agg_done = true;
                        /* If we are grouping, we should produce no tuples too */
                        if (*node).aggstrategy != AGG_PLAIN {
                            return null_mut();
                        }
                    }
                }
            }

            /*
             * Initialize working state for a new input tuple group.
             */
            initialize_aggregates(aggstate, pergroups, numReset);

            if !(*aggstate).grp_firstTuple.is_null() {
                /*
                 * Store the copied first input tuple in the tuple table slot
                 * reserved for it.  The tuple will be deleted when it is
                 * cleared from the slot.
                 */
                ExecForceStoreHeapTuple((*aggstate).grp_firstTuple, firstSlot, true);
                (*aggstate).grp_firstTuple = null_mut(); /* don't keep two pointers */

                /* set up for first advance_aggregates call */
                (*tmpcontext).ecxt_outertuple = firstSlot;

                /*
                 * Process each outer-plan tuple, and then fetch the next one,
                 * until we exhaust the outer plan or cross a group boundary.
                 */
                loop {
                    /*
                     * During phase 1 only of a mixed agg, we need to update
                     * hashtables as well in advance_aggregates.
                     */
                    if (*aggstate).aggstrategy == AGG_MIXED && (*aggstate).current_phase == 1 {
                        lookup_hash_entries(aggstate);
                    }

                    /* Advance the aggregates (or combine functions) */
                    advance_aggregates(aggstate);

                    /* Reset per-input-tuple context after each tuple */
                    ResetExprContext(tmpcontext);

                    outerslot = fetch_input_tuple(aggstate);
                    if TupIsNull(outerslot) {
                        /* no more outer-plan tuples available */

                        /* if we built hash tables, finalize any spills */
                        if (*aggstate).aggstrategy == AGG_MIXED && (*aggstate).current_phase == 1 {
                            hashagg_finish_initial_spills(aggstate);
                        }

                        if hasGroupingSets {
                            (*aggstate).input_done = true;
                            break;
                        } else {
                            (*aggstate).agg_done = true;
                            break;
                        }
                    }
                    /* set up for next advance_aggregates call */
                    (*tmpcontext).ecxt_outertuple = outerslot;

                    /*
                     * If we are grouping, check whether we've crossed a group
                     * boundary.
                     */
                    if (*node).aggstrategy != AGG_PLAIN && (*node).numCols > 0 {
                        (*tmpcontext).ecxt_innertuple = firstSlot;
                        if !ExecQual(
                            /* numCols > 0 here: an index into eqfunctions */
                            *(*(*aggstate).phase)
                                .eqfunctions
                                .offset(((*node).numCols - 1) as isize),
                            tmpcontext,
                        ) {
                            (*aggstate).grp_firstTuple = ExecCopySlotHeapTuple(outerslot);
                            break;
                        }
                    }
                }
            }

            /*
             * Use the representative input tuple for any references to
             * non-aggregated input columns in aggregate direct args, the node
             * qual, and the tlist.  (If we are not grouping, and there are no
             * input rows at all, we will come here with an empty firstSlot
             * ... but if not grouping, there can't be any references to
             * non-aggregated input columns, so no problem.)
             */
            (*econtext).ecxt_outertuple = firstSlot;
        }

        Assert!((*aggstate).projected_set >= 0);

        currentSet = (*aggstate).projected_set;

        prepare_projection_slot(aggstate, (*econtext).ecxt_outertuple, currentSet);

        select_current_set(aggstate, currentSet, false);

        finalize_aggregates(aggstate, peragg, *pergroups.offset(currentSet as isize));

        /*
         * If there's no row to project right now, we must continue rather
         * than returning a null since there might be more groups.
         */
        result = project_aggregates(aggstate);
        if !result.is_null() {
            return result;
        }
    }

    /* No more groups */
    null_mut()
}

/*
 * ExecAgg for hashed case: read input and build hash table
 */
unsafe fn agg_fill_hash_table(aggstate: *mut AggState) {
    let mut outerslot: *mut TupleTableSlot;
    let tmpcontext: *mut ExprContext = (*aggstate).tmpcontext;

    /*
     * Process each outer-plan tuple, and then fetch the next one, until we
     * exhaust the outer plan.
     */
    loop {
        outerslot = fetch_input_tuple(aggstate);
        if TupIsNull(outerslot) {
            break;
        }

        /* set up for lookup_hash_entries and advance_aggregates */
        (*tmpcontext).ecxt_outertuple = outerslot;

        /* Find or build hashtable entries */
        lookup_hash_entries(aggstate);

        /* Advance the aggregates (or combine functions) */
        advance_aggregates(aggstate);

        /*
         * Reset per-input-tuple context after each tuple, but note that the
         * hash lookups do this too
         */
        ResetExprContext((*aggstate).tmpcontext);
    }

    /* finalize spills, if any */
    hashagg_finish_initial_spills(aggstate);

    (*aggstate).table_filled = true;
    /* Initialize to walk the first hash table */
    select_current_set(aggstate, 0, true);
    ResetTupleHashIterator(
        (*(*aggstate).perhash.offset(0)).hashtable,
        &raw mut (*(*aggstate).perhash.offset(0)).hashiter,
    );
}

/*
 * If any data was spilled during hash aggregation, reset the hash table and
 * reprocess one batch of spilled data. After reprocessing a batch, the hash
 * table will again contain data, ready to be consumed by
 * agg_retrieve_hash_table_in_memory().
 *
 * Should only be called after all in memory hash table entries have been
 * finalized and emitted.
 *
 * Return false when input is exhausted and there's no more work to be done;
 * otherwise return true.
 */
unsafe fn agg_refill_hash_table(aggstate: *mut AggState) -> bool {
    let batch: *mut HashAggBatch;
    let perhash: AggStatePerHash;
    /* filled in by hashagg_spill_init() before any use */
    let mut spill: MaybeUninit<HashAggSpill> = MaybeUninit::uninit();
    let tapeset: *mut LogicalTapeSet = (*aggstate).hash_tapeset;
    let mut spill_initialized: bool = false;

    if (*aggstate).hash_batches.is_null() {
        return false;
    }

    /* hash_batches is a stack, with the top item at the end of the list */
    batch = *llast((*aggstate).hash_batches) as *mut HashAggBatch;
    (*aggstate).hash_batches = list_delete_last((*aggstate).hash_batches);

    hash_agg_set_limits(
        (*aggstate).hashentrysize,
        (*batch).input_card,
        (*batch).used_bits,
        &raw mut (*aggstate).hash_mem_limit,
        &raw mut (*aggstate).hash_ngroups_limit,
        null_mut(),
    );

    /*
     * Each batch only processes one grouping set; set the rest to NULL so
     * that advance_aggregates() knows to ignore them. We don't touch
     * pergroups for sorted grouping sets here, because they will be needed if
     * we rescan later. The expressions for sorted grouping sets will not be
     * evaluated after we recompile anyway.
     */
    MemSet(
        (*aggstate).hash_pergroup,
        0,
        size_of::<AggStatePerGroup>().wrapping_mul((*aggstate).num_hashes as Size),
    );

    /* free memory and reset hash tables */
    ReScanExprContext((*aggstate).hashcontext);
    let mut setno: c_int = 0;
    while setno < (*aggstate).num_hashes {
        ResetTupleHashTable((*(*aggstate).perhash.offset(setno as isize)).hashtable);
        setno += 1;
    }

    (*aggstate).hash_ngroups_current = 0;

    /*
     * In AGG_MIXED mode, hash aggregation happens in phase 1 and the output
     * happens in phase 0. So, we switch to phase 1 when processing a batch,
     * and back to phase 0 after the batch is done.
     */
    Assert!((*aggstate).current_phase == 0);
    if (*(*aggstate).phase).aggstrategy == AGG_MIXED {
        (*aggstate).current_phase = 1;
        (*aggstate).phase = (*aggstate)
            .phases
            .offset((*aggstate).current_phase as isize);
    }

    select_current_set(aggstate, (*batch).setno, true);

    perhash = (*aggstate).perhash.offset((*aggstate).current_set as isize);

    /*
     * Spilled tuples are always read back as MinimalTuples, which may be
     * different from the outer plan, so recompile the aggregate expressions.
     *
     * We still need the NULL check, because we are only processing one
     * grouping set at a time and the rest will be NULL.
     */
    hashagg_recompile_expressions(aggstate, true, true);

    INJECTION_POINT(c"hash-aggregate-process-batch".as_ptr(), null_mut());
    loop {
        let spillslot: *mut TupleTableSlot = (*aggstate).hash_spill_rslot;
        let hashslot: *mut TupleTableSlot = (*perhash).hashslot;
        let hashtable: TupleHashTable = (*perhash).hashtable;
        let entry: TupleHashEntry;
        let tuple: MinimalTuple;
        /* uninitialized in the C; set by hashagg_batch_read */
        let mut hash: uint32 = 0;
        let mut isnew: bool = false;
        let p_isnew: *mut bool = if (*aggstate).hash_spill_mode {
            null_mut()
        } else {
            &raw mut isnew
        };

        CHECK_FOR_INTERRUPTS();

        tuple = hashagg_batch_read(batch, &raw mut hash);
        if tuple.is_null() {
            break;
        }

        ExecStoreMinimalTuple(tuple, spillslot, true);
        (*(*aggstate).tmpcontext).ecxt_outertuple = spillslot;

        prepare_hash_slot(perhash, (*(*aggstate).tmpcontext).ecxt_outertuple, hashslot);
        entry = LookupTupleHashEntryHash(hashtable, hashslot, p_isnew, hash);

        if !entry.is_null() {
            if isnew {
                initialize_hash_entry(aggstate, hashtable, entry);
            }
            *(*aggstate).hash_pergroup.offset((*batch).setno as isize) =
                TupleHashEntryGetAdditional(hashtable, entry) as AggStatePerGroup;
            advance_aggregates(aggstate);
        } else {
            if !spill_initialized {
                /*
                 * Avoid initializing the spill until we actually need it so
                 * that we don't assign tapes that will never be used.
                 */
                spill_initialized = true;
                hashagg_spill_init(
                    spill.as_mut_ptr(),
                    tapeset,
                    (*batch).used_bits,
                    (*batch).input_card,
                    (*aggstate).hashentrysize,
                );
            }
            /* no memory for a new group, spill */
            hashagg_spill_tuple(aggstate, spill.as_mut_ptr(), spillslot, hash);

            *(*aggstate).hash_pergroup.offset((*batch).setno as isize) = null_mut();
        }

        /*
         * Reset per-input-tuple context after each tuple, but note that the
         * hash lookups do this too
         */
        ResetExprContext((*aggstate).tmpcontext);
    }

    LogicalTapeClose((*batch).input_tape);

    /* change back to phase 0 */
    (*aggstate).current_phase = 0;
    (*aggstate).phase = (*aggstate)
        .phases
        .offset((*aggstate).current_phase as isize);

    if spill_initialized {
        hashagg_spill_finish(aggstate, spill.as_mut_ptr(), (*batch).setno);
        hash_agg_update_metrics(aggstate, true, (*spill.as_mut_ptr()).npartitions);
    } else {
        hash_agg_update_metrics(aggstate, true, 0);
    }

    (*aggstate).hash_spill_mode = false;

    /* prepare to walk the first hash table */
    select_current_set(aggstate, (*batch).setno, true);
    ResetTupleHashIterator(
        (*(*aggstate).perhash.offset((*batch).setno as isize)).hashtable,
        &raw mut (*(*aggstate).perhash.offset((*batch).setno as isize)).hashiter,
    );

    pfree(batch as *mut c_void);

    true
}

/*
 * ExecAgg for hashed case: retrieving groups from hash table
 *
 * After exhausting in-memory tuples, also try refilling the hash table using
 * previously-spilled tuples. Only returns NULL after all in-memory and
 * spilled tuples are exhausted.
 */
unsafe fn agg_retrieve_hash_table(aggstate: *mut AggState) -> *mut TupleTableSlot {
    let mut result: *mut TupleTableSlot = null_mut();

    while result.is_null() {
        result = agg_retrieve_hash_table_in_memory(aggstate);
        if result.is_null() {
            if !agg_refill_hash_table(aggstate) {
                (*aggstate).agg_done = true;
                break;
            }
        }
    }

    result
}

/*
 * Retrieve the groups from the in-memory hash tables without considering any
 * spilled tuples.
 */
unsafe fn agg_retrieve_hash_table_in_memory(aggstate: *mut AggState) -> *mut TupleTableSlot {
    let econtext: *mut ExprContext;
    let peragg: AggStatePerAgg;
    let mut pergroup: AggStatePerGroup;
    let mut entry: TupleHashEntry;
    let firstSlot: *mut TupleTableSlot;
    let mut result: *mut TupleTableSlot;
    let mut perhash: AggStatePerHash;

    /*
     * get state info from node.
     *
     * econtext is the per-output-tuple expression context.
     */
    econtext = (*aggstate).ss.ps.ps_ExprContext;
    peragg = (*aggstate).peragg;
    firstSlot = (*aggstate).ss.ss_ScanTupleSlot;

    /*
     * Note that perhash (and therefore anything accessed through it) can
     * change inside the loop, as we change between grouping sets.
     */
    perhash = (*aggstate).perhash.offset((*aggstate).current_set as isize);

    /*
     * We loop retrieving groups until we find one satisfying
     * aggstate->ss.ps.qual
     */
    loop {
        let hashslot: *mut TupleTableSlot = (*perhash).hashslot;
        let hashtable: TupleHashTable = (*perhash).hashtable;
        let mut i: c_int;

        CHECK_FOR_INTERRUPTS();

        /*
         * Find the next entry in the hash table
         */
        entry = ScanTupleHashTable(hashtable, &raw mut (*perhash).hashiter);
        if entry.is_null() {
            let nextset: c_int = (*aggstate).current_set.wrapping_add(1);

            if nextset < (*aggstate).num_hashes {
                /*
                 * Switch to next grouping set, reinitialize, and restart the
                 * loop.
                 */
                select_current_set(aggstate, nextset, true);

                perhash = (*aggstate).perhash.offset((*aggstate).current_set as isize);

                ResetTupleHashIterator((*perhash).hashtable, &raw mut (*perhash).hashiter);

                continue;
            } else {
                return null_mut();
            }
        }

        /*
         * Clear the per-output-tuple context for each group
         *
         * We intentionally don't use ReScanExprContext here; if any aggs have
         * registered shutdown callbacks, they mustn't be called yet, since we
         * might not be done with that agg.
         */
        ResetExprContext(econtext);

        /*
         * Transform representative tuple back into one with the right
         * columns.
         */
        ExecStoreMinimalTuple(TupleHashEntryGetTuple(entry), hashslot, false);
        slot_getallattrs(hashslot);

        ExecClearTuple(firstSlot);
        /* the int natts is converted to size_t */
        memset(
            (*firstSlot).tts_isnull as *mut c_void,
            true as c_int,
            ((*(*firstSlot).tts_tupleDescriptor).natts as usize).wrapping_mul(size_of::<bool>()),
        );

        i = 0;
        while i < (*perhash).numhashGrpCols {
            let varNumber: c_int =
                (*(*perhash).hashGrpColIdxInput.offset(i as isize) as c_int).wrapping_sub(1);

            *(*firstSlot).tts_values.offset(varNumber as isize) =
                *(*hashslot).tts_values.offset(i as isize);
            *(*firstSlot).tts_isnull.offset(varNumber as isize) =
                *(*hashslot).tts_isnull.offset(i as isize);
            i += 1;
        }
        ExecStoreVirtualTuple(firstSlot);

        pergroup = TupleHashEntryGetAdditional(hashtable, entry) as AggStatePerGroup;

        /*
         * Use the representative input tuple for any references to
         * non-aggregated input columns in the qual and tlist.
         */
        (*econtext).ecxt_outertuple = firstSlot;

        prepare_projection_slot(
            aggstate,
            (*econtext).ecxt_outertuple,
            (*aggstate).current_set,
        );

        finalize_aggregates(aggstate, peragg, pergroup);

        result = project_aggregates(aggstate);
        if !result.is_null() {
            return result;
        }
    }

    /* No more groups */
}

/*
 * hashagg_spill_init
 *
 * Called after we determined that spilling is necessary. Chooses the number
 * of partitions to create, and initializes them.
 */
unsafe fn hashagg_spill_init(
    spill: *mut HashAggSpill,
    tapeset: *mut LogicalTapeSet,
    used_bits: c_int,
    input_groups: f64,
    hashentrysize: f64,
) {
    #[allow(unused_mut)]
    let mut npartitions: c_int;
    /* uninitialized in the C; set by hash_choose_num_partitions */
    let mut partition_bits: c_int = 0;

    npartitions = hash_choose_num_partitions(
        input_groups,
        hashentrysize,
        used_bits,
        &raw mut partition_bits,
    );

    #[cfg(USE_INJECTION_POINTS)]
    {
        if IS_INJECTION_POINT_ATTACHED(c"hash-aggregate-single-partition".as_ptr()) {
            npartitions = 1;
            partition_bits = 0;
            INJECTION_POINT_CACHED(c"hash-aggregate-single-partition".as_ptr(), null_mut());
        }
    }

    /* the int npartitions is converted to size_t */
    (*spill).partitions = palloc0_array::<*mut LogicalTape>(npartitions as Size);
    (*spill).ntuples = palloc0_array::<int64>(npartitions as Size);
    (*spill).hll_card = palloc0_array::<hyperLogLogState>(npartitions as Size);

    let mut i: c_int = 0;
    while i < npartitions {
        *(*spill).partitions.offset(i as isize) = LogicalTapeCreate(tapeset);
        i += 1;
    }

    (*spill).shift = 32_i32.wrapping_sub(used_bits).wrapping_sub(partition_bits);
    if (*spill).shift < 32 {
        /*
         * computed in int, converted to uint32; shift is 0..31 here, and
         * the C's shift of a set bit into the sign bit gives the same bits
         */
        (*spill).mask = (npartitions.wrapping_sub(1) << (*spill).shift) as uint32;
    } else {
        (*spill).mask = 0;
    }
    (*spill).npartitions = npartitions;

    let mut i: c_int = 0;
    while i < npartitions {
        initHyperLogLog(
            (*spill).hll_card.offset(i as isize),
            HASHAGG_HLL_BIT_WIDTH as uint8,
        );
        i += 1;
    }
}

/* PERF: the largest hash value and tuple hashagg_spill_tuple writes in one call */
const HASHAGG_SPILL_COMBINED_MAX: usize = 256;

/* PERF: the most columns hashagg_spill_tuple forms a tuple of without a slot */
const HASHAGG_SPILL_NATTS_MAX: usize = 64;

/*
 * hashagg_spill_tuple
 *
 * No room for new groups in the hash table. Save for later in the appropriate
 * partition.
 */
unsafe fn hashagg_spill_tuple(
    aggstate: *mut AggState,
    spill: *mut HashAggSpill,
    inputslot: *mut TupleTableSlot,
    hash: uint32,
) -> Size {
    let spillslot: *mut TupleTableSlot;
    let partition: c_int;
    let tuple: MinimalTuple;
    let tape: *mut LogicalTape;
    let mut total_written: c_int = 0;
    /* uninitialized in the C; set by ExecFetchSlotMinimalTuple */
    let mut shouldFree: bool = false;

    Assert!(!(*spill).partitions.is_null());

    /* spill only attributes that we actually need */
    if !(*aggstate).all_cols_needed
        && (*(*(*aggstate).hash_spill_wslot).tts_tupleDescriptor).natts as usize
            <= HASHAGG_SPILL_NATTS_MAX
    {
        /*
         * PERF: 19.0 copies the needed columns' values and NULL flags into
         * hash_spill_wslot, a virtual slot, marks the other columns NULL and
         * forms the tuple with ExecFetchSlotMinimalTuple, which for a
         * virtual slot is heap_form_minimal_tuple(descriptor, tts_values,
         * tts_isnull, 0) in the current memory context, to be freed.  Here
         * the same call is made with the input slot's values and a NULL
         * array built the same way on the stack: heap_form_minimal_tuple
         * reads no value whose flag is NULL, so the tuple is the same.  The
         * write slot is only ever used by this function, which clears it
         * before use, so leaving it untouched changes nothing.
         */
        let desc: TupleDesc = (*(*aggstate).hash_spill_wslot).tts_tupleDescriptor;
        let natts: usize = (*desc).natts as usize;
        let colnos: *const Bitmapset = (*aggstate).colnos_needed;
        let mut nulls: core::mem::MaybeUninit<[bool; HASHAGG_SPILL_NATTS_MAX]> =
            core::mem::MaybeUninit::uninit();
        let isnull: *mut bool = nulls.as_mut_ptr() as *mut bool;

        slot_getsomeattrs(inputslot, (*aggstate).max_colno_needed);
        let mut i: usize = 0;
        while i < natts {
            /* bms_is_member(i + 1, colnos), i + 1 being positive */
            let x: usize = i + 1;
            let wordnum: usize = x / BITS_PER_BITMAPWORD as usize;
            let needed: bool = !colnos.is_null()
                && wordnum < (*colnos).nwords as usize
                && (*((&raw const (*colnos).words) as *const bitmapword).add(wordnum)
                    & ((1 as bitmapword) << (x % BITS_PER_BITMAPWORD as usize)))
                    != 0;

            *isnull.add(i) = if needed {
                *(*inputslot).tts_isnull.add(i)
            } else {
                true
            };
            i += 1;
        }
        tuple = heap_form_minimal_tuple(desc, (*inputslot).tts_values, isnull, 0);
        shouldFree = true;
    } else if !(*aggstate).all_cols_needed {
        spillslot = (*aggstate).hash_spill_wslot;
        slot_getsomeattrs(inputslot, (*aggstate).max_colno_needed);
        ExecClearTuple(spillslot);
        let mut i: c_int = 0;
        while i < (*(*spillslot).tts_tupleDescriptor).natts {
            if bms_is_member(i + 1, (*aggstate).colnos_needed) {
                *(*spillslot).tts_values.offset(i as isize) =
                    *(*inputslot).tts_values.offset(i as isize);
                *(*spillslot).tts_isnull.offset(i as isize) =
                    *(*inputslot).tts_isnull.offset(i as isize);
            } else {
                *(*spillslot).tts_isnull.offset(i as isize) = true;
            }
            i += 1;
        }
        ExecStoreVirtualTuple(spillslot);
        tuple = ExecFetchSlotMinimalTuple(spillslot, &raw mut shouldFree);
    } else {
        spillslot = inputslot;
        tuple = ExecFetchSlotMinimalTuple(spillslot, &raw mut shouldFree);
    }

    if (*spill).shift < 32 {
        /* computed in uint32, converted to int */
        partition = ((hash & (*spill).mask) >> (*spill).shift) as c_int;
    } else {
        partition = 0;
    }

    *(*spill).ntuples.offset(partition as isize) =
        (*(*spill).ntuples.offset(partition as isize)).wrapping_add(1);

    /*
     * All hash values destined for a given partition have some bits in
     * common, which causes bad HLL cardinality estimates. Hash the hash to
     * get a more uniform distribution.
     */
    addHyperLogLog(
        (*spill).hll_card.offset(partition as isize),
        hash_bytes_uint32(hash),
    );

    tape = *(*spill).partitions.offset(partition as isize);

    /*
     * PERF: 19.0 writes the hash value and the tuple with two
     * LogicalTapeWrite calls.  The tape is a byte stream, so a small tuple is
     * copied after the hash value into a buffer on the stack and the two are
     * written with one call: the same bytes in the same order.
     */
    if ((*tuple).t_len as usize) <= HASHAGG_SPILL_COMBINED_MAX - size_of::<uint32>() {
        /* only the bytes written here are read */
        let mut buf: core::mem::MaybeUninit<[u64; HASHAGG_SPILL_COMBINED_MAX / 8]> =
            core::mem::MaybeUninit::uninit();
        let p: *mut c_char = buf.as_mut_ptr() as *mut c_char;
        let len: usize = (*tuple).t_len as usize;

        (p as *mut uint32).write_unaligned(hash);
        memcpy(
            p.add(size_of::<uint32>()) as *mut c_void,
            tuple as *const c_void,
            len,
        );
        LogicalTapeWrite(tape, p as *const c_void, size_of::<uint32>() + len);
    } else {
        LogicalTapeWrite(tape, &raw const hash as *const c_void, size_of::<uint32>());
        LogicalTapeWrite(tape, tuple as *const c_void, (*tuple).t_len as usize);
    }
    /* computed in size_t, converted to int */
    total_written = (total_written as usize).wrapping_add(size_of::<uint32>()) as c_int;
    /* computed in uint32, converted to int */
    total_written = (total_written as uint32).wrapping_add((*tuple).t_len) as c_int;

    if shouldFree {
        pfree(tuple as *mut c_void);
    }

    /* the int is converted to size_t */
    total_written as Size
}

/*
 * hashagg_batch_new
 *
 * Construct a HashAggBatch item, which represents one iteration of HashAgg to
 * be done.
 */
unsafe fn hashagg_batch_new(
    input_tape: *mut LogicalTape,
    setno: c_int,
    input_tuples: int64,
    input_card: f64,
    used_bits: c_int,
) -> *mut HashAggBatch {
    let batch: *mut HashAggBatch = palloc0_object::<HashAggBatch>();

    (*batch).setno = setno;
    (*batch).used_bits = used_bits;
    (*batch).input_tape = input_tape;
    (*batch).input_tuples = input_tuples;
    (*batch).input_card = input_card;

    batch
}

/*
 * hashagg_batch_read
 * 		read the next tuple from a batch's tape.  Return NULL if no more.
 */
unsafe fn hashagg_batch_read(batch: *mut HashAggBatch, hashp: *mut uint32) -> MinimalTuple {
    pg_func!(hashagg_batch_read);
    let tape: *mut LogicalTape = (*batch).input_tape;
    let tuple: MinimalTuple;
    let t_len: uint32;
    let mut nread: usize;
    let hash: uint32;

    /*
     * PERF: 19.0 reads the hash value and t_len with two LogicalTapeRead
     * calls of four bytes.  The tape is a byte stream, so one read of eight
     * bytes returns the same bytes; a short read gives the error 19.0's
     * first or second read would give (the second read starts where the
     * first ended, so it reads what this read got beyond four bytes).
     */
    let mut head: [uint32; 2] = [0; 2];
    nread = LogicalTapeRead(
        tape,
        head.as_mut_ptr() as *mut c_void,
        2 * size_of::<uint32>(),
    );
    if nread == 0 {
        return null_mut();
    }
    if nread < size_of::<uint32>() {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg_internal!(
                "unexpected EOF for tape %p: requested %zu bytes, read %zu bytes",
                tape,
                size_of::<uint32>(),
                nread
            )
        );
    }
    hash = head[0];
    if !hashp.is_null() {
        *hashp = hash;
    }

    t_len = head[1];
    nread -= size_of::<uint32>();
    if nread != size_of::<uint32>() {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg_internal!(
                "unexpected EOF for tape %p: requested %zu bytes, read %zu bytes",
                tape,
                size_of::<uint32>(),
                nread
            )
        );
    }

    /* the uint32 is converted to size_t */
    tuple = palloc(t_len as Size) as MinimalTuple;
    (*tuple).t_len = t_len;

    /* t_len - sizeof(uint32) is computed in size_t */
    nread = LogicalTapeRead(
        tape,
        (tuple as *mut c_char).wrapping_add(size_of::<uint32>()) as *mut c_void,
        (t_len as usize).wrapping_sub(size_of::<uint32>()),
    );
    if nread != (t_len as usize).wrapping_sub(size_of::<uint32>()) {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg_internal!(
                "unexpected EOF for tape %p: requested %zu bytes, read %zu bytes",
                tape,
                (t_len as usize).wrapping_sub(size_of::<uint32>()),
                nread
            )
        );
    }

    tuple
}

/*
 * hashagg_finish_initial_spills
 *
 * After a HashAggBatch has been processed, it may have spilled tuples to
 * disk. If so, turn the spilled partitions into new batches that must later
 * be executed.
 */
unsafe fn hashagg_finish_initial_spills(aggstate: *mut AggState) {
    let mut setno: c_int;
    let mut total_npartitions: c_int = 0;

    if !(*aggstate).hash_spills.is_null() {
        setno = 0;
        while setno < (*aggstate).num_hashes {
            let spill: *mut HashAggSpill =
                ((*aggstate).hash_spills as *mut HashAggSpill).offset(setno as isize);

            total_npartitions = total_npartitions.wrapping_add((*spill).npartitions);
            hashagg_spill_finish(aggstate, spill, setno);
            setno += 1;
        }

        /*
         * We're not processing tuples from outer plan any more; only
         * processing batches of spilled tuples. The initial spill structures
         * are no longer needed.
         */
        pfree((*aggstate).hash_spills as *mut c_void);
        (*aggstate).hash_spills = null_mut();
    }

    hash_agg_update_metrics(aggstate, false, total_npartitions);
    (*aggstate).hash_spill_mode = false;
}

/*
 * hashagg_spill_finish
 *
 * Transform spill partitions into new batches.
 */
unsafe fn hashagg_spill_finish(aggstate: *mut AggState, spill: *mut HashAggSpill, setno: c_int) {
    let mut i: c_int;
    let used_bits: c_int = 32_i32.wrapping_sub((*spill).shift);

    if (*spill).npartitions == 0 {
        return; /* didn't spill */
    }

    i = 0;
    while i < (*spill).npartitions {
        let tape: *mut LogicalTape = *(*spill).partitions.offset(i as isize);
        let new_batch: *mut HashAggBatch;
        let cardinality: f64;

        /* if the partition is empty, don't create a new batch of work */
        if *(*spill).ntuples.offset(i as isize) == 0 {
            i += 1;
            continue;
        }

        cardinality = estimateHyperLogLog((*spill).hll_card.offset(i as isize));
        freeHyperLogLog((*spill).hll_card.offset(i as isize));

        /* rewinding frees the buffer while not in use */
        LogicalTapeRewindForRead(tape, HASHAGG_READ_BUFFER_SIZE as usize);

        new_batch = hashagg_batch_new(
            tape,
            setno,
            *(*spill).ntuples.offset(i as isize),
            cardinality,
            used_bits,
        );
        (*aggstate).hash_batches = lappend((*aggstate).hash_batches, new_batch as *mut c_void);
        (*aggstate).hash_batches_used = (*aggstate).hash_batches_used.wrapping_add(1);
        i += 1;
    }

    pfree((*spill).ntuples as *mut c_void);
    pfree((*spill).hll_card as *mut c_void);
    pfree((*spill).partitions as *mut c_void);
}

/*
 * Free resources related to a spilled HashAgg.
 */
unsafe fn hashagg_reset_spill_state(aggstate: *mut AggState) {
    /* free spills from initial pass */
    if !(*aggstate).hash_spills.is_null() {
        let mut setno: c_int;

        setno = 0;
        while setno < (*aggstate).num_hashes {
            let spill: *mut HashAggSpill =
                ((*aggstate).hash_spills as *mut HashAggSpill).offset(setno as isize);

            pfree((*spill).ntuples as *mut c_void);
            pfree((*spill).partitions as *mut c_void);
            setno += 1;
        }
        pfree((*aggstate).hash_spills as *mut c_void);
        (*aggstate).hash_spills = null_mut();
    }

    /* free batches */
    list_free_deep((*aggstate).hash_batches);
    (*aggstate).hash_batches = NIL;

    /* close tape set */
    if !(*aggstate).hash_tapeset.is_null() {
        LogicalTapeSetClose((*aggstate).hash_tapeset);
        (*aggstate).hash_tapeset = null_mut();
    }
}

/* -----------------
 * ExecInitAgg
 *
 *	Creates the run-time information for the agg node produced by the
 *	planner and initializes its outer subtree.
 *
 * -----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecInitAgg(
    node: *mut Agg,
    estate: *mut EState,
    mut eflags: c_int,
) -> *mut AggState {
    pg_func!(ExecInitAgg);
    let aggstate: *mut AggState;
    let peraggs: AggStatePerAgg;
    let pertransstates: AggStatePerTrans;
    let mut pergroups: *mut AggStatePerGroup;
    let outerPlan: *mut Plan;
    let econtext: *mut ExprContext;
    let scanDesc: TupleDesc;
    let mut max_aggno: c_int;
    let mut max_transno: c_int;
    let numaggrefs: c_int;
    let numaggs: c_int;
    let numtrans: c_int;
    let mut phase: c_int;
    let mut phaseidx: c_int;
    let mut l: *mut ListCell;
    let mut all_grouped_cols: *mut Bitmapset = null_mut();
    let mut numGroupingSets: c_int = 1;
    let mut numPhases: c_int;
    let mut numHashes: c_int;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */ let mut i: c_int = 0;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */ let mut j: c_int = 0;
    let use_hashing: bool = (*node).aggstrategy == AGG_HASHED || (*node).aggstrategy == AGG_MIXED;

    /* check for unsupported flags */
    Assert!((eflags & (EXEC_FLAG_BACKWARD | EXEC_FLAG_MARK)) == 0);

    /*
     * create state structure
     */
    aggstate = makeNode::<AggState>(T_AggState);
    (*aggstate).ss.ps.plan = node as *mut Plan;
    (*aggstate).ss.ps.state = estate;
    (*aggstate).ss.ps.ExecProcNode = Some(ExecAgg);

    (*aggstate).aggs = NIL;
    (*aggstate).numaggs = 0;
    (*aggstate).numtrans = 0;
    (*aggstate).aggstrategy = (*node).aggstrategy;
    (*aggstate).aggsplit = (*node).aggsplit;
    (*aggstate).maxsets = 0;
    (*aggstate).projected_set = -1;
    (*aggstate).current_set = 0;
    (*aggstate).peragg = null_mut();
    (*aggstate).pertrans = null_mut();
    (*aggstate).curperagg = null_mut();
    (*aggstate).curpertrans = null_mut();
    (*aggstate).input_done = false;
    (*aggstate).agg_done = false;
    (*aggstate).pergroups = null_mut();
    (*aggstate).grp_firstTuple = null_mut();
    (*aggstate).sort_in = null_mut();
    (*aggstate).sort_out = null_mut();

    /*
     * phases[0] always exists, but is dummy in sorted/plain mode
     */
    numPhases = if use_hashing { 1 } else { 2 };
    numHashes = if use_hashing { 1 } else { 0 };

    /*
     * Calculate the maximum number of grouping sets in any phase; this
     * determines the size of some allocations.  Also calculate the number of
     * phases, since all hashed/mixed nodes contribute to only a single phase.
     */
    if !(*node).groupingSets.is_null() {
        numGroupingSets = list_length((*node).groupingSets);

        foreach!(l, (*node).chain, {
            let agg: *mut Agg = *lfirst(l) as *mut Agg;

            numGroupingSets = Max(numGroupingSets, list_length((*agg).groupingSets));

            /*
             * additional AGG_HASHED aggs become part of phase 0, but all
             * others add an extra phase.
             */
            if (*agg).aggstrategy != AGG_HASHED {
                numPhases = numPhases.wrapping_add(1);
            } else {
                numHashes = numHashes.wrapping_add(1);
            }
        });
    }

    (*aggstate).maxsets = numGroupingSets;
    (*aggstate).numphases = numPhases;

    /* the int count is converted to size_t */
    (*aggstate).aggcontexts = palloc0_array::<*mut ExprContext>(numGroupingSets as Size);

    /*
     * Create expression contexts.  We need three or more, one for
     * per-input-tuple processing, one for per-output-tuple processing, one
     * for all the hashtables, and one for each grouping set.  The per-tuple
     * memory context of the per-grouping-set ExprContexts (aggcontexts)
     * replaces the standalone memory context formerly used to hold transition
     * values.  We cheat a little by using ExecAssignExprContext() to build
     * all of them.
     *
     * NOTE: the details of what is stored in aggcontexts and what is stored
     * in the regular per-query memory context are driven by a simple
     * decision: we want to reset the aggcontext at group boundaries (if not
     * hashing) and in ExecReScanAgg to recover no-longer-wanted space.
     */
    ExecAssignExprContext(estate, &raw mut (*aggstate).ss.ps);
    (*aggstate).tmpcontext = (*aggstate).ss.ps.ps_ExprContext;

    i = 0;
    while i < numGroupingSets {
        ExecAssignExprContext(estate, &raw mut (*aggstate).ss.ps);
        *(*aggstate).aggcontexts.offset(i as isize) = (*aggstate).ss.ps.ps_ExprContext;
        i += 1;
    }

    if use_hashing {
        hash_create_memory(aggstate);
    }

    ExecAssignExprContext(estate, &raw mut (*aggstate).ss.ps);

    /*
     * Initialize child nodes.
     *
     * If we are doing a hashed aggregation then the child plan does not need
     * to handle REWIND efficiently; see ExecReScanAgg.
     */
    if (*node).aggstrategy == AGG_HASHED {
        eflags &= !EXEC_FLAG_REWIND;
    }
    outerPlan = pg_sys::outerPlan(node);
    /* outerPlanState(aggstate) = */
    (*(aggstate as *mut PlanState)).lefttree = ExecInitNode(outerPlan, estate, eflags);

    /*
     * initialize source tuple type.
     */
    (*aggstate).ss.ps.outerops = ExecGetResultSlotOps(
        outerPlanState(&raw mut (*aggstate).ss),
        &raw mut (*aggstate).ss.ps.outeropsfixed,
    );
    (*aggstate).ss.ps.outeropsset = true;

    ExecCreateScanSlotFromOuterPlan(estate, &raw mut (*aggstate).ss, (*aggstate).ss.ps.outerops);
    scanDesc = (*(*aggstate).ss.ss_ScanTupleSlot).tts_tupleDescriptor;

    /*
     * If there are more than two phases (including a potential dummy phase
     * 0), input will be resorted using tuplesort. Need a slot for that.
     */
    if numPhases > 2 {
        (*aggstate).sort_slot =
            ExecInitExtraTupleSlot(estate, scanDesc, &raw const TTSOpsMinimalTuple);

        /*
         * The output of the tuplesort, and the output from the outer child
         * might not use the same type of slot. In most cases the child will
         * be a Sort, and thus return a TTSOpsMinimalTuple type slot - but the
         * input can also be presorted due an index, in which case it could be
         * a different type of slot.
         *
         * XXX: For efficiency it would be good to instead/additionally
         * generate expressions with corresponding settings of outerops* for
         * the individual phases - deforming is often a bottleneck for
         * aggregations with lots of rows per group. If there's multiple
         * sorts, we know that all but the first use TTSOpsMinimalTuple (via
         * the nodeAgg.c internal tuplesort).
         */
        if (*aggstate).ss.ps.outeropsfixed
            && (*aggstate).ss.ps.outerops != &raw const TTSOpsMinimalTuple
        {
            (*aggstate).ss.ps.outeropsfixed = false;
        }
    }

    /*
     * Initialize result type, slot and projection.
     */
    ExecInitResultTupleSlotTL(&raw mut (*aggstate).ss.ps, &raw const TTSOpsVirtual);
    ExecAssignProjectionInfo(&raw mut (*aggstate).ss.ps, null_mut());

    /*
     * initialize child expressions
     *
     * We expect the parser to have checked that no aggs contain other agg
     * calls in their arguments (and just to be sure, we verify it again while
     * initializing the plan node).  This would make no sense under SQL
     * semantics, and it's forbidden by the spec.  Because it is true, we
     * don't need to worry about evaluating the aggs in any particular order.
     *
     * Note: execExpr.c finds Aggrefs for us, and adds them to aggstate->aggs.
     * Aggrefs in the qual are found here; Aggrefs in the targetlist are found
     * during ExecAssignProjectionInfo, above.
     */
    (*aggstate).ss.ps.qual = ExecInitQual((*node).plan.qual, aggstate as *mut PlanState);

    /*
     * We should now have found all Aggrefs in the targetlist and quals.
     */
    numaggrefs = list_length((*aggstate).aggs);
    max_aggno = -1;
    max_transno = -1;
    foreach!(l, (*aggstate).aggs, {
        let aggref: *mut Aggref = *lfirst(l) as *mut Aggref;

        max_aggno = Max(max_aggno, (*aggref).aggno);
        max_transno = Max(max_transno, (*aggref).aggtransno);
    });
    numaggs = max_aggno.wrapping_add(1);
    (*aggstate).numaggs = numaggs;
    numtrans = max_transno.wrapping_add(1);
    (*aggstate).numtrans = numtrans;

    /*
     * For each phase, prepare grouping set data and fmgr lookup data for
     * compare functions.  Accumulate all_grouped_cols in passing.
     */
    (*aggstate).phases = palloc0_array::<AggStatePerPhaseData>(numPhases as Size);

    (*aggstate).num_hashes = numHashes;
    if numHashes != 0 {
        (*aggstate).perhash = palloc0_array::<AggStatePerHashData>(numHashes as Size);
        (*(*aggstate).phases.offset(0)).numsets = 0;
        (*(*aggstate).phases.offset(0)).gset_lengths = palloc_array::<c_int>(numHashes as Size);
        (*(*aggstate).phases.offset(0)).grouped_cols =
            palloc_array::<*mut Bitmapset>(numHashes as Size);
    }

    phase = 0;
    phaseidx = 0;
    while phaseidx <= list_length((*node).chain) {
        let aggnode: *mut Agg;
        let sortnode: *mut Sort;

        if phaseidx > 0 {
            aggnode = list_nth_node::<Agg>(T_Agg, (*node).chain, phaseidx - 1);
            sortnode = castNode::<Sort, Plan>(T_Sort, pg_sys::outerPlan(aggnode));
        } else {
            aggnode = node;
            sortnode = null_mut();
        }

        Assert!(phase <= 1 || !sortnode.is_null());

        if (*aggnode).aggstrategy == AGG_HASHED || (*aggnode).aggstrategy == AGG_MIXED {
            let phasedata: AggStatePerPhase = (*aggstate).phases.offset(0);
            let perhash: AggStatePerHash;
            let mut cols: *mut Bitmapset = null_mut();

            Assert!(phase == 0);
            i = (*phasedata).numsets;
            (*phasedata).numsets = (*phasedata).numsets.wrapping_add(1);
            perhash = (*aggstate).perhash.offset(i as isize);

            /* phase 0 always points to the "real" Agg in the hash case */
            (*phasedata).aggnode = node;
            (*phasedata).aggstrategy = (*node).aggstrategy;

            /* but the actual Agg node representing this hash is saved here */
            (*perhash).aggnode = aggnode;

            (*perhash).numCols = (*aggnode).numCols;
            *(*phasedata).gset_lengths.offset(i as isize) = (*perhash).numCols;

            j = 0;
            while j < (*aggnode).numCols {
                cols = bms_add_member(cols, *(*aggnode).grpColIdx.offset(j as isize) as c_int);
                j += 1;
            }

            *(*phasedata).grouped_cols.offset(i as isize) = cols;

            all_grouped_cols = bms_add_members(all_grouped_cols, cols);
            phaseidx += 1;
            continue;
        } else {
            let phasedata: AggStatePerPhase;
            let num_sets: c_int;

            phase += 1;
            phasedata = (*aggstate).phases.offset(phase as isize);

            num_sets = list_length((*aggnode).groupingSets);
            (*phasedata).numsets = num_sets;

            if num_sets != 0 {
                /* the int count is converted to size_t */
                (*phasedata).gset_lengths =
                    palloc((num_sets as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
                (*phasedata).grouped_cols =
                    palloc((num_sets as Size).wrapping_mul(size_of::<*mut Bitmapset>()))
                        as *mut *mut Bitmapset;

                i = 0;
                foreach!(l, (*aggnode).groupingSets, {
                    let current_length: c_int = list_length(*lfirst(l) as *mut List);
                    let mut cols: *mut Bitmapset = null_mut();

                    /* planner forces this to be correct */
                    j = 0;
                    while j < current_length {
                        cols =
                            bms_add_member(cols, *(*aggnode).grpColIdx.offset(j as isize) as c_int);
                        j += 1;
                    }

                    *(*phasedata).grouped_cols.offset(i as isize) = cols;
                    *(*phasedata).gset_lengths.offset(i as isize) = current_length;

                    i += 1;
                });

                all_grouped_cols =
                    bms_add_members(all_grouped_cols, *(*phasedata).grouped_cols.offset(0));
            } else {
                Assert!(phaseidx == 0);

                (*phasedata).gset_lengths = null_mut();
                (*phasedata).grouped_cols = null_mut();
            }

            /*
             * If we are grouping, precompute fmgr lookup data for inner loop.
             */
            if (*aggnode).aggstrategy == AGG_SORTED {
                /*
                 * Build a separate function for each subset of columns that
                 * need to be compared.
                 */
                (*phasedata).eqfunctions =
                    palloc0_array::<*mut ExprState>((*aggnode).numCols as Size);

                /* for each grouping set */
                let mut k: c_int = 0;
                while k < (*phasedata).numsets {
                    let length: c_int = *(*phasedata).gset_lengths.offset(k as isize);

                    /* nothing to do for empty grouping set */
                    if length == 0 {
                        k += 1;
                        continue;
                    }

                    /* if we already had one of this length, it'll do */
                    /* length > 0 here: an index into eqfunctions */
                    if !(*(*phasedata).eqfunctions.offset((length - 1) as isize)).is_null() {
                        k += 1;
                        continue;
                    }

                    *(*phasedata).eqfunctions.offset((length - 1) as isize) =
                        execTuplesMatchPrepare(
                            scanDesc,
                            length,
                            (*aggnode).grpColIdx,
                            (*aggnode).grpOperators,
                            (*aggnode).grpCollations,
                            aggstate as *mut PlanState,
                        );
                    k += 1;
                }

                /* and for all grouped columns, unless already computed */
                /* numCols > 0 here: an index into eqfunctions */
                if (*aggnode).numCols > 0
                    && (*(*phasedata)
                        .eqfunctions
                        .offset(((*aggnode).numCols - 1) as isize))
                    .is_null()
                {
                    *(*phasedata)
                        .eqfunctions
                        .offset(((*aggnode).numCols - 1) as isize) = execTuplesMatchPrepare(
                        scanDesc,
                        (*aggnode).numCols,
                        (*aggnode).grpColIdx,
                        (*aggnode).grpOperators,
                        (*aggnode).grpCollations,
                        aggstate as *mut PlanState,
                    );
                }
            }

            (*phasedata).aggnode = aggnode;
            (*phasedata).aggstrategy = (*aggnode).aggstrategy;
            (*phasedata).sortnode = sortnode;
        }
        phaseidx += 1;
    }

    /*
     * Convert all_grouped_cols to a descending-order list.
     */
    i = -1;
    loop {
        i = bms_next_member(all_grouped_cols, i);
        if i < 0 {
            break;
        }
        (*aggstate).all_grouped_cols = lcons_int(i, (*aggstate).all_grouped_cols);
    }

    /*
     * Set up aggregate-result storage in the output expr context, and also
     * allocate my private per-agg working storage
     */
    econtext = (*aggstate).ss.ps.ps_ExprContext;
    (*econtext).ecxt_aggvalues = palloc0_array::<Datum>(numaggs as Size);
    (*econtext).ecxt_aggnulls = palloc0_array::<bool>(numaggs as Size);

    peraggs = palloc0_array::<AggStatePerAggData>(numaggs as Size);
    pertransstates = palloc0_array::<AggStatePerTransData>(numtrans as Size);

    (*aggstate).peragg = peraggs;
    (*aggstate).pertrans = pertransstates;

    (*aggstate).all_pergroups =
        palloc0_array::<AggStatePerGroup>(numGroupingSets.wrapping_add(numHashes) as Size);
    pergroups = (*aggstate).all_pergroups;

    if (*node).aggstrategy != AGG_HASHED {
        i = 0;
        while i < numGroupingSets {
            *pergroups.offset(i as isize) = palloc0_array::<AggStatePerGroupData>(numaggs as Size);
            i += 1;
        }

        (*aggstate).pergroups = pergroups;
        pergroups = pergroups.offset(numGroupingSets as isize);
    }

    /*
     * Hashing can only appear in the initial phase.
     */
    if use_hashing {
        let outerplan: *mut Plan = pg_sys::outerPlan(node);
        let mut totalGroups: f64 = 0 as f64;

        (*aggstate).hash_spill_rslot =
            ExecInitExtraTupleSlot(estate, scanDesc, &raw const TTSOpsMinimalTuple);
        (*aggstate).hash_spill_wslot =
            ExecInitExtraTupleSlot(estate, scanDesc, &raw const TTSOpsVirtual);

        /* this is an array of pointers, not structures */
        (*aggstate).hash_pergroup = pergroups;

        /* the int plan_width and the uint64 are converted to size_t; the result to double */
        (*aggstate).hashentrysize = hash_agg_entry_size(
            (*aggstate).numtrans,
            (*outerplan).plan_width as Size,
            (*node).transitionSpace as Size,
        ) as f64;

        /*
         * Consider all of the grouping sets together when setting the limits
         * and estimating the number of partitions. This can be inaccurate
         * when there is more than one grouping set, but should still be
         * reasonable.
         */
        let mut k: c_int = 0;
        while k < (*aggstate).num_hashes {
            totalGroups += (*(*(*aggstate).perhash.offset(k as isize)).aggnode).numGroups;
            k += 1;
        }

        hash_agg_set_limits(
            (*aggstate).hashentrysize,
            totalGroups,
            0,
            &raw mut (*aggstate).hash_mem_limit,
            &raw mut (*aggstate).hash_ngroups_limit,
            &raw mut (*aggstate).hash_planned_partitions,
        );
        find_hash_columns(aggstate);

        /* Skip massive memory allocation if we are just doing EXPLAIN */
        if (eflags & EXEC_FLAG_EXPLAIN_ONLY) == 0 {
            build_hash_tables(aggstate);
        }

        (*aggstate).table_filled = false;

        /* Initialize this to 1, meaning nothing spilled, yet */
        (*aggstate).hash_batches_used = 1;
    } else if !(*aggstate).all_grouped_cols.is_null() {
        /* uninitialized in the C; set by find_cols */
        let mut varattnos: *mut Bitmapset = null_mut();
        let mut aggvarattnos: *mut Bitmapset = null_mut();
        let mut max_varattno: c_int;

        /* Figure out the highest outer-side varattno required. */
        find_cols(aggstate, &raw mut aggvarattnos, &raw mut varattnos);
        max_varattno = bms_prev_member(varattnos, -1);
        max_varattno = Max(max_varattno, bms_prev_member(aggvarattnos, -1));

        (*aggstate).max_colno_needed = max_varattno;
    }

    /*
     * Initialize current phase-dependent values to initial phase. The initial
     * phase is 1 (first sort pass) for all strategies that use sorting (if
     * hashing is being done too, then phase 0 is processed last); but if only
     * hashing is being done, then phase 0 is all there is.
     */
    if (*node).aggstrategy == AGG_HASHED {
        (*aggstate).current_phase = 0;
        initialize_phase(aggstate, 0);
        select_current_set(aggstate, 0, true);
    } else {
        (*aggstate).current_phase = 1;
        initialize_phase(aggstate, 1);
        select_current_set(aggstate, 0, false);
    }

    /*
     * Perform lookups of aggregate function info, and initialize the
     * unchanging fields of the per-agg and per-trans data.
     */
    foreach!(l, (*aggstate).aggs, {
        let aggref: *mut Aggref = *lfirst(l) as *mut Aggref;
        let peragg: AggStatePerAgg;
        let pertrans: AggStatePerTrans;
        /* uninitialized in the C; filled in by get_aggregate_argtypes */
        let mut aggTransFnInputTypes: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];
        let numAggTransFnArgs: c_int;
        let numDirectArgs: c_int;
        let aggTuple: HeapTuple;
        let aggform: Form_pg_aggregate;
        let mut aclresult: AclResult;
        let finalfn_oid: Oid;
        let mut serialfn_oid: Oid;
        let mut deserialfn_oid: Oid;
        let aggOwner: Oid;
        /* uninitialized in the C; set by build_aggregate_finalfn_expr */
        let mut finalfnexpr: *mut Expr = null_mut();
        let aggtranstype: Oid;

        /* Planner should have assigned aggregate to correct level */
        Assert!((*aggref).agglevelsup == 0);
        /* ... and the split mode should match */
        Assert!((*aggref).aggsplit == (*aggstate).aggsplit);

        peragg = peraggs.offset((*aggref).aggno as isize);

        /* Check if we initialized the state for this aggregate already. */
        if !(*peragg).aggref.is_null() {
            continue;
        }

        (*peragg).aggref = aggref;
        (*peragg).transno = (*aggref).aggtransno;

        /* Fetch the pg_aggregate row */
        aggTuple = SearchSysCache1(AGGFNOID, ObjectIdGetDatum((*aggref).aggfnoid));
        if !HeapTupleIsValid(aggTuple) {
            elog!(
                ERROR,
                "cache lookup failed for aggregate %u",
                (*aggref).aggfnoid
            );
        }
        aggform = GETSTRUCT(aggTuple) as Form_pg_aggregate;

        /* Check permission to call aggregate function */
        aclresult = object_aclcheck(
            ProcedureRelationId as Oid,
            (*aggref).aggfnoid,
            GetUserId(),
            ACL_EXECUTE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_AGGREGATE,
                get_func_name((*aggref).aggfnoid),
            );
        }
        InvokeFunctionExecuteHook((*aggref).aggfnoid);

        /* planner recorded transition state type in the Aggref itself */
        aggtranstype = (*aggref).aggtranstype;
        Assert!(OidIsValid(aggtranstype));

        /* Final function only required if we're finalizing the aggregates */
        if DO_AGGSPLIT_SKIPFINAL((*aggstate).aggsplit) {
            finalfn_oid = InvalidOid;
            (*peragg).finalfn_oid = finalfn_oid;
        } else {
            finalfn_oid = (*aggform).aggfinalfn;
            (*peragg).finalfn_oid = finalfn_oid;
        }

        serialfn_oid = InvalidOid;
        deserialfn_oid = InvalidOid;

        /*
         * Check if serialization/deserialization is required.  We only do it
         * for aggregates that have transtype INTERNAL.
         */
        if aggtranstype == INTERNALOID as Oid {
            /*
             * The planner should only have generated a serialize agg node if
             * every aggregate with an INTERNAL state has a serialization
             * function.  Verify that.
             */
            if DO_AGGSPLIT_SERIALIZE((*aggstate).aggsplit) {
                /* serialization only valid when not running finalfn */
                Assert!(DO_AGGSPLIT_SKIPFINAL((*aggstate).aggsplit));

                if !OidIsValid((*aggform).aggserialfn) {
                    elog!(
                        ERROR,
                        "serialfunc not provided for serialization aggregation"
                    );
                }
                serialfn_oid = (*aggform).aggserialfn;
            }

            /* Likewise for deserialization functions */
            if DO_AGGSPLIT_DESERIALIZE((*aggstate).aggsplit) {
                /* deserialization only valid when combining states */
                Assert!(DO_AGGSPLIT_COMBINE((*aggstate).aggsplit));

                if !OidIsValid((*aggform).aggdeserialfn) {
                    elog!(
                        ERROR,
                        "deserialfunc not provided for deserialization aggregation"
                    );
                }
                deserialfn_oid = (*aggform).aggdeserialfn;
            }
        }

        /* Check that aggregate owner has permission to call component fns */
        {
            let procTuple: HeapTuple;

            procTuple = SearchSysCache1(PROCOID, ObjectIdGetDatum((*aggref).aggfnoid));
            if !HeapTupleIsValid(procTuple) {
                elog!(
                    ERROR,
                    "cache lookup failed for function %u",
                    (*aggref).aggfnoid
                );
            }
            aggOwner = (*(GETSTRUCT(procTuple) as Form_pg_proc)).proowner;
            ReleaseSysCache(procTuple);

            if OidIsValid(finalfn_oid) {
                aclresult = object_aclcheck(
                    ProcedureRelationId as Oid,
                    finalfn_oid,
                    aggOwner,
                    ACL_EXECUTE as AclMode,
                );
                if aclresult != ACLCHECK_OK {
                    aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(finalfn_oid));
                }
                InvokeFunctionExecuteHook(finalfn_oid);
            }
            if OidIsValid(serialfn_oid) {
                aclresult = object_aclcheck(
                    ProcedureRelationId as Oid,
                    serialfn_oid,
                    aggOwner,
                    ACL_EXECUTE as AclMode,
                );
                if aclresult != ACLCHECK_OK {
                    aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(serialfn_oid));
                }
                InvokeFunctionExecuteHook(serialfn_oid);
            }
            if OidIsValid(deserialfn_oid) {
                aclresult = object_aclcheck(
                    ProcedureRelationId as Oid,
                    deserialfn_oid,
                    aggOwner,
                    ACL_EXECUTE as AclMode,
                );
                if aclresult != ACLCHECK_OK {
                    aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(deserialfn_oid));
                }
                InvokeFunctionExecuteHook(deserialfn_oid);
            }
        }

        /*
         * Get actual datatypes of the (nominal) aggregate inputs.  These
         * could be different from the agg's declared input types, when the
         * agg accepts ANY or a polymorphic type.
         */
        numAggTransFnArgs = get_aggregate_argtypes(aggref, aggTransFnInputTypes.as_mut_ptr());

        /* Count the "direct" arguments, if any */
        numDirectArgs = list_length((*aggref).aggdirectargs);

        /* Detect how many arguments to pass to the finalfn */
        if (*aggform).aggfinalextra {
            (*peragg).numFinalArgs = numAggTransFnArgs.wrapping_add(1);
        } else {
            (*peragg).numFinalArgs = numDirectArgs.wrapping_add(1);
        }

        /* Initialize any direct-argument expressions */
        (*peragg).aggdirectargs =
            ExecInitExprList((*aggref).aggdirectargs, aggstate as *mut PlanState);

        /*
         * build expression trees using actual argument & result types for the
         * finalfn, if it exists and is required.
         */
        if OidIsValid(finalfn_oid) {
            build_aggregate_finalfn_expr(
                aggTransFnInputTypes.as_mut_ptr(),
                (*peragg).numFinalArgs,
                aggtranstype,
                (*aggref).aggtype,
                (*aggref).inputcollid,
                finalfn_oid,
                &raw mut finalfnexpr,
            );
            fmgr_info(finalfn_oid, &raw mut (*peragg).finalfn);
            fmgr_info_set_expr(finalfnexpr as *mut Node, &raw mut (*peragg).finalfn);
        }

        /* get info about the output value's datatype */
        get_typlenbyval(
            (*aggref).aggtype,
            &raw mut (*peragg).resulttypeLen,
            &raw mut (*peragg).resulttypeByVal,
        );

        /*
         * Build working state for invoking the transition function, if we
         * haven't done it already.
         */
        pertrans = pertransstates.offset((*aggref).aggtransno as isize);
        if (*pertrans).aggref.is_null() {
            let textInitVal: Datum;
            let initValue: Datum;
            /* uninitialized in the C; set by SysCacheGetAttr */
            let mut initValueIsNull: bool = false;
            let transfn_oid: Oid;

            /*
             * If this aggregation is performing state combines, then instead
             * of using the transition function, we'll use the combine
             * function.
             */
            if DO_AGGSPLIT_COMBINE((*aggstate).aggsplit) {
                transfn_oid = (*aggform).aggcombinefn;

                /* If not set then the planner messed up */
                if !OidIsValid(transfn_oid) {
                    elog!(ERROR, "combinefn not set for aggregate function");
                }
            } else {
                transfn_oid = (*aggform).aggtransfn;
            }

            aclresult = object_aclcheck(
                ProcedureRelationId as Oid,
                transfn_oid,
                aggOwner,
                ACL_EXECUTE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(aclresult, OBJECT_FUNCTION, get_func_name(transfn_oid));
            }
            InvokeFunctionExecuteHook(transfn_oid);

            /*
             * initval is potentially null, so don't try to access it as a
             * struct field. Must do it the hard way with SysCacheGetAttr.
             */
            textInitVal = SysCacheGetAttr(
                AGGFNOID,
                aggTuple,
                Anum_pg_aggregate_agginitval as AttrNumber,
                &raw mut initValueIsNull,
            );
            if initValueIsNull {
                initValue = 0 as Datum;
            } else {
                initValue = GetAggInitVal(textInitVal, aggtranstype);
            }

            if DO_AGGSPLIT_COMBINE((*aggstate).aggsplit) {
                let mut combineFnInputTypes: [Oid; 2] = [aggtranstype, aggtranstype];

                /*
                 * When combining there's only one input, the to-be-combined
                 * transition value.  The transition value is not counted
                 * here.
                 */
                (*pertrans).numTransInputs = 1;

                /* aggcombinefn always has two arguments of aggtranstype */
                build_pertrans_for_aggref(
                    pertrans,
                    aggstate,
                    estate,
                    aggref,
                    transfn_oid,
                    aggtranstype,
                    serialfn_oid,
                    deserialfn_oid,
                    initValue,
                    initValueIsNull,
                    combineFnInputTypes.as_mut_ptr(),
                    2,
                );

                /*
                 * Ensure that a combine function to combine INTERNAL states
                 * is not strict. This should have been checked during CREATE
                 * AGGREGATE, but the strict property could have been changed
                 * since then.
                 */
                if (*pertrans).transfn.fn_strict && aggtranstype == INTERNALOID as Oid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                        errmsg!(
                            "combine function with transition type %s must not be declared STRICT",
                            format_type_be(aggtranstype)
                        )
                    );
                }
            } else {
                /* Detect how many arguments to pass to the transfn */
                if AGGKIND_IS_ORDERED_SET((*aggref).aggkind) {
                    (*pertrans).numTransInputs = list_length((*aggref).args);
                } else {
                    (*pertrans).numTransInputs = numAggTransFnArgs;
                }

                build_pertrans_for_aggref(
                    pertrans,
                    aggstate,
                    estate,
                    aggref,
                    transfn_oid,
                    aggtranstype,
                    serialfn_oid,
                    deserialfn_oid,
                    initValue,
                    initValueIsNull,
                    aggTransFnInputTypes.as_mut_ptr(),
                    numAggTransFnArgs,
                );

                /*
                 * If the transfn is strict and the initval is NULL, make sure
                 * input type and transtype are the same (or at least
                 * binary-compatible), so that it's OK to use the first
                 * aggregated input value as the initial transValue.  This
                 * should have been checked at agg definition time, but we
                 * must check again in case the transfn's strictness property
                 * has been changed.
                 */
                if (*pertrans).transfn.fn_strict && (*pertrans).initValueIsNull {
                    /*
                     * aggTransFnInputTypes[numDirectArgs]: read only when
                     * numDirectArgs < numAggTransFnArgs <= FUNC_MAX_ARGS
                     */
                    if numAggTransFnArgs <= numDirectArgs
                        || !IsBinaryCoercible(
                            *aggTransFnInputTypes.as_ptr().offset(numDirectArgs as isize),
                            aggtranstype,
                        )
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_FUNCTION_DEFINITION),
                            errmsg!(
                                "aggregate %u needs to have compatible input type and transition type",
                                (*aggref).aggfnoid
                            )
                        );
                    }
                }
            }
        } else {
            (*pertrans).aggshared = true;
        }
        ReleaseSysCache(aggTuple);
    });

    /*
     * Last, check whether any more aggregates got added onto the node while
     * we processed the expressions for the aggregate arguments (including not
     * only the regular arguments and FILTER expressions handled immediately
     * above, but any direct arguments we might've handled earlier).  If so,
     * we have nested aggregate functions, which is semantically nonsensical,
     * so complain.  (This should have been caught by the parser, so we don't
     * need to work hard on a helpful error message; but we defend against it
     * here anyway, just to be sure.)
     */
    if numaggrefs != list_length((*aggstate).aggs) {
        ereport!(
            ERROR,
            errcode(ERRCODE_GROUPING_ERROR),
            errmsg!("aggregate function calls cannot be nested")
        );
    }

    /*
     * Build expressions doing all the transition work at once. We build a
     * different one for each phase, as the number of transition function
     * invocation can differ between phases. Note this'll work both for
     * transition and combination functions (although there'll only be one
     * phase in the latter case).
     */
    phaseidx = 0;
    while phaseidx < (*aggstate).numphases {
        let phase: AggStatePerPhase = (*aggstate).phases.offset(phaseidx as isize);
        let mut dohash: bool = false;
        let mut dosort: bool = false;

        /* phase 0 doesn't necessarily exist */
        if (*phase).aggnode.is_null() {
            phaseidx += 1;
            continue;
        }

        if (*aggstate).aggstrategy == AGG_MIXED && phaseidx == 1 {
            /*
             * Phase one, and only phase one, in a mixed agg performs both
             * sorting and aggregation.
             */
            dohash = true;
            dosort = true;
        } else if (*aggstate).aggstrategy == AGG_MIXED && phaseidx == 0 {
            /*
             * No need to compute a transition function for an AGG_MIXED phase
             * 0 - the contents of the hashtables will have been computed
             * during phase 1.
             */
            phaseidx += 1;
            continue;
        } else if (*phase).aggstrategy == AGG_PLAIN || (*phase).aggstrategy == AGG_SORTED {
            dohash = false;
            dosort = true;
        } else if (*phase).aggstrategy == AGG_HASHED {
            dohash = true;
            dosort = false;
        } else {
            Assert!(false);
        }

        (*phase).evaltrans = ExecBuildAggTrans(aggstate, phase, dosort, dohash, false);

        /* cache compiled expression for outer slot without NULL check */
        (*phase).evaltrans_cache[0][0] = (*phase).evaltrans;
        phaseidx += 1;
    }

    aggstate
}

/*
 * Build the state needed to calculate a state value for an aggregate.
 *
 * This initializes all the fields in 'pertrans'. 'aggref' is the aggregate
 * to initialize the state for. 'transfn_oid', 'aggtranstype', and the rest
 * of the arguments could be calculated from 'aggref', but the caller has
 * calculated them already, so might as well pass them.
 *
 * 'transfn_oid' may be either the Oid of the aggtransfn or the aggcombinefn.
 */
#[allow(clippy::too_many_arguments)]
#[allow(clippy::if_same_then_else)] /* as the C has it */
unsafe fn build_pertrans_for_aggref(
    pertrans: AggStatePerTrans,
    aggstate: *mut AggState,
    estate: *mut EState,
    aggref: *mut Aggref,
    transfn_oid: Oid,
    aggtranstype: Oid,
    aggserialfn: Oid,
    aggdeserialfn: Oid,
    initValue: Datum,
    initValueIsNull: bool,
    inputTypes: *mut Oid,
    numArguments: c_int,
) {
    let numGroupingSets: c_int = Max((*aggstate).maxsets, 1);
    /* uninitialized in the C; set by build_aggregate_transfn_expr */
    let mut transfnexpr: *mut Expr = null_mut();
    let numTransArgs: c_int;
    let mut serialfnexpr: *mut Expr = null_mut();
    let mut deserialfnexpr: *mut Expr = null_mut();
    let mut lc: *mut ListCell;
    let numInputs: c_int;
    let numDirectArgs: c_int;
    let sortlist: *mut List;
    let numSortCols: c_int;
    let numDistinctCols: c_int;
    let mut i: c_int;

    /* Begin filling in the pertrans data */
    (*pertrans).aggref = aggref;
    (*pertrans).aggshared = false;
    (*pertrans).aggCollation = (*aggref).inputcollid;
    (*pertrans).transfn_oid = transfn_oid;
    (*pertrans).serialfn_oid = aggserialfn;
    (*pertrans).deserialfn_oid = aggdeserialfn;
    (*pertrans).initValue = initValue;
    (*pertrans).initValueIsNull = initValueIsNull;

    /* Count the "direct" arguments, if any */
    numDirectArgs = list_length((*aggref).aggdirectargs);

    /* Count the number of aggregated input columns */
    numInputs = list_length((*aggref).args);
    (*pertrans).numInputs = numInputs;

    (*pertrans).aggtranstype = aggtranstype;

    /* account for the current transition state */
    numTransArgs = (*pertrans).numTransInputs.wrapping_add(1);

    /*
     * Set up infrastructure for calling the transfn.  Note that invtransfn is
     * not needed here.
     */
    build_aggregate_transfn_expr(
        inputTypes,
        numArguments,
        numDirectArgs,
        (*aggref).aggvariadic,
        aggtranstype,
        (*aggref).inputcollid,
        transfn_oid,
        InvalidOid,
        &raw mut transfnexpr,
        null_mut(),
    );

    fmgr_info(transfn_oid, &raw mut (*pertrans).transfn);
    fmgr_info_set_expr(transfnexpr as *mut Node, &raw mut (*pertrans).transfn);

    (*pertrans).transfn_fcinfo = palloc(SizeForFunctionCallInfo(numTransArgs)) as FunctionCallInfo;
    InitFunctionCallInfoData(
        (*pertrans).transfn_fcinfo,
        &raw mut (*pertrans).transfn,
        numTransArgs as c_short,
        (*pertrans).aggCollation,
        aggstate as *mut Node,
        null_mut(),
    );

    /* get info about the state value's datatype */
    get_typlenbyval(
        aggtranstype,
        &raw mut (*pertrans).transtypeLen,
        &raw mut (*pertrans).transtypeByVal,
    );

    if OidIsValid(aggserialfn) {
        build_aggregate_serialfn_expr(aggserialfn, &raw mut serialfnexpr);
        fmgr_info(aggserialfn, &raw mut (*pertrans).serialfn);
        fmgr_info_set_expr(serialfnexpr as *mut Node, &raw mut (*pertrans).serialfn);

        (*pertrans).serialfn_fcinfo = palloc(SizeForFunctionCallInfo(1)) as FunctionCallInfo;
        InitFunctionCallInfoData(
            (*pertrans).serialfn_fcinfo,
            &raw mut (*pertrans).serialfn,
            1,
            InvalidOid,
            aggstate as *mut Node,
            null_mut(),
        );
    }

    if OidIsValid(aggdeserialfn) {
        build_aggregate_deserialfn_expr(aggdeserialfn, &raw mut deserialfnexpr);
        fmgr_info(aggdeserialfn, &raw mut (*pertrans).deserialfn);
        fmgr_info_set_expr(deserialfnexpr as *mut Node, &raw mut (*pertrans).deserialfn);

        (*pertrans).deserialfn_fcinfo = palloc(SizeForFunctionCallInfo(2)) as FunctionCallInfo;
        InitFunctionCallInfoData(
            (*pertrans).deserialfn_fcinfo,
            &raw mut (*pertrans).deserialfn,
            2,
            InvalidOid,
            aggstate as *mut Node,
            null_mut(),
        );
    }

    /*
     * If we're doing either DISTINCT or ORDER BY for a plain agg, then we
     * have a list of SortGroupClause nodes; fish out the data in them and
     * stick them into arrays.  We ignore ORDER BY for an ordered-set agg,
     * however; the agg's transfn and finalfn are responsible for that.
     *
     * When the planner has set the aggpresorted flag, the input to the
     * aggregate is already correctly sorted.  For ORDER BY aggregates we can
     * simply treat these as normal aggregates.  For presorted DISTINCT
     * aggregates an extra step must be added to remove duplicate consecutive
     * inputs.
     *
     * Note that by construction, if there is a DISTINCT clause then the ORDER
     * BY clause is a prefix of it (see transformDistinctClause).
     */
    if AGGKIND_IS_ORDERED_SET((*aggref).aggkind) {
        sortlist = NIL;
        numDistinctCols = 0;
        numSortCols = numDistinctCols;
        (*pertrans).aggsortrequired = false;
    } else if (*aggref).aggpresorted && (*aggref).aggdistinct.is_null() {
        sortlist = NIL;
        numDistinctCols = 0;
        numSortCols = numDistinctCols;
        (*pertrans).aggsortrequired = false;
    } else if !(*aggref).aggdistinct.is_null() {
        sortlist = (*aggref).aggdistinct;
        numDistinctCols = list_length(sortlist);
        numSortCols = numDistinctCols;
        Assert!(numSortCols >= list_length((*aggref).aggorder));
        (*pertrans).aggsortrequired = !(*aggref).aggpresorted;
    } else {
        sortlist = (*aggref).aggorder;
        numSortCols = list_length(sortlist);
        numDistinctCols = 0;
        (*pertrans).aggsortrequired = numSortCols > 0;
    }

    (*pertrans).numSortCols = numSortCols;
    (*pertrans).numDistinctCols = numDistinctCols;

    /*
     * If we have either sorting or filtering to do, create a tupledesc and
     * slot corresponding to the aggregated inputs (including sort
     * expressions) of the agg.
     */
    if numSortCols > 0 || !(*aggref).aggfilter.is_null() {
        (*pertrans).sortdesc = ExecTypeFromTL((*aggref).args);
        (*pertrans).sortslot =
            ExecInitExtraTupleSlot(estate, (*pertrans).sortdesc, &raw const TTSOpsMinimalTuple);
    }

    if numSortCols > 0 {
        /*
         * We don't implement DISTINCT or ORDER BY aggs in the HASHED case
         * (yet)
         */
        Assert!((*aggstate).aggstrategy != AGG_HASHED && (*aggstate).aggstrategy != AGG_MIXED);

        /* ORDER BY aggregates are not supported with partial aggregation */
        Assert!(!DO_AGGSPLIT_COMBINE((*aggstate).aggsplit));

        /* If we have only one input, we need its len/byval info. */
        if numInputs == 1 {
            get_typlenbyval(
                *inputTypes.offset(numDirectArgs as isize),
                &raw mut (*pertrans).inputtypeLen,
                &raw mut (*pertrans).inputtypeByVal,
            );
        }

        if numDistinctCols > 1 {
            /*
             * With more than one DISTINCT column we'll need an extra slot to
             * store the prior values.  Note that this can happen even with a
             * single input, since the aggregate's ORDER BY may list the same
             * argument more than once with different sort operators.
             */
            (*pertrans).uniqslot =
                ExecInitExtraTupleSlot(estate, (*pertrans).sortdesc, &raw const TTSOpsMinimalTuple);
        }

        /* Extract the sort information for use later */
        /* the int count is converted to size_t */
        (*pertrans).sortColIdx =
            palloc((numSortCols as Size).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
        (*pertrans).sortOperators =
            palloc((numSortCols as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        (*pertrans).sortCollations =
            palloc((numSortCols as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        (*pertrans).sortNullsFirst =
            palloc((numSortCols as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

        i = 0;
        foreach!(lc, sortlist, {
            let sortcl: *mut SortGroupClause = *lfirst(lc) as *mut SortGroupClause;
            let tle: *mut TargetEntry = get_sortgroupclause_tle(sortcl, (*aggref).args);

            /* the parser should have made sure of this */
            Assert!(OidIsValid((*sortcl).sortop));

            *(*pertrans).sortColIdx.offset(i as isize) = (*tle).resno;
            *(*pertrans).sortOperators.offset(i as isize) = (*sortcl).sortop;
            *(*pertrans).sortCollations.offset(i as isize) =
                exprCollation((*tle).expr as *mut Node);
            *(*pertrans).sortNullsFirst.offset(i as isize) = (*sortcl).nulls_first;
            i += 1;
        });
        Assert!(i == numSortCols);
    }

    if !(*aggref).aggdistinct.is_null() {
        let ops: *mut Oid;

        Assert!(numArguments > 0);
        Assert!(list_length((*aggref).aggdistinct) == numDistinctCols);

        /* the int count is converted to size_t */
        ops = palloc((numDistinctCols as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;

        i = 0;
        foreach!(lc, (*aggref).aggdistinct, {
            *ops.offset(i as isize) = (*(*lfirst(lc) as *mut SortGroupClause)).eqop;
            i += 1;
        });

        /* lookup / build the necessary comparators */
        if numDistinctCols == 1 {
            fmgr_info(get_opcode(*ops.offset(0)), &raw mut (*pertrans).equalfnOne);
        } else {
            (*pertrans).equalfnMulti = execTuplesMatchPrepare(
                (*pertrans).sortdesc,
                numDistinctCols,
                (*pertrans).sortColIdx,
                ops,
                (*pertrans).sortCollations,
                &raw mut (*aggstate).ss.ps,
            );
        }
        pfree(ops as *mut c_void);
    }

    /* the int count is converted to size_t */
    (*pertrans).sortstates = palloc0_array::<*mut Tuplesortstate>(numGroupingSets as Size);
}

unsafe fn GetAggInitVal(textInitVal: Datum, transtype: Oid) -> Datum {
    /* uninitialized in the C; set by getTypeInputInfo */
    let mut typinput: Oid = InvalidOid;
    let mut typioparam: Oid = InvalidOid;
    let strInitVal: *mut c_char;
    let initVal: Datum;

    getTypeInputInfo(transtype, &raw mut typinput, &raw mut typioparam);
    strInitVal = TextDatumGetCString(textInitVal);
    initVal = OidInputFunctionCall(typinput, strInitVal, typioparam, -1);
    pfree(strInitVal as *mut c_void);
    initVal
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecEndAgg(node: *mut AggState) {
    let outerPlan: *mut PlanState;
    let mut transno: c_int;
    let numGroupingSets: c_int = Max((*node).maxsets, 1);
    let mut setno: c_int;

    /*
     * When ending a parallel worker, copy the statistics gathered by the
     * worker back into shared memory so that it can be picked up by the main
     * process to report in EXPLAIN ANALYZE.
     */
    if !(*node).shared_info.is_null() && IsParallelWorker() {
        let si: *mut AggregateInstrumentation;

        Assert!(ParallelWorkerNumber < (*(*node).shared_info).num_workers);
        /* &node->shared_info->sinstrument[ParallelWorkerNumber], through the flexible array member */
        si = (&raw mut (*(*node).shared_info).sinstrument)
            .cast::<AggregateInstrumentation>()
            .offset(ParallelWorkerNumber as isize);
        (*si).hash_batches_used = (*node).hash_batches_used;
        (*si).hash_disk_used = (*node).hash_disk_used;
        (*si).hash_mem_peak = (*node).hash_mem_peak;
    }

    /* Make sure we have closed any open tuplesorts */

    if !(*node).sort_in.is_null() {
        tuplesort_end((*node).sort_in);
    }
    if !(*node).sort_out.is_null() {
        tuplesort_end((*node).sort_out);
    }

    hashagg_reset_spill_state(node);

    /* Release hash tables too */
    if !(*node).hash_metacxt.is_null() {
        MemoryContextDelete((*node).hash_metacxt);
        (*node).hash_metacxt = null_mut();
    }
    if !(*node).hash_tuplescxt.is_null() {
        MemoryContextDelete((*node).hash_tuplescxt);
        (*node).hash_tuplescxt = null_mut();
    }

    transno = 0;
    while transno < (*node).numtrans {
        let pertrans: AggStatePerTrans = (*node).pertrans.offset(transno as isize);

        setno = 0;
        while setno < numGroupingSets {
            if !(*(*pertrans).sortstates.offset(setno as isize)).is_null() {
                tuplesort_end(*(*pertrans).sortstates.offset(setno as isize));
            }
            setno += 1;
        }
        transno += 1;
    }

    /* And ensure any agg shutdown callbacks have been called */
    setno = 0;
    while setno < numGroupingSets {
        ReScanExprContext(*(*node).aggcontexts.offset(setno as isize));
        setno += 1;
    }
    if !(*node).hashcontext.is_null() {
        ReScanExprContext((*node).hashcontext);
    }

    outerPlan = outerPlanState(node);
    ExecEndNode(outerPlan);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReScanAgg(node: *mut AggState) {
    let econtext: *mut ExprContext = (*node).ss.ps.ps_ExprContext;
    let outerPlan: *mut PlanState = outerPlanState(node);
    let aggnode: *mut Agg = (*node).ss.ps.plan as *mut Agg;
    let mut transno: c_int;
    let numGroupingSets: c_int = Max((*node).maxsets, 1);
    let mut setno: c_int;

    (*node).agg_done = false;

    if (*node).aggstrategy == AGG_HASHED {
        /*
         * In the hashed case, if we haven't yet built the hash table then we
         * can just return; nothing done yet, so nothing to undo. If subnode's
         * chgParam is not NULL then it will be re-scanned by ExecProcNode,
         * else no reason to re-scan it at all.
         */
        if !(*node).table_filled {
            return;
        }

        /*
         * If we do have the hash table, and it never spilled, and the subplan
         * does not have any parameter changes, and none of our own parameter
         * changes affect input expressions of the aggregated functions, then
         * we can just rescan the existing hash table; no need to build it
         * again.
         */
        if (*outerPlan).chgParam.is_null()
            && !(*node).hash_ever_spilled
            && !bms_overlap((*node).ss.ps.chgParam, (*aggnode).aggParams)
        {
            ResetTupleHashIterator(
                (*(*node).perhash.offset(0)).hashtable,
                &raw mut (*(*node).perhash.offset(0)).hashiter,
            );
            select_current_set(node, 0, true);
            return;
        }
    }

    /* Make sure we have closed any open tuplesorts */
    transno = 0;
    while transno < (*node).numtrans {
        setno = 0;
        while setno < numGroupingSets {
            let pertrans: AggStatePerTrans = (*node).pertrans.offset(transno as isize);

            if !(*(*pertrans).sortstates.offset(setno as isize)).is_null() {
                tuplesort_end(*(*pertrans).sortstates.offset(setno as isize));
                *(*pertrans).sortstates.offset(setno as isize) = null_mut();
            }
            setno += 1;
        }
        transno += 1;
    }

    /*
     * We don't need to ReScanExprContext the output tuple context here;
     * ExecReScan already did it. But we do need to reset our per-grouping-set
     * contexts, which may have transvalues stored in them. (We use rescan
     * rather than just reset because transfns may have registered callbacks
     * that need to be run now.) For the AGG_HASHED case, see below.
     */

    setno = 0;
    while setno < numGroupingSets {
        ReScanExprContext(*(*node).aggcontexts.offset(setno as isize));
        setno += 1;
    }

    /* Release first tuple of group, if we have made a copy */
    if !(*node).grp_firstTuple.is_null() {
        heap_freetuple((*node).grp_firstTuple);
        (*node).grp_firstTuple = null_mut();
    }
    ExecClearTuple((*node).ss.ss_ScanTupleSlot);

    /* Forget current agg values */
    /* the int numaggs is converted to size_t */
    MemSet(
        (*econtext).ecxt_aggvalues,
        0,
        size_of::<Datum>().wrapping_mul((*node).numaggs as Size),
    );
    MemSet(
        (*econtext).ecxt_aggnulls,
        0,
        size_of::<bool>().wrapping_mul((*node).numaggs as Size),
    );

    /*
     * With AGG_HASHED/MIXED, the hash table is allocated in a sub-context of
     * the hashcontext. This used to be an issue, but now, resetting a context
     * automatically deletes sub-contexts too.
     */
    if (*node).aggstrategy == AGG_HASHED || (*node).aggstrategy == AGG_MIXED {
        hashagg_reset_spill_state(node);

        (*node).hash_ever_spilled = false;
        (*node).hash_spill_mode = false;
        (*node).hash_ngroups_current = 0;

        ReScanExprContext((*node).hashcontext);
        /* Rebuild empty hash table(s) */
        build_hash_tables(node);
        (*node).table_filled = false;
        /* iterator will be reset when the table is filled */

        hashagg_recompile_expressions(node, false, false);
    }

    if (*node).aggstrategy != AGG_HASHED {
        /*
         * Reset the per-group state (in particular, mark transvalues null)
         */
        setno = 0;
        while setno < numGroupingSets {
            MemSet(
                *(*node).pergroups.offset(setno as isize),
                0,
                size_of::<AggStatePerGroupData>().wrapping_mul((*node).numaggs as Size),
            );
            setno += 1;
        }

        /* reset to phase 1 */
        initialize_phase(node, 1);

        (*node).input_done = false;
        (*node).projected_set = -1;
    }

    if (*outerPlan).chgParam.is_null() {
        ExecReScan(outerPlan);
    }
}

/***********************************************************************
 * API exposed to aggregate functions
 ***********************************************************************/

/*
 * AggCheckCallContext - test if a SQL function is being called as an aggregate
 *
 * The transition and/or final functions of an aggregate may want to verify
 * that they are being called as aggregates, rather than as plain SQL
 * functions.  They should use this function to do so.  The return value
 * is nonzero if being called as an aggregate, or zero if not.  (Specific
 * nonzero values are AGG_CONTEXT_AGGREGATE or AGG_CONTEXT_WINDOW, but more
 * values could conceivably appear in future.)
 *
 * If aggcontext isn't NULL, the function also stores at *aggcontext the
 * identity of the memory context that aggregate transition values are being
 * stored in.  Note that the same aggregate call site (flinfo) may be called
 * interleaved on different transition values in different contexts, so it's
 * not kosher to cache aggcontext under fn_extra.  It is, however, kosher to
 * cache it in the transvalue itself (for internal-type transvalues).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AggCheckCallContext(
    fcinfo: FunctionCallInfo,
    aggcontext: *mut MemoryContext,
) -> c_int {
    if !(*fcinfo).context.is_null() && IsA((*fcinfo).context, T_AggState) {
        if !aggcontext.is_null() {
            let aggstate: *mut AggState = (*fcinfo).context as *mut AggState;
            let cxt: *mut ExprContext = (*aggstate).curaggcontext;

            *aggcontext = (*cxt).ecxt_per_tuple_memory;
        }
        return AGG_CONTEXT_AGGREGATE;
    }
    if !(*fcinfo).context.is_null() && IsA((*fcinfo).context, T_WindowAggState) {
        if !aggcontext.is_null() {
            *aggcontext = (*((*fcinfo).context as *mut WindowAggState)).curaggcontext;
        }
        return AGG_CONTEXT_WINDOW;
    }

    /* this is just to prevent "uninitialized variable" warnings */
    if !aggcontext.is_null() {
        *aggcontext = null_mut();
    }
    0
}

/*
 * AggGetAggref - allow an aggregate support function to get its Aggref
 *
 * If the function is being called as an aggregate support function,
 * return the Aggref node for the aggregate call.  Otherwise, return NULL.
 *
 * Aggregates sharing the same inputs and transition functions can get
 * merged into a single transition calculation.  If the transition function
 * calls AggGetAggref, it will get some one of the Aggrefs for which it is
 * executing.  It must therefore not pay attention to the Aggref fields that
 * relate to the final function, as those are indeterminate.  But if a final
 * function calls AggGetAggref, it will get a precise result.
 *
 * Note that if an aggregate is being used as a window function, this will
 * return NULL.  We could provide a similar function to return the relevant
 * WindowFunc node in such cases, but it's not needed yet.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AggGetAggref(fcinfo: FunctionCallInfo) -> *mut Aggref {
    if !(*fcinfo).context.is_null() && IsA((*fcinfo).context, T_AggState) {
        let aggstate: *mut AggState = (*fcinfo).context as *mut AggState;
        let curperagg: AggStatePerAgg;
        let curpertrans: AggStatePerTrans;

        /* check curperagg (valid when in a final function) */
        curperagg = (*aggstate).curperagg;

        if !curperagg.is_null() {
            return (*curperagg).aggref;
        }

        /* check curpertrans (valid when in a transition function) */
        curpertrans = (*aggstate).curpertrans;

        if !curpertrans.is_null() {
            return (*curpertrans).aggref;
        }
    }
    null_mut()
}

/*
 * AggGetTempMemoryContext - fetch short-term memory context for aggregates
 *
 * This is useful in agg final functions; the context returned is one that
 * the final function can safely reset as desired.  This isn't useful for
 * transition functions, since the context returned MAY (we don't promise)
 * be the same as the context those are called in.
 *
 * As above, this is currently not useful for aggs called as window functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AggGetTempMemoryContext(fcinfo: FunctionCallInfo) -> MemoryContext {
    if !(*fcinfo).context.is_null() && IsA((*fcinfo).context, T_AggState) {
        let aggstate: *mut AggState = (*fcinfo).context as *mut AggState;

        return (*(*aggstate).tmpcontext).ecxt_per_tuple_memory;
    }
    null_mut()
}

/*
 * AggStateIsShared - find out whether transition state is shared
 *
 * If the function is being called as an aggregate support function,
 * return true if the aggregate's transition state is shared across
 * multiple aggregates, false if it is not.
 *
 * Returns true if not called as an aggregate support function.
 * This is intended as a conservative answer, ie "no you'd better not
 * scribble on your input".  In particular, will return true if the
 * aggregate is being used as a window function, which is a scenario
 * in which changing the transition state is a bad idea.  We might
 * want to refine the behavior for the window case in future.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AggStateIsShared(fcinfo: FunctionCallInfo) -> bool {
    if !(*fcinfo).context.is_null() && IsA((*fcinfo).context, T_AggState) {
        let aggstate: *mut AggState = (*fcinfo).context as *mut AggState;
        let curperagg: AggStatePerAgg;
        let curpertrans: AggStatePerTrans;

        /* check curperagg (valid when in a final function) */
        curperagg = (*aggstate).curperagg;

        if !curperagg.is_null() {
            return (*(*aggstate).pertrans.offset((*curperagg).transno as isize)).aggshared;
        }

        /* check curpertrans (valid when in a transition function) */
        curpertrans = (*aggstate).curpertrans;

        if !curpertrans.is_null() {
            return (*curpertrans).aggshared;
        }
    }
    true
}

/*
 * AggRegisterCallback - register a cleanup callback for an aggregate
 *
 * This is useful for aggs to register shutdown callbacks, which will ensure
 * that non-memory resources are freed.  The callback will occur just before
 * the associated aggcontext (as returned by AggCheckCallContext) is reset,
 * either between groups or as a result of rescanning the query.  The callback
 * will NOT be called on error paths.  The typical use-case is for freeing of
 * tuplestores or tuplesorts maintained in aggcontext, or pins held by slots
 * created by the agg functions.  (The callback will not be called until after
 * the result of the finalfn is no longer needed, so it's safe for the finalfn
 * to return data that will be freed by the callback.)
 *
 * As above, this is currently not useful for aggs called as window functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AggRegisterCallback(
    fcinfo: FunctionCallInfo,
    func: ExprContextCallbackFunction,
    arg: Datum,
) {
    pg_func!(AggRegisterCallback);
    if !(*fcinfo).context.is_null() && IsA((*fcinfo).context, T_AggState) {
        let aggstate: *mut AggState = (*fcinfo).context as *mut AggState;
        let cxt: *mut ExprContext = (*aggstate).curaggcontext;

        RegisterExprContextCallback(cxt, func, arg);

        return;
    }
    elog!(
        ERROR,
        "aggregate function cannot register a callback in this context"
    );
}

/* ----------------------------------------------------------------
 *						Parallel Query Support
 * ----------------------------------------------------------------
 */

/* ----------------------------------------------------------------
 *		ExecAggEstimate
 *
 *		Estimate space required to propagate aggregate statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAggEstimate(node: *mut AggState, pcxt: *mut ParallelContext) {
    let mut size: Size;

    /* don't need this if not instrumenting or no workers */
    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    /* the int nworkers is converted to size_t */
    size = mul_size(
        (*pcxt).nworkers as Size,
        size_of::<AggregateInstrumentation>(),
    );
    size = add_size(size, offset_of!(SharedAggInfo, sinstrument));
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
}

/* ----------------------------------------------------------------
 *		ExecAggInitializeDSM
 *
 *		Initialize DSM space for aggregate statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAggInitializeDSM(node: *mut AggState, pcxt: *mut ParallelContext) {
    let size: Size;

    /* don't need this if not instrumenting or no workers */
    if (*node).ss.ps.instrument.is_null() || (*pcxt).nworkers == 0 {
        return;
    }

    /* the int nworkers is converted to size_t */
    size = offset_of!(SharedAggInfo, sinstrument).wrapping_add(
        ((*pcxt).nworkers as Size).wrapping_mul(size_of::<AggregateInstrumentation>()),
    );
    (*node).shared_info = shm_toc_allocate((*pcxt).toc, size) as *mut SharedAggInfo;
    /* ensure any unfilled slots will contain zeroes */
    memset((*node).shared_info as *mut c_void, 0, size);
    (*(*node).shared_info).num_workers = (*pcxt).nworkers;
    /* the int plan_node_id is converted to the uint64 key */
    shm_toc_insert(
        (*pcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        (*node).shared_info as *mut c_void,
    );
}

/* ----------------------------------------------------------------
 *		ExecAggInitializeWorker
 *
 *		Attach worker to DSM space for aggregate statistics.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAggInitializeWorker(
    node: *mut AggState,
    pwcxt: *mut ParallelWorkerContext,
) {
    (*node).shared_info = shm_toc_lookup(
        (*pwcxt).toc,
        (*(*node).ss.ps.plan).plan_node_id as uint64,
        true,
    ) as *mut SharedAggInfo;
}

/* ----------------------------------------------------------------
 *		ExecAggRetrieveInstrumentation
 *
 *		Transfer aggregate statistics from DSM to private memory.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAggRetrieveInstrumentation(node: *mut AggState) {
    let size: Size;
    let si: *mut SharedAggInfo;

    if (*node).shared_info.is_null() {
        return;
    }

    /* the int num_workers is converted to size_t */
    size = offset_of!(SharedAggInfo, sinstrument).wrapping_add(
        ((*(*node).shared_info).num_workers as Size)
            .wrapping_mul(size_of::<AggregateInstrumentation>()),
    );
    si = palloc(size) as *mut SharedAggInfo;
    memcpy(
        si as *mut c_void,
        (*node).shared_info as *const c_void,
        size,
    );
    (*node).shared_info = si;
}
