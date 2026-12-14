/*-------------------------------------------------------------------------
 *
 * tuplesort.rs
 *	  Generalized tuple sorting routines.
 *
 * This module provides a generalized facility for tuple sorting, which can be
 * applied to different kinds of sortable objects.  Implementation of
 * the particular sorting variants is given in tuplesortvariants.c.
 * This module works efficiently for both small and large amounts
 * of data.  Small amounts are sorted in-memory.  Large amounts are
 * sorted using temporary files and a standard external sort
 * algorithm.
 *
 * See Knuth, volume 3, for more than you want to know about external
 * sorting algorithms.  The algorithm we use is a balanced k-way merge.
 * Before PostgreSQL 15, we used the polyphase merge algorithm (Knuth's
 * Algorithm 5.4.2D), but with modern hardware, a straightforward balanced
 * merge is better.  Knuth is assuming that tape drives are expensive
 * beasts, and in particular that there will always be many more runs than
 * tape drives.  The polyphase merge algorithm was good at keeping all the
 * tape drives busy, but in our implementation a "tape drive" doesn't cost
 * much more than a few Kb of memory buffers, so we can afford to have
 * lots of them.  In particular, if we can have as many tape drives as
 * sorted runs, we can eliminate any repeated I/O at all.
 *
 * Historically, we divided the input into sorted runs using replacement
 * selection, in the form of a priority tree implemented as a heap
 * (essentially Knuth's Algorithm 5.2.3H), but now we always use quicksort
 * or radix sort for run generation.
 *
 * The approximate amount of memory allowed for any one sort operation
 * is specified in kilobytes by the caller (most pass work_mem).  Initially,
 * we absorb tuples and simply store them in an unsorted array as long as
 * we haven't exceeded workMem.  If we reach the end of the input without
 * exceeding workMem, we sort the array in memory and subsequently return
 * tuples just by scanning the tuple array sequentially.  If we do exceed
 * workMem, we begin to emit tuples into sorted runs in temporary tapes.
 * When tuples are dumped in batch after in-memory sorting, we begin a new run
 * with a new output tape.  If we reach the max number of tapes, we write
 * subsequent runs on the existing tapes in a round-robin fashion.  We will
 * need multiple merge passes to finish the merge in that case.  After the
 * end of the input is reached, we dump out remaining tuples in memory into
 * a final run, then merge the runs.
 *
 * When merging runs, we use a heap containing just the frontmost tuple from
 * each source run; we repeatedly output the smallest tuple and replace it
 * with the next tuple from its source tape (if any).  When the heap empties,
 * the merge is complete.  The basic merge algorithm thus needs very little
 * memory --- only M tuples for an M-way merge, and M is constrained to a
 * small number.  However, we can still make good use of our full workMem
 * allocation by pre-reading additional blocks from each source tape.  Without
 * prereading, our access pattern to the temporary file would be very erratic;
 * on average we'd read one block from each of M source tapes during the same
 * time that we're writing M blocks to the output tape, so there is no
 * sequentiality of access at all, defeating the read-ahead methods used by
 * most Unix kernels.  Worse, the output tape gets written into a very random
 * sequence of blocks of the temp file, ensuring that things will be even
 * worse when it comes time to read that tape.  A straightforward merge pass
 * thus ends up doing a lot of waiting for disk seeks.  We can improve matters
 * by prereading from each source tape sequentially, loading about workMem/M
 * bytes from each tape in turn, and making the sequential blocks immediately
 * available for reuse.  This approach helps to localize both read and write
 * accesses.  The pre-reading is handled by logtape.c, we just tell it how
 * much memory to use for the buffers.
 *
 * In the current code we determine the number of input tapes M on the basis
 * of workMem: we want workMem/M to be large enough that we read a fair
 * amount of data each time we read from a tape, so as to maintain the
 * locality of access described above.  Nonetheless, with large workMem we
 * can have many tapes.  The logical "tapes" are implemented by logtape.c,
 * which avoids space wastage by recycling disk space as soon as each block
 * is read from its "tape".
 *
 * When the caller requests random access to the sort result, we form
 * the final sorted run on a logical tape which is then "frozen", so
 * that we can access it randomly.  When the caller does not need random
 * access, we return from tuplesort_performsort() as soon as we are down
 * to one run per logical tape.  The final merge is then performed
 * on-the-fly as the caller repeatedly calls tuplesort_getXXX; this
 * saves one cycle of writing all the data out to disk and reading it in.
 *
 * This module supports parallel sorting.  Parallel sorts involve coordination
 * among one or more worker processes, and a leader process, each with its own
 * tuplesort state.  The leader process (or, more accurately, the
 * Tuplesortstate associated with a leader process) creates a full tapeset
 * consisting of worker tapes with one run to merge; a run for every
 * worker process.  This is then merged.  Worker processes are guaranteed to
 * produce exactly one output run from their partial input.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/sort/tuplesort.rs
 *
 * Ported from tuplesort.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::INT_MAX;
use pg_sys::*;

use crate::tuplesortvariants::{
    HEAP_PLAN_ANY, HEAP_PLAN_INT4, HEAP_PLAN_INT8, HeapSortPlan, comparetup_datum,
    comparetup_datum_inline, comparetup_datum_unsigned_inline, comparetup_heap,
    comparetup_heap_inline, comparetup_heap_plan, comparetup_heap_tiebreak,
    comparetup_heap_tiebreak_inline, comparetup_heap_tiebreak_plan, comparetup_index_btree,
    comparetup_index_btree_inline, comparetup_index_btree_unsigned_inline, heap_sort_plan,
};

pg_check_decl!(tuplesort_begin_common(_, _, _));
pg_check_decl!(tuplesort_set_bound(_, _));
pg_check_decl!(tuplesort_used_bound(_));
pg_check_decl!(tuplesort_end(_));
pg_check_decl!(tuplesort_reset(_));
pg_check_decl!(tuplesort_puttuple_common(_, _, _, _));
pg_check_decl!(tuplesort_performsort(_));
pg_check_decl!(tuplesort_gettuple_common(_, _, _));
pg_check_decl!(tuplesort_skiptuples(_, _, _));
pg_check_decl!(tuplesort_merge_order(_));
pg_check_decl!(tuplesort_rescan(_));
pg_check_decl!(tuplesort_markpos(_));
pg_check_decl!(tuplesort_restorepos(_));
pg_check_decl!(tuplesort_get_stats(_, _));
pg_check_decl!(tuplesort_method_name(_));
pg_check_decl!(tuplesort_space_type_name(_));
pg_check_decl!(tuplesort_readtup_alloc(_, _));
pg_check_decl!(tuplesort_estimate_shared(_));
pg_check_decl!(tuplesort_initialize_shared(_, _, _));
pg_check_decl!(tuplesort_attach_shared(_, _));
pg_check_decl!(ssup_datum_unsigned_cmp(_, _, _));
pg_check_decl!(ssup_datum_signed_cmp(_, _, _));
pg_check_decl!(ssup_datum_int32_cmp(_, _, _));

/*
 * Initial size of memtuples array.  This must be more than
 * ALLOCSET_SEPARATE_THRESHOLD; see comments in grow_memtuples().  Clamp at
 * 1024 elements to avoid excessive reallocs.
 *
 * #define INITIAL_MEMTUPSIZE Max(1024, \
 *	ALLOCSET_SEPARATE_THRESHOLD / sizeof(SortTuple) + 1)
 *
 * The usual arithmetic conversions give the expression the type size_t.
 */
const INITIAL_MEMTUPSIZE: Size = {
    let x: Size = 1024;
    let y: Size = ALLOCSET_SEPARATE_THRESHOLD as Size / size_of::<SortTuple>() + 1;
    if x > y { x } else { y }
};

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut trace_sort: bool = false;

/* trace_sort has the type utils/guc.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [&raw mut pg_sys::trace_sort, &raw mut trace_sort];
    }
};

#[cfg(DEBUG_BOUNDED_SORT)]
#[unsafe(no_mangle)]
pub static mut optimize_bounded_sort: bool = true;

/*
 * During merge, we use a pre-allocated set of fixed-size slots to hold
 * tuples.  To avoid palloc/pfree overhead.
 *
 * Merge doesn't require a lot of memory, so we can afford to waste some,
 * by using gratuitously-sized slots.  If a tuple is larger than 1 kB, the
 * palloc() overhead is not significant anymore.
 *
 * 'nextfree' is valid when this chunk is in the free list.  When in use, the
 * slot holds a tuple.
 */
const SLAB_SLOT_SIZE: c_int = 1024;

#[repr(C)]
union SlabSlot {
    nextfree: *mut SlabSlot,
    buffer: [c_char; SLAB_SLOT_SIZE as usize],
}

/*
 * Possible states of a Tuplesort object.  These denote the states that
 * persist between calls of Tuplesort routines.
 */
type TupSortStatus = c_uint;
const TSS_INITIAL: TupSortStatus = 0; /* Loading tuples; still within memory limit */
const TSS_BOUNDED: TupSortStatus = 1; /* Loading tuples into bounded-size heap */
const TSS_BUILDRUNS: TupSortStatus = 2; /* Loading tuples; writing to tape */
const TSS_SORTEDINMEM: TupSortStatus = 3; /* Sort completed entirely in memory */
const TSS_SORTEDONTAPE: TupSortStatus = 4; /* Sort completed, final run is on tape */
const TSS_FINALMERGE: TupSortStatus = 5; /* Performing final merge on-the-fly */

/*
 * Parameters for calculation of number of tapes to use --- see inittapes()
 * and tuplesort_merge_order().
 *
 * In this calculation we assume that each tape will cost us about 1 blocks
 * worth of buffer space.  This ignores the overhead of all the other data
 * structures needed for each tape, but it's probably close enough.
 *
 * MERGE_BUFFER_SIZE is how much buffer space we'd like to allocate for each
 * input tape, for pre-reading (see discussion at top of file).  This is *in
 * addition to* the 1 block already included in TAPE_BUFFER_OVERHEAD.
 */
const MINORDER: c_int = 6; /* minimum merge order */
const MAXORDER: c_int = 500; /* maximum merge order */
const TAPE_BUFFER_OVERHEAD: c_int = BLCKSZ;
const MERGE_BUFFER_SIZE: c_int = BLCKSZ * 32;

/*
 * Private state of a Tuplesort operation.
 *
 * utils/tuplesort.h declares struct Tuplesortstate without defining it; it
 * is opaque in the bindings and shadowed here.  Exported functions take and
 * return pg_sys::Tuplesortstate and convert the pointer.
 */
#[repr(C)]
struct Tuplesortstate {
    base: TuplesortPublic,
    status: TupSortStatus, /* enumerated value as shown above */
    bounded: bool,         /* did caller specify a maximum number of
                            * tuples to return? */
    boundUsed: bool, /* true if we made use of a bounded heap */
    bound: c_int,    /* if bounded, the maximum number of tuples */
    tupleMem: int64, /* memory consumed by individual tuples.
                      * storing this separately from what we track
                      * in availMem allows us to subtract the
                      * memory consumed by all tuples when dumping
                      * tuples to tape */
    availMem: int64,   /* remaining memory available, in bytes */
    allowedMem: int64, /* total memory allowed, in bytes */
    maxTapes: c_int,   /* max number of input tapes to merge in each
                        * pass */
    maxSpace: int64, /* maximum amount of space occupied among sort
                      * of groups, either in-memory or on-disk */
    isMaxSpaceDisk: bool,          /* true when maxSpace tracks on-disk space,
                                    * false means in-memory */
    maxSpaceStatus: TupSortStatus, /* sort status when maxSpace was reached */
    tapeset: *mut LogicalTapeSet,  /* logtape.c object for tapes in a temp file */

    /*
     * This array holds the tuples now in sort memory.  If we are in state
     * INITIAL, the tuples are in no particular order; if we are in state
     * SORTEDINMEM, the tuples are in final sorted order; in states BUILDRUNS
     * and FINALMERGE, the tuples are organized in "heap" order per Algorithm
     * H.  In state SORTEDONTAPE, the array is not used.
     */
    memtuples: *mut SortTuple, /* array of SortTuple structs */
    memtupcount: c_int,        /* number of tuples currently present */
    memtupsize: c_int,         /* allocated length of memtuples array */
    growmemtuples: bool,       /* memtuples' growth still underway? */

    /*
     * Memory for tuples is sometimes allocated using a simple slab allocator,
     * rather than with palloc().  Currently, we switch to slab allocation
     * when we start merging.  Merging only needs to keep a small, fixed
     * number of tuples in memory at any time, so we can avoid the
     * palloc/pfree overhead by recycling a fixed number of fixed-size slots
     * to hold the tuples.
     *
     * For the slab, we use one large allocation, divided into SLAB_SLOT_SIZE
     * slots.  The allocation is sized to have one slot per tape, plus one
     * additional slot.  We need that many slots to hold all the tuples kept
     * in the heap during merge, plus the one we have last returned from the
     * sort, with tuplesort_gettuple.
     *
     * Initially, all the slots are kept in a linked list of free slots.  When
     * a tuple is read from a tape, it is put to the next available slot, if
     * it fits.  If the tuple is larger than SLAB_SLOT_SIZE, it is palloc'd
     * instead.
     *
     * When we're done processing a tuple, we return the slot back to the free
     * list, or pfree() if it was palloc'd.  We know that a tuple was
     * allocated from the slab, if its pointer value is between
     * slabMemoryBegin and -End.
     *
     * When the slab allocator is used, the USEMEM/LACKMEM mechanism of
     * tracking memory usage is not used.
     */
    slabAllocatorUsed: bool,

    slabMemoryBegin: *mut c_char, /* beginning of slab memory arena */
    slabMemoryEnd: *mut c_char,   /* end of slab memory arena */
    slabFreeHead: *mut SlabSlot,  /* head of free list */

    /* Memory used for input and output tape buffers. */
    tape_buffer_mem: usize,

    /*
     * When we return a tuple to the caller in tuplesort_gettuple_XXX, that
     * came from a tape (that is, in TSS_SORTEDONTAPE or TSS_FINALMERGE
     * modes), we remember the tuple in 'lastReturnedTuple', so that we can
     * recycle the memory on next gettuple call.
     */
    lastReturnedTuple: *mut c_void,

    /*
     * While building initial runs, this is the current output run number.
     * Afterwards, it is the number of initial runs we made.
     */
    currentRun: c_int,

    /*
     * Logical tapes, for merging.
     *
     * The initial runs are written in the output tapes.  In each merge pass,
     * the output tapes of the previous pass become the input tapes, and new
     * output tapes are created as needed.  When nInputTapes equals
     * nInputRuns, there is only one merge pass left.
     */
    inputTapes: *mut *mut LogicalTape,
    nInputTapes: c_int,
    nInputRuns: c_int,

    outputTapes: *mut *mut LogicalTape,
    nOutputTapes: c_int,
    nOutputRuns: c_int,

    destTape: *mut LogicalTape, /* current output tape */

    /*
     * These variables are used after completion of sorting to keep track of
     * the next tuple to return.  (In the tape case, the tape's current read
     * position is also critical state.)
     */
    result_tape: *mut LogicalTape, /* actual tape of finished output */
    current: c_int,                /* array index (only used if SORTEDINMEM) */
    eof_reached: bool,             /* reached EOF (needed for cursors) */

    /* markpos_xxx holds marked position for mark and restore */
    markpos_block: int64,  /* tape block# (only used if SORTEDONTAPE) */
    markpos_offset: c_int, /* saved "current", or offset in tape block */
    markpos_eof: bool,     /* saved "eof_reached" */

    /*
     * These variables are used during parallel sorting.
     *
     * worker is our worker identifier.  Follows the general convention that
     * -1 value relates to a leader tuplesort, and values >= 0 worker
     * tuplesorts. (-1 can also be a serial tuplesort.)
     *
     * shared is mutable shared memory state, which is used to coordinate
     * parallel sorts.
     *
     * nParticipants is the number of worker Tuplesortstates known by the
     * leader to have actually been launched, which implies that they must
     * finish a run that the leader needs to merge.  Typically includes a
     * worker state held by the leader process itself.  Set in the leader
     * Tuplesortstate only.
     */
    worker: c_int,
    shared: *mut Sharedsort,
    nParticipants: c_int,

    /*
     * Additional state for managing "abbreviated key" sortsupport routines
     * (which currently may be used by all cases except the hash index case).
     * Tracks the intervals at which the optimization's effectiveness is
     * tested.
     */
    abbrevNext: int64, /* Tuple # at which to next check
                        * applicability */

    /*
     * Resource snapshot for time of sort start.
     */
    ru_start: PGRUsage,
}

/*
 * Private mutable state of tuplesort-parallel-operation.  This is allocated
 * in shared memory.
 *
 * Opaque in the bindings (utils/tuplesort.h only declares it) and shadowed
 * here, as Tuplesortstate is.
 */
#[repr(C)]
struct Sharedsort {
    /* mutex protects all fields prior to tapes */
    mutex: slock_t,

    /*
     * currentWorker generates ordinal identifier numbers for parallel sort
     * workers.  These start from 0, and are always gapless.
     *
     * Workers increment workersFinished to indicate having finished.  If this
     * is equal to state.nParticipants within the leader, leader is ready to
     * merge worker runs.
     */
    currentWorker: c_int,
    workersFinished: c_int,

    /* Temporary file space */
    fileset: SharedFileSet,

    /* Size of tapes flexible array */
    nTapes: c_int,

    /*
     * Tapes array used by workers to report back information needed by the
     * leader to concatenate all worker tapes into one for merging
     */
    tapes: [TapeShare; 0],
}

/*
 * Is the given tuple allocated from the slab memory arena?
 *
 * #define IS_SLAB_SLOT(state, tuple) \
 *	((char *) (tuple) >= (state)->slabMemoryBegin && \
 *	 (char *) (tuple) < (state)->slabMemoryEnd)
 */
#[inline(always)]
unsafe fn IS_SLAB_SLOT<T>(state: *mut Tuplesortstate, tuple: *mut T) -> bool {
    (tuple as *mut c_char) >= (*state).slabMemoryBegin
        && (tuple as *mut c_char) < (*state).slabMemoryEnd
}

/*
 * Return the given tuple to the slab memory free list, or free it
 * if it was palloc'd.
 *
 * #define RELEASE_SLAB_SLOT(state, tuple) \
 *	do { \
 *		SlabSlot *buf = (SlabSlot *) tuple; \
 *		\
 *		if (IS_SLAB_SLOT((state), buf)) \
 *		{ \
 *			buf->nextfree = (state)->slabFreeHead; \
 *			(state)->slabFreeHead = buf; \
 *		} else \
 *			pfree(buf); \
 *	} while(0)
 */
#[inline(always)]
unsafe fn RELEASE_SLAB_SLOT<T>(state: *mut Tuplesortstate, tuple: *mut T) {
    let buf: *mut SlabSlot = tuple as *mut SlabSlot;

    if IS_SLAB_SLOT(state, buf) {
        (*buf).nextfree = (*state).slabFreeHead;
        (*state).slabFreeHead = buf;
    } else {
        pfree(buf as *mut c_void);
    }
}

/* #define REMOVEABBREV(state,stup,count)	((*(state)->base.removeabbrev) (state, stup, count)) */
#[inline(always)]
unsafe fn REMOVEABBREV(state: *mut Tuplesortstate, stup: *mut SortTuple, count: c_int) {
    (*state).base.removeabbrev.unwrap_unchecked()(state as *mut pg_sys::Tuplesortstate, stup, count)
}

/* #define COMPARETUP(state,a,b)	((*(state)->base.comparetup) (a, b, state)) */
#[inline(always)]
unsafe fn COMPARETUP(
    state: *mut Tuplesortstate,
    a: *const SortTuple,
    b: *const SortTuple,
) -> c_int {
    (*state).base.comparetup.unwrap_unchecked()(a, b, state as *mut pg_sys::Tuplesortstate)
}

/* #define WRITETUP(state,tape,stup)	((*(state)->base.writetup) (state, tape, stup)) */
#[inline(always)]
unsafe fn WRITETUP(state: *mut Tuplesortstate, tape: *mut LogicalTape, stup: *mut SortTuple) {
    (*state).base.writetup.unwrap_unchecked()(state as *mut pg_sys::Tuplesortstate, tape, stup)
}

/* #define READTUP(state,stup,tape,len) ((*(state)->base.readtup) (state, stup, tape, len)) */
#[inline(always)]
unsafe fn READTUP(
    state: *mut Tuplesortstate,
    stup: *mut SortTuple,
    tape: *mut LogicalTape,
    len: c_uint,
) {
    (*state).base.readtup.unwrap_unchecked()(state as *mut pg_sys::Tuplesortstate, stup, tape, len)
}

/* #define FREESTATE(state)	((state)->base.freestate ? (*(state)->base.freestate) (state) : (void) 0) */
#[inline(always)]
unsafe fn FREESTATE(state: *mut Tuplesortstate) {
    if (*state).base.freestate.is_some() {
        (*state).base.freestate.unwrap_unchecked()(state as *mut pg_sys::Tuplesortstate)
    }
}

/* #define LACKMEM(state)		((state)->availMem < 0 && !(state)->slabAllocatorUsed) */
#[inline(always)]
unsafe fn LACKMEM(state: *mut Tuplesortstate) -> bool {
    (*state).availMem < 0 && !(*state).slabAllocatorUsed
}

/*
 * #define USEMEM(state,amt)	((state)->availMem -= (amt))
 *
 * The callers pass amounts of type Size (size_t) and int64.  For a size_t
 * the C computes availMem - amt in uint64 and converts the result back to
 * int64; that has the bits of the int64 subtraction with wraparound, which
 * is what this computes after the caller's `as int64`.
 */
#[inline(always)]
unsafe fn USEMEM(state: *mut Tuplesortstate, amt: int64) {
    (*state).availMem = (*state).availMem.wrapping_sub(amt)
}

/* #define FREEMEM(state,amt)	((state)->availMem += (amt)) */
/* As USEMEM for the types. */
#[inline(always)]
unsafe fn FREEMEM(state: *mut Tuplesortstate, amt: int64) {
    (*state).availMem = (*state).availMem.wrapping_add(amt)
}

/* #define SERIAL(state)		((state)->shared == NULL) */
#[inline(always)]
unsafe fn SERIAL(state: *mut Tuplesortstate) -> bool {
    (*state).shared.is_null()
}

/* #define WORKER(state)		((state)->shared && (state)->worker != -1) */
#[inline(always)]
unsafe fn WORKER(state: *mut Tuplesortstate) -> bool {
    !(*state).shared.is_null() && (*state).worker != -1
}

/* #define LEADER(state)		((state)->shared && (state)->worker == -1) */
#[inline(always)]
unsafe fn LEADER(state: *mut Tuplesortstate) -> bool {
    !(*state).shared.is_null() && (*state).worker == -1
}

/*
 * NOTES about on-tape representation of tuples:
 *
 * We require the first "unsigned int" of a stored tuple to be the total size
 * on-tape of the tuple, including itself (so it is never zero; an all-zero
 * unsigned int is used to delimit runs).  The remainder of the stored tuple
 * may or may not match the in-memory representation of the tuple ---
 * any conversion needed is the job of the writetup and readtup routines.
 *
 * If state->sortopt contains TUPLESORT_RANDOMACCESS, then the stored
 * representation of the tuple must be followed by another "unsigned int" that
 * is a copy of the length --- so the total tape space used is actually
 * sizeof(unsigned int) more than the stored length value.  This allows
 * read-backwards.  When the random access flag was not specified, the
 * write/read routines may omit the extra length word.
 *
 * writetup is expected to write both length words as well as the tuple
 * data.  When readtup is called, the tape is positioned just after the
 * front length word; readtup must read the tuple data and advance past
 * the back length word (if present).
 *
 * The write/read routines can make use of the tuple description data
 * stored in the Tuplesortstate record, if needed.  They are also expected
 * to adjust state->availMem by the amount of memory space (not tape space!)
 * released or consumed.  There is no error return from either writetup
 * or readtup; they should ereport() on failure.
 *
 *
 * NOTES about memory consumption calculations:
 *
 * We count space allocated for tuples against the workMem limit, plus
 * the space used by the variable-size memtuples array.  Fixed-size space
 * is not counted; it's small enough to not be interesting.
 *
 * Note that we count actual space used (as shown by GetMemoryChunkSpace)
 * rather than the originally-requested size.  This is important since
 * palloc can add substantial overhead.  It's not a complete answer since
 * we won't count any wasted space in palloc allocation blocks, but it's
 * a lot better than what we were doing before 7.3.  As of 9.6, a
 * separate memory context is used for caller passed tuples.  Resetting
 * it at certain key increments significantly ameliorates fragmentation.
 * readtup routines use the slab allocator (they cannot use
 * the reset context because it gets deleted at the point that merging
 * begins).
 */

/*
 * Special versions of qsort just for SortTuple objects.  qsort_tuple() sorts
 * any variant of SortTuples, using the appropriate comparetup function.
 * qsort_ssup() is specialized for the case where the comparetup function
 * reduces to ApplySortComparator(), that is single-key MinimalTuple sorts
 * and Datum sorts.
 *
 * The comparator argument of qsort_tuple is the bindings' Tuplesortstate,
 * the type SortTupleComparator takes, so that base.comparetup is passed as
 * it stands.
 */

st_sort! {
    ST_SORT = qsort_tuple;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE_RUNTIME_POINTER;
    ST_COMPARE_ARG_TYPE = pg_sys::Tuplesortstate;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DECLARE;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_ssup;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, ssup) =
        ApplySortComparator((*a).datum1, (*a).isnull1,
                            (*b).datum1, (*b).isnull1, ssup);
    ST_COMPARE_ARG_TYPE = SortSupportData;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

/*
 * PERF: instances of the same template with the comparetup function of the
 * common sorts inlined, and qsort_tuple_fast() to choose one.
 *
 * Where 19.0 calls qsort_tuple(data, n, comparetup, state), which calls
 * comparetup through the pointer for every comparison, qsort_tuple_fast()
 * compares the pointer with the addresses of comparetup_heap,
 * comparetup_heap_tiebreak, comparetup_datum and comparetup_index_btree
 * (each one extern function with one address, the one the begin functions
 * store) and runs the instance whose ST_COMPARE is that function's body.
 * The template's code is the same in every instance, so the same elements
 * are compared and swapped in the same order; each comparison returns what
 * the function behind the pointer would return.  Anything else takes
 * qsort_tuple itself.
 */
st_sort! {
    ST_SORT = qsort_tuple_heap;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, state) = comparetup_heap_inline(a, b, state);
    ST_COMPARE_ARG_TYPE = pg_sys::Tuplesortstate;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_heap_tiebreak;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, state) = comparetup_heap_tiebreak_inline(a, b, state);
    ST_COMPARE_ARG_TYPE = pg_sys::Tuplesortstate;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_datum;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, state) = comparetup_datum_inline(a, b, state);
    ST_COMPARE_ARG_TYPE = pg_sys::Tuplesortstate;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_datum_unsigned;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, state) = comparetup_datum_unsigned_inline(a, b, state);
    ST_COMPARE_ARG_TYPE = pg_sys::Tuplesortstate;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_index_btree_unsigned;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, state) = comparetup_index_btree_unsigned_inline(a, b, state);
    ST_COMPARE_ARG_TYPE = pg_sys::Tuplesortstate;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_index_btree;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, state) = comparetup_index_btree_inline(a, b, state);
    ST_COMPARE_ARG_TYPE = pg_sys::Tuplesortstate;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

/*
 * PERF: instances for heap sorts whose second key can be fetched at a fixed
 * offset (HeapSortPlan in tuplesortvariants.rs): the same template, with
 * comparetup_heap() and comparetup_heap_tiebreak() as they run with such a
 * plan, for each kind of plan.  The plan is the comparison argument.
 */
st_sort! {
    ST_SORT = qsort_tuple_heap_plan_any;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, plan) = comparetup_heap_plan::<{ HEAP_PLAN_ANY }>(a, b, plan);
    ST_COMPARE_ARG_TYPE = HeapSortPlan;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_heap_tiebreak_plan_any;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, plan) = comparetup_heap_tiebreak_plan::<{ HEAP_PLAN_ANY }>(a, b, plan);
    ST_COMPARE_ARG_TYPE = HeapSortPlan;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_heap_plan_int8;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, plan) = comparetup_heap_plan::<{ HEAP_PLAN_INT8 }>(a, b, plan);
    ST_COMPARE_ARG_TYPE = HeapSortPlan;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_heap_tiebreak_plan_int8;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, plan) = comparetup_heap_tiebreak_plan::<{ HEAP_PLAN_INT8 }>(a, b, plan);
    ST_COMPARE_ARG_TYPE = HeapSortPlan;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_heap_plan_int4;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, plan) = comparetup_heap_plan::<{ HEAP_PLAN_INT4 }>(a, b, plan);
    ST_COMPARE_ARG_TYPE = HeapSortPlan;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

st_sort! {
    ST_SORT = qsort_tuple_heap_tiebreak_plan_int4;
    ST_ELEMENT_TYPE = SortTuple;
    ST_COMPARE(a, b, plan) = comparetup_heap_tiebreak_plan::<{ HEAP_PLAN_INT4 }>(a, b, plan);
    ST_COMPARE_ARG_TYPE = HeapSortPlan;
    ST_CHECK_FOR_INTERRUPTS;
    ST_SCOPE = static;
    ST_DEFINE;
}

/*
 * PERF: within the four comparetup functions above, qsort_tuple_fast() makes
 * one more choice per call.  For comparetup_heap and comparetup_heap_tiebreak
 * it runs a _plan instance where heap_sort_plan() finds the second key at a
 * fixed offset, by the kind of plan; for comparetup_datum and
 * comparetup_index_btree it runs an _unsigned instance where the leading
 * comparator is ssup_datum_unsigned_cmp (compared by address, as
 * tuplesort_sort_memtuples() does).  Each instance compares as the function
 * behind the pointer does, so the template sorts identically.
 */
#[inline]
#[allow(unpredictable_function_pointer_comparisons)]
unsafe fn qsort_tuple_fast(
    data: *mut SortTuple,
    n: usize,
    compare: SortTupleComparator,
    arg: *mut pg_sys::Tuplesortstate,
) {
    if compare == Some(comparetup_heap) {
        let mut plan: HeapSortPlan = zeroed();

        if n > 1 && heap_sort_plan(arg.cast(), &raw mut plan) {
            match plan.kind {
                HEAP_PLAN_INT8 => qsort_tuple_heap_plan_int8(data, n, &raw mut plan),
                HEAP_PLAN_INT4 => qsort_tuple_heap_plan_int4(data, n, &raw mut plan),
                _ => qsort_tuple_heap_plan_any(data, n, &raw mut plan),
            }
        } else {
            qsort_tuple_heap(data, n, arg);
        }
    } else if compare == Some(comparetup_heap_tiebreak) {
        let mut plan: HeapSortPlan = zeroed();

        if n > 1 && heap_sort_plan(arg.cast(), &raw mut plan) {
            match plan.kind {
                HEAP_PLAN_INT8 => qsort_tuple_heap_tiebreak_plan_int8(data, n, &raw mut plan),
                HEAP_PLAN_INT4 => qsort_tuple_heap_tiebreak_plan_int4(data, n, &raw mut plan),
                _ => qsort_tuple_heap_tiebreak_plan_any(data, n, &raw mut plan),
            }
        } else {
            qsort_tuple_heap_tiebreak(data, n, arg);
        }
    } else if compare == Some(comparetup_datum) {
        let base: *mut TuplesortPublic = arg.cast();

        if (*(*base).sortKeys).comparator == Some(ssup_datum_unsigned_cmp) {
            qsort_tuple_datum_unsigned(data, n, arg);
        } else {
            qsort_tuple_datum(data, n, arg);
        }
    } else if compare == Some(comparetup_index_btree) {
        let base: *mut TuplesortPublic = arg.cast();

        if (*(*base).sortKeys).comparator == Some(ssup_datum_unsigned_cmp) {
            qsort_tuple_index_btree_unsigned(data, n, arg);
        } else {
            qsort_tuple_index_btree(data, n, arg);
        }
    } else {
        qsort_tuple(data, n, compare, arg);
    }
}

/*
 * PERF: ask the CPU to start loading the tuples of a partition that is about
 * to be sorted by a comparator that reads them.
 *
 * 19.0 has no such step.  A prefetch hint reads nothing the program sees,
 * cannot fault and changes no memory, so the sort that follows compares and
 * moves exactly what it would have; it only finds the tuples in cache more
 * often.  Where the target has no prefetch instruction this does nothing.
 */
#[inline(always)]
unsafe fn prefetch_sort_tuples(data: *const SortTuple, n: usize) {
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    {
        let mut i: usize = 0;
        while i < n {
            let p: *const c_void = (*data.add(i)).tuple;

            #[cfg(target_arch = "aarch64")]
            core::arch::asm!("prfm pldl1keep, [{0}]", in(reg) p,
                             options(nostack, preserves_flags, readonly));
            #[cfg(target_arch = "x86_64")]
            core::arch::x86_64::_mm_prefetch::<{ core::arch::x86_64::_MM_HINT_T0 }>(p as *const i8);
            i += 1;
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        let _ = (data, n);
    }
}

/* state for radix sort */
#[repr(C)]
struct RadixSortInfo {
    u: RadixSortInfo_u,
    next_offset: usize,
}

/* the C's anonymous union: its members are reached as .u.count, .u.offset */
#[repr(C)]
union RadixSortInfo_u {
    count: usize,
    offset: usize,
}

/*
 * Threshold below which qsort_tuple() is generally faster than a radix sort.
 */
const QSORT_THRESHOLD: c_int = 40;

/*
 *		tuplesort_begin_xxx
 *
 * Initialize for a tuple sort operation.
 *
 * After calling tuplesort_begin, the caller should call tuplesort_putXXX
 * zero or more times, then call tuplesort_performsort when all the tuples
 * have been supplied.  After performsort, retrieve the tuples in sorted
 * order by calling tuplesort_getXXX until it returns false/NULL.  (If random
 * access was requested, rescan, markpos, and restorepos can also be called.)
 * Call tuplesort_end to terminate the operation and release memory/disk space.
 *
 * Each variant of tuplesort_begin has a workMem parameter specifying the
 * maximum number of kilobytes of RAM to use before spilling data to disk.
 * (The normal value of this parameter is work_mem, but some callers use
 * other values.)  Each variant also has a sortopt which is a bitmask of
 * sort options.  See TUPLESORT_* definitions in tuplesort.h
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_begin_common(
    workMem: c_int,
    coordinate: SortCoordinate,
    sortopt: c_int,
) -> *mut pg_sys::Tuplesortstate {
    pg_func!(tuplesort_begin_common);
    let state: *mut Tuplesortstate;
    let maincontext: MemoryContext;
    let sortcontext: MemoryContext;
    let oldcontext: MemoryContext;

    /* See leader_takeover_tapes() remarks on random access support */
    if !coordinate.is_null() && (sortopt & TUPLESORT_RANDOMACCESS) != 0 {
        elog!(ERROR, "random access disallowed under parallel sort");
    }

    /*
     * Memory context surviving tuplesort_reset.  This memory context holds
     * data which is useful to keep while sorting multiple similar batches.
     */
    maincontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"TupleSort main",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Create a working memory context for one sort operation.  The content of
     * this context is deleted by tuplesort_reset.
     */
    sortcontext = AllocSetContextCreate(
        maincontext,
        c"TupleSort sort",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Additionally a working memory context for tuples is setup in
     * tuplesort_begin_batch.
     */

    /*
     * Make the Tuplesortstate within the per-sortstate context.  This way, we
     * don't need a separate pfree() operation for it at shutdown.
     */
    oldcontext = MemoryContextSwitchTo(maincontext);

    state = palloc0_object::<Tuplesortstate>();

    if trace_sort {
        pg_rusage_init(&raw mut (*state).ru_start);
    }

    (*state).base.sortopt = sortopt;
    (*state).base.tuples = true;
    (*state).abbrevNext = 10;

    /*
     * workMem is forced to be at least 64KB, the current minimum valid value
     * for the work_mem GUC.  This is a defense against parallel sort callers
     * that divide out memory among many workers in a way that leaves each
     * with very little memory.
     */
    (*state).allowedMem = (Max(workMem, 64) as int64).wrapping_mul(1024 as int64);
    (*state).base.sortcontext = sortcontext;
    (*state).base.maincontext = maincontext;

    (*state).memtupsize = INITIAL_MEMTUPSIZE as c_int;
    (*state).memtuples = null_mut();

    /*
     * After all of the other non-parallel-related state, we setup all of the
     * state needed for each batch.
     */
    tuplesort_begin_batch(state);

    /*
     * Initialize parallel-related state based on coordination information
     * from caller
     */
    if coordinate.is_null() {
        /* Serial sort */
        (*state).shared = null_mut();
        (*state).worker = -1;
        (*state).nParticipants = -1;
    } else if (*coordinate).isWorker {
        /* Parallel worker produces exactly one final run from all input */
        (*state).shared = (*coordinate).sharedsort as *mut Sharedsort;
        (*state).worker = worker_get_identifier(state);
        (*state).nParticipants = -1;
    } else {
        /* Parallel leader state only used for final merge */
        (*state).shared = (*coordinate).sharedsort as *mut Sharedsort;
        (*state).worker = -1;
        (*state).nParticipants = (*coordinate).nParticipants;
        Assert!((*state).nParticipants >= 1);
    }

    MemoryContextSwitchTo(oldcontext);

    state as *mut pg_sys::Tuplesortstate
}

/*
 *		tuplesort_begin_batch
 *
 * Setup, or reset, all state need for processing a new set of tuples with this
 * sort state. Called both from tuplesort_begin_common (the first time sorting
 * with this sort state) and tuplesort_reset (for subsequent usages).
 */
unsafe fn tuplesort_begin_batch(state: *mut Tuplesortstate) {
    pg_func!(tuplesort_begin_batch);
    let oldcontext: MemoryContext;

    oldcontext = MemoryContextSwitchTo((*state).base.maincontext);

    /*
     * Caller tuple (e.g. IndexTuple) memory context.
     *
     * A dedicated child context used exclusively for caller passed tuples
     * eases memory management.  Resetting at key points reduces
     * fragmentation. Note that the memtuples array of SortTuples is allocated
     * in the parent context, not this context, because there is no need to
     * free memtuples early.  For bounded sorts, tuples may be pfreed in any
     * order, so we use a regular aset.c context so that it can make use of
     * free'd memory.  When the sort is not bounded, we make use of a bump.c
     * context as this keeps allocations more compact with less wastage.
     * Allocations are also slightly more CPU efficient.
     */
    if TupleSortUseBumpTupleCxt((*state).base.sortopt) {
        (*state).base.tuplecontext = BumpContextCreate(
            (*state).base.sortcontext,
            c"Caller tuples".as_ptr(),
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    } else {
        (*state).base.tuplecontext = AllocSetContextCreate(
            (*state).base.sortcontext,
            c"Caller tuples",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    (*state).status = TSS_INITIAL;
    (*state).bounded = false;
    (*state).boundUsed = false;

    (*state).availMem = (*state).allowedMem;

    (*state).tapeset = null_mut();

    (*state).memtupcount = 0;

    (*state).growmemtuples = true;
    (*state).slabAllocatorUsed = false;
    if !(*state).memtuples.is_null() && (*state).memtupsize as Size != INITIAL_MEMTUPSIZE {
        pfree((*state).memtuples as *mut c_void);
        (*state).memtuples = null_mut();
        (*state).memtupsize = INITIAL_MEMTUPSIZE as c_int;
    }
    if (*state).memtuples.is_null() {
        (*state).memtuples =
            palloc(((*state).memtupsize as Size).wrapping_mul(size_of::<SortTuple>()))
                as *mut SortTuple;
        USEMEM(
            state,
            GetMemoryChunkSpace((*state).memtuples as *mut c_void) as int64,
        );
    }

    /* workMem must be large enough for the minimal memtuples array */
    if LACKMEM(state) {
        elog!(ERROR, "insufficient memory allowed for sort");
    }

    (*state).currentRun = 0;

    /*
     * Tape variables (inputTapes, outputTapes, etc.) will be initialized by
     * inittapes(), if needed.
     */

    (*state).result_tape = null_mut(); /* flag that result tape has not been formed */

    MemoryContextSwitchTo(oldcontext);
}

/*
 * tuplesort_set_bound
 *
 *	Advise tuplesort that at most the first N result tuples are required.
 *
 * Must be called before inserting any tuples.  (Actually, we could allow it
 * as long as the sort hasn't spilled to disk, but there seems no need for
 * delayed calls at the moment.)
 *
 * This is a hint only. The tuplesort may still return more tuples than
 * requested.  Parallel leader tuplesorts will always ignore the hint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_set_bound(state: *mut pg_sys::Tuplesortstate, bound: int64) {
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;

    /* Assert we're called before loading any tuples */
    Assert!((*state).status == TSS_INITIAL && (*state).memtupcount == 0);
    /* Assert we allow bounded sorts */
    Assert!(((*state).base.sortopt & TUPLESORT_ALLOWBOUNDED) != 0);
    /* Can't set the bound twice, either */
    Assert!(!(*state).bounded);
    /* Also, this shouldn't be called in a parallel worker */
    Assert!(!WORKER(state));

    /* Parallel leader allows but ignores hint */
    if LEADER(state) {
        return;
    }

    #[cfg(DEBUG_BOUNDED_SORT)]
    {
        /* Honor GUC setting that disables the feature (for easy testing) */
        if !optimize_bounded_sort {
            return;
        }
    }

    /* We want to be able to compute bound * 2, so limit the setting */
    if bound > (INT_MAX / 2) as int64 {
        return;
    }

    (*state).bounded = true;
    (*state).bound = bound as c_int;

    /*
     * Bounded sorts are not an effective target for abbreviated key
     * optimization.  Disable by setting state to be consistent with no
     * abbreviation support.
     */
    (*(*state).base.sortKeys).abbrev_converter = None;
    if (*(*state).base.sortKeys).abbrev_full_comparator.is_some() {
        (*(*state).base.sortKeys).comparator = (*(*state).base.sortKeys).abbrev_full_comparator;
    }

    /* Not strictly necessary, but be tidy */
    (*(*state).base.sortKeys).abbrev_abort = None;
    (*(*state).base.sortKeys).abbrev_full_comparator = None;
}

/*
 * tuplesort_used_bound
 *
 * Allow callers to find out if the sort state was able to use a bound.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_used_bound(state: *mut pg_sys::Tuplesortstate) -> bool {
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;

    (*state).boundUsed
}

/*
 * tuplesort_free
 *
 *	Internal routine for freeing resources of tuplesort.
 */
unsafe fn tuplesort_free(state: *mut Tuplesortstate) {
    pg_func!(tuplesort_free);
    /* context swap probably not needed, but let's be safe */
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*state).base.sortcontext);
    let spaceUsed: int64;

    if !(*state).tapeset.is_null() {
        spaceUsed = LogicalTapeSetBlocks((*state).tapeset);
    } else {
        spaceUsed = (*state)
            .allowedMem
            .wrapping_sub((*state).availMem)
            .wrapping_add(1023)
            / 1024;
    }

    /*
     * Delete temporary "tape" files, if any.
     *
     * We don't bother to destroy the individual tapes here. They will go away
     * with the sortcontext.  (In TSS_FINALMERGE state, we have closed
     * finished tapes already.)
     */
    if !(*state).tapeset.is_null() {
        LogicalTapeSetClose((*state).tapeset);
    }

    if trace_sort {
        if !(*state).tapeset.is_null() {
            elog!(
                LOG,
                "%s of worker %d ended, %lld disk blocks used: %s",
                if SERIAL(state) {
                    c"external sort".as_ptr()
                } else {
                    c"parallel external sort".as_ptr()
                },
                (*state).worker,
                spaceUsed,
                pg_rusage_show(&raw const (*state).ru_start)
            );
        } else {
            elog!(
                LOG,
                "%s of worker %d ended, %lld KB used: %s",
                if SERIAL(state) {
                    c"internal sort".as_ptr()
                } else {
                    c"unperformed parallel sort".as_ptr()
                },
                (*state).worker,
                spaceUsed,
                pg_rusage_show(&raw const (*state).ru_start)
            );
        }
    }

    /*
     * TRACE_POSTGRESQL_SORT_DONE(state->tapeset != NULL, spaceUsed);
     *
     * As every probe in a build without dtrace, this expands to
     * "do {} while (0)" and evaluates none of its arguments.
     */

    FREESTATE(state);
    MemoryContextSwitchTo(oldcontext);

    /*
     * Free the per-sort memory context, thereby releasing all working memory.
     */
    MemoryContextReset((*state).base.sortcontext);
}

/*
 * tuplesort_end
 *
 *	Release resources and clean up.
 *
 * NOTE: after calling this, any pointers returned by tuplesort_getXXX are
 * pointing to garbage.  Be careful not to attempt to use or free such
 * pointers afterwards!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_end(state: *mut pg_sys::Tuplesortstate) {
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;

    tuplesort_free(state);

    /*
     * Free the main memory context, including the Tuplesortstate struct
     * itself.
     */
    MemoryContextDelete((*state).base.maincontext);
}

/*
 * tuplesort_updatemax
 *
 *	Update maximum resource usage statistics.
 */
unsafe fn tuplesort_updatemax(state: *mut Tuplesortstate) {
    let spaceUsed: int64;
    let isSpaceDisk: bool;

    /*
     * Note: it might seem we should provide both memory and disk usage for a
     * disk-based sort.  However, the current code doesn't track memory space
     * accurately once we have begun to return tuples to the caller (since we
     * don't account for pfree's the caller is expected to do), so we cannot
     * rely on availMem in a disk sort.  This does not seem worth the overhead
     * to fix.  Is it worth creating an API for the memory context code to
     * tell us how much is actually used in sortcontext?
     */
    if !(*state).tapeset.is_null() {
        isSpaceDisk = true;
        spaceUsed = LogicalTapeSetBlocks((*state).tapeset).wrapping_mul(BLCKSZ as int64);
    } else {
        isSpaceDisk = false;
        spaceUsed = (*state).allowedMem.wrapping_sub((*state).availMem);
    }

    /*
     * Sort evicts data to the disk when it wasn't able to fit that data into
     * main memory.  This is why we assume space used on the disk to be more
     * important for tracking resource usage than space used in memory. Note
     * that the amount of space occupied by some tupleset on the disk might be
     * less than amount of space occupied by the same tupleset in memory due
     * to more compact representation.
     */
    if (isSpaceDisk && !(*state).isMaxSpaceDisk)
        || (isSpaceDisk == (*state).isMaxSpaceDisk && spaceUsed > (*state).maxSpace)
    {
        (*state).maxSpace = spaceUsed;
        (*state).isMaxSpaceDisk = isSpaceDisk;
        (*state).maxSpaceStatus = (*state).status;
    }
}

/*
 * tuplesort_reset
 *
 *	Reset the tuplesort.  Reset all the data in the tuplesort, but leave the
 *	meta-information in.  After tuplesort_reset, tuplesort is ready to start
 *	a new sort.  This allows avoiding recreation of tuple sort states (and
 *	save resources) when sorting multiple small batches.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_reset(state: *mut pg_sys::Tuplesortstate) {
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;

    tuplesort_updatemax(state);
    tuplesort_free(state);

    /*
     * After we've freed up per-batch memory, re-setup all of the state common
     * to both the first batch and any subsequent batch.
     */
    tuplesort_begin_batch(state);

    (*state).lastReturnedTuple = null_mut();
    (*state).slabMemoryBegin = null_mut();
    (*state).slabMemoryEnd = null_mut();
    (*state).slabFreeHead = null_mut();
}

/*
 * Grow the memtuples[] array, if possible within our memory constraint.  We
 * must not exceed INT_MAX tuples in memory or the caller-provided memory
 * limit.  Return true if we were able to enlarge the array, false if not.
 *
 * Normally, at each increment we double the size of the array.  When doing
 * that would exceed a limit, we attempt one last, smaller increase (and then
 * clear the growmemtuples flag so we don't try any more).  That allows us to
 * use memory as fully as permitted; sticking to the pure doubling rule could
 * result in almost half going unused.  Because availMem moves around with
 * tuple addition/removal, we need some rule to prevent making repeated small
 * increases in memtupsize, which would just be useless thrashing.  The
 * growmemtuples flag accomplishes that and also prevents useless
 * recalculations in this function.
 */
unsafe fn grow_memtuples(state: *mut Tuplesortstate) -> bool {
    pg_func!(grow_memtuples);
    let mut newmemtupsize: c_int;
    let memtupsize: c_int = (*state).memtupsize;
    let memNowUsed: int64 = (*state).allowedMem.wrapping_sub((*state).availMem);

    /* Forget it if we've already maxed out memtuples, per comment above */
    if !(*state).growmemtuples {
        return false;
    }

    /* Select new value of memtupsize */
    if memNowUsed <= (*state).availMem {
        /*
         * We've used no more than half of allowedMem; double our usage,
         * clamping at INT_MAX tuples.
         */
        if memtupsize < INT_MAX / 2 {
            newmemtupsize = memtupsize * 2;
        } else {
            newmemtupsize = INT_MAX;
            (*state).growmemtuples = false;
        }
    } else {
        /*
         * This will be the last increment of memtupsize.  Abandon doubling
         * strategy and instead increase as much as we safely can.
         *
         * To stay within allowedMem, we can't increase memtupsize by more
         * than availMem / sizeof(SortTuple) elements.  In practice, we want
         * to increase it by considerably less, because we need to leave some
         * space for the tuples to which the new array slots will refer.  We
         * assume the new tuples will be about the same size as the tuples
         * we've already seen, and thus we can extrapolate from the space
         * consumption so far to estimate an appropriate new size for the
         * memtuples array.  The optimal value might be higher or lower than
         * this estimate, but it's hard to know that in advance.  We again
         * clamp at INT_MAX tuples.
         *
         * This calculation is safe against enlarging the array so much that
         * LACKMEM becomes true, because the memory currently used includes
         * the present array; thus, there would be enough allowedMem for the
         * new array elements even if no other memory were currently used.
         *
         * We do the arithmetic in float8, because otherwise the product of
         * memtupsize and allowedMem could overflow.  Any inaccuracy in the
         * result should be insignificant; but even if we computed a
         * completely insane result, the checks below will prevent anything
         * really bad from happening.
         */
        let grow_ratio: f64;

        grow_ratio = (*state).allowedMem as f64 / memNowUsed as f64;
        if (memtupsize as f64) * grow_ratio < INT_MAX as f64 {
            /*
             * In range: below INT_MAX by the test, and not negative, since
             * memNowUsed > availMem makes memNowUsed positive.
             */
            newmemtupsize = ((memtupsize as f64) * grow_ratio) as c_int;
        } else {
            newmemtupsize = INT_MAX;
        }

        /* We won't make any further enlargement attempts */
        (*state).growmemtuples = false;
    }

    /* goto noalloc becomes a labelled block; the code after it is noalloc: */
    'noalloc: {
        /* Must enlarge array by at least one element, else report failure */
        if newmemtupsize <= memtupsize {
            break 'noalloc;
        }

        /*
         * On a 32-bit machine, allowedMem could exceed MaxAllocHugeSize.  Clamp
         * to ensure our request won't be rejected.  Note that we can easily
         * exhaust address space before facing this outcome.  (This is presently
         * impossible due to guc.c's MAX_KILOBYTES limitation on work_mem, but
         * don't rely on that at this distance.)
         */
        if newmemtupsize as Size >= MaxAllocHugeSize / size_of::<SortTuple>() {
            newmemtupsize = (MaxAllocHugeSize / size_of::<SortTuple>()) as c_int;
            (*state).growmemtuples = false; /* can't grow any more */
        }

        /*
         * We need to be sure that we do not cause LACKMEM to become true, else
         * the space management algorithm will go nuts.  The code above should
         * never generate a dangerous request, but to be safe, check explicitly
         * that the array growth fits within availMem.  (We could still cause
         * LACKMEM if the memory chunk overhead associated with the memtuples
         * array were to increase.  That shouldn't happen because we chose the
         * initial array size large enough to ensure that palloc will be treating
         * both old and new arrays as separate chunks.  But we'll check LACKMEM
         * explicitly below just in case.)
         */
        if (*state).availMem
            < (((newmemtupsize - memtupsize) as Size).wrapping_mul(size_of::<SortTuple>())) as int64
        {
            break 'noalloc;
        }

        /* OK, do it */
        FREEMEM(
            state,
            GetMemoryChunkSpace((*state).memtuples as *mut c_void) as int64,
        );
        (*state).memtupsize = newmemtupsize;
        (*state).memtuples = repalloc_huge(
            (*state).memtuples as *mut c_void,
            ((*state).memtupsize as Size).wrapping_mul(size_of::<SortTuple>()),
        ) as *mut SortTuple;
        USEMEM(
            state,
            GetMemoryChunkSpace((*state).memtuples as *mut c_void) as int64,
        );
        if LACKMEM(state) {
            elog!(ERROR, "unexpected out-of-memory situation in tuplesort");
        }
        return true;
    }

    /* noalloc: */
    /* If for any reason we didn't realloc, shut off future attempts */
    (*state).growmemtuples = false;
    false
}

/*
 * PERF: tuplesort_puttuple_common() for a tuple that goes into the unsorted
 * array of an unbounded sort with room left in the array, inlined into the
 * put functions of tuplesortvariants.rs.  The steps are that function's in
 * the same order (memory accounting, abbreviation, store, the test for
 * memory left), and the abbreviation runs in the sort context as there.
 * Without abbreviation nothing here allocates or reads
 * CurrentMemoryContext, so the context switch is left out.  A tuple after
 * which the sort no longer fits switches to tape-based operation in
 * tuplesort_puttuple_spill(), as the original would; every other case is
 * tuplesort_puttuple_common() itself.
 */
#[inline(always)]
pub(crate) unsafe fn tuplesort_puttuple_fast(
    state: *mut pg_sys::Tuplesortstate,
    tuple: *mut SortTuple,
    useAbbrev: bool,
    tuplen: Size,
) {
    let st: *mut Tuplesortstate = state as *mut Tuplesortstate;

    if (*st).status != TSS_INITIAL || (*st).bounded || (*st).memtupcount >= (*st).memtupsize - 1 {
        tuplesort_puttuple_common(state, tuple, useAbbrev, tuplen);
        return;
    }

    /* account for the memory used for this tuple */
    USEMEM(st, tuplen as int64);
    (*st).tupleMem = (*st).tupleMem.wrapping_add(tuplen as int64);

    if useAbbrev {
        let oldcontext: MemoryContext = MemoryContextSwitchTo((*st).base.sortcontext);

        if !consider_abort_common(st) {
            /* Store abbreviated key representation */
            (*tuple).datum1 = (*(*st).base.sortKeys).abbrev_converter.unwrap_unchecked()(
                (*tuple).datum1,
                (*st).base.sortKeys,
            );
        } else {
            REMOVEABBREV(st, (*st).memtuples, (*st).memtupcount);
        }
        MemoryContextSwitchTo(oldcontext);
    }

    *(*st).memtuples.add((*st).memtupcount as usize) = *tuple;
    (*st).memtupcount += 1;

    /* Done if we still fit in available memory and have array slots. */
    if (*st).memtupcount < (*st).memtupsize && !LACKMEM(st) {
        return;
    }
    tuplesort_puttuple_spill(st);
}

/*
 * The end of tuplesort_puttuple_common()'s TSS_INITIAL case for the tuple
 * after which the sort no longer fits in memory, in the sort context.
 */
#[inline(never)]
#[cold]
unsafe fn tuplesort_puttuple_spill(state: *mut Tuplesortstate) {
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*state).base.sortcontext);

    /*
     * Nope; time to switch to tape-based operation.
     */
    inittapes(state, true);

    /*
     * Dump all tuples.
     */
    dumptuples(state, false);
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Shared code for tuple and datum cases.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_puttuple_common(
    state: *mut pg_sys::Tuplesortstate,
    tuple: *mut SortTuple,
    useAbbrev: bool,
    tuplen: Size,
) {
    pg_func!(tuplesort_puttuple_common);
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*state).base.sortcontext);

    Assert!(!LEADER(state));

    /* account for the memory used for this tuple */
    USEMEM(state, tuplen as int64);
    /* int64 += size_t: computed in uint64 and converted back, as USEMEM */
    (*state).tupleMem = (*state).tupleMem.wrapping_add(tuplen as int64);

    if !useAbbrev {
        /*
         * Leave ordinary Datum representation, or NULL value.  If there is a
         * converter it won't expect NULL values, and cost model is not
         * required to account for NULL, so in that case we avoid calling
         * converter and just set datum1 to zeroed representation (to be
         * consistent, and to support cheap inequality tests for NULL
         * abbreviated keys).
         */
    } else if !consider_abort_common(state) {
        /* Store abbreviated key representation */
        (*tuple).datum1 = (*(*state).base.sortKeys)
            .abbrev_converter
            .unwrap_unchecked()((*tuple).datum1, (*state).base.sortKeys);
    } else {
        /*
         * Set state to be consistent with never trying abbreviation.
         *
         * Alter datum1 representation in already-copied tuples, so as to
         * ensure a consistent representation (current tuple was just
         * handled).  It does not matter if some dumped tuples are already
         * sorted on tape, since serialized tuples lack abbreviated keys
         * (TSS_BUILDRUNS state prevents control reaching here in any case).
         */
        REMOVEABBREV(state, (*state).memtuples, (*state).memtupcount);
    }

    match (*state).status {
        TSS_INITIAL => {
            /*
             * Save the tuple into the unsorted array.  First, grow the array
             * as needed.  Note that we try to grow the array when there is
             * still one free slot remaining --- if we fail, there'll still be
             * room to store the incoming tuple, and then we'll switch to
             * tape-based operation.
             */
            if (*state).memtupcount >= (*state).memtupsize - 1 {
                let _ = grow_memtuples(state);
                Assert!((*state).memtupcount < (*state).memtupsize);
            }
            *(*state).memtuples.add((*state).memtupcount as usize) = *tuple;
            (*state).memtupcount += 1;

            /*
             * Check if it's time to switch over to a bounded heapsort. We do
             * so if the input tuple count exceeds twice the desired tuple
             * count (this is a heuristic for where heapsort becomes cheaper
             * than a quicksort), or if we've just filled workMem and have
             * enough tuples to meet the bound.
             *
             * Note that once we enter TSS_BOUNDED state we will always try to
             * complete the sort that way.  In the worst case, if later input
             * tuples are larger than earlier ones, this might cause us to
             * exceed workMem significantly.
             */
            if (*state).bounded
                /* bound comes from the caller; the C's bound * 2 wraps (-fwrapv) */
                && ((*state).memtupcount > (*state).bound.wrapping_mul(2)
                    || ((*state).memtupcount > (*state).bound && LACKMEM(state)))
            {
                if trace_sort {
                    elog!(
                        LOG,
                        "switching to bounded heapsort at %d tuples: %s",
                        (*state).memtupcount,
                        pg_rusage_show(&raw const (*state).ru_start)
                    );
                }
                make_bounded_heap(state);
                MemoryContextSwitchTo(oldcontext);
                return;
            }

            /*
             * Done if we still fit in available memory and have array slots.
             */
            if (*state).memtupcount < (*state).memtupsize && !LACKMEM(state) {
                MemoryContextSwitchTo(oldcontext);
                return;
            }

            /*
             * Nope; time to switch to tape-based operation.
             */
            inittapes(state, true);

            /*
             * Dump all tuples.
             */
            dumptuples(state, false);
        }

        TSS_BOUNDED => {
            /*
             * We don't want to grow the array here, so check whether the new
             * tuple can be discarded before putting it in.  This should be a
             * good speed optimization, too, since when there are many more
             * input tuples than the bound, most input tuples can be discarded
             * with just this one comparison.  Note that because we currently
             * have the sort direction reversed, we must check for <= not >=.
             */
            if COMPARETUP(state, tuple, (*state).memtuples) <= 0 {
                /* new tuple <= top of the heap, so we can discard it */
                free_sort_tuple(state, tuple);
                CHECK_FOR_INTERRUPTS();
            } else {
                /* discard top of heap, replacing it with the new tuple */
                free_sort_tuple(state, (*state).memtuples);
                tuplesort_heap_replace_top(state, tuple);
            }
        }

        TSS_BUILDRUNS => {
            /*
             * Save the tuple into the unsorted array (there must be space)
             */
            *(*state).memtuples.add((*state).memtupcount as usize) = *tuple;
            (*state).memtupcount += 1;

            /*
             * If we are over the memory limit, dump all tuples.
             */
            dumptuples(state, false);
        }

        _ => {
            elog!(ERROR, "invalid tuplesort state");
        }
    }
    MemoryContextSwitchTo(oldcontext);
}

unsafe fn consider_abort_common(state: *mut Tuplesortstate) -> bool {
    Assert!((*(*state).base.sortKeys.add(0)).abbrev_converter.is_some());
    Assert!((*(*state).base.sortKeys.add(0)).abbrev_abort.is_some());
    Assert!(
        (*(*state).base.sortKeys.add(0))
            .abbrev_full_comparator
            .is_some()
    );

    /*
     * Check effectiveness of abbreviation optimization.  Consider aborting
     * when still within memory limit.
     */
    if (*state).status == TSS_INITIAL && (*state).memtupcount as int64 >= (*state).abbrevNext {
        (*state).abbrevNext = (*state).abbrevNext.wrapping_mul(2);

        /*
         * Check opclass-supplied abbreviation abort routine.  It may indicate
         * that abbreviation should not proceed.
         */
        if !(*(*state).base.sortKeys).abbrev_abort.unwrap_unchecked()(
            (*state).memtupcount,
            (*state).base.sortKeys,
        ) {
            return false;
        }

        /*
         * Finally, restore authoritative comparator, and indicate that
         * abbreviation is not in play by setting abbrev_converter to NULL
         */
        (*(*state).base.sortKeys.add(0)).comparator =
            (*(*state).base.sortKeys.add(0)).abbrev_full_comparator;
        (*(*state).base.sortKeys.add(0)).abbrev_converter = None;
        /* Not strictly necessary, but be tidy */
        (*(*state).base.sortKeys.add(0)).abbrev_abort = None;
        (*(*state).base.sortKeys.add(0)).abbrev_full_comparator = None;

        /* Give up - expect original pass-by-value representation */
        return true;
    }

    false
}

/*
 * All tuples have been provided; finish the sort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_performsort(state: *mut pg_sys::Tuplesortstate) {
    pg_func!(tuplesort_performsort);
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*state).base.sortcontext);

    if trace_sort {
        elog!(
            LOG,
            "performsort of worker %d starting: %s",
            (*state).worker,
            pg_rusage_show(&raw const (*state).ru_start)
        );
    }

    match (*state).status {
        TSS_INITIAL => {
            /*
             * We were able to accumulate all the tuples within the allowed
             * amount of memory, or leader to take over worker tapes
             */
            if SERIAL(state) {
                /* Sort in memory and we're done */
                tuplesort_sort_memtuples(state);
                (*state).status = TSS_SORTEDINMEM;
            } else if WORKER(state) {
                /*
                 * Parallel workers must still dump out tuples to tape.  No
                 * merge is required to produce single output run, though.
                 */
                inittapes(state, false);
                dumptuples(state, true);
                worker_nomergeruns(state);
                (*state).status = TSS_SORTEDONTAPE;
            } else {
                /*
                 * Leader will take over worker tapes and merge worker runs.
                 * Note that mergeruns sets the correct state->status.
                 */
                leader_takeover_tapes(state);
                mergeruns(state);
            }
            (*state).current = 0;
            (*state).eof_reached = false;
            (*state).markpos_block = 0;
            (*state).markpos_offset = 0;
            (*state).markpos_eof = false;
        }

        TSS_BOUNDED => {
            /*
             * We were able to accumulate all the tuples required for output
             * in memory, using a heap to eliminate excess tuples.  Now we
             * have to transform the heap to a properly-sorted array. Note
             * that sort_bounded_heap sets the correct state->status.
             */
            sort_bounded_heap(state);
            (*state).current = 0;
            (*state).eof_reached = false;
            (*state).markpos_offset = 0;
            (*state).markpos_eof = false;
        }

        TSS_BUILDRUNS => {
            /*
             * Finish tape-based sort.  First, flush all tuples remaining in
             * memory out to tape; then merge until we have a single remaining
             * run (or, if !randomAccess and !WORKER(), one run per tape).
             * Note that mergeruns sets the correct state->status.
             */
            dumptuples(state, true);
            mergeruns(state);
            (*state).eof_reached = false;
            (*state).markpos_block = 0;
            (*state).markpos_offset = 0;
            (*state).markpos_eof = false;
        }

        _ => {
            elog!(ERROR, "invalid tuplesort state");
        }
    }

    if trace_sort {
        if (*state).status == TSS_FINALMERGE {
            elog!(
                LOG,
                "performsort of worker %d done (except %d-way final merge): %s",
                (*state).worker,
                (*state).nInputTapes,
                pg_rusage_show(&raw const (*state).ru_start)
            );
        } else {
            elog!(
                LOG,
                "performsort of worker %d done: %s",
                (*state).worker,
                pg_rusage_show(&raw const (*state).ru_start)
            );
        }
    }

    MemoryContextSwitchTo(oldcontext);
}

/*
 * PERF: tuplesort_gettuple_common()'s forward fetch from a sort done in
 * memory, inlined into the fetch functions of tuplesortvariants.rs: the same
 * test and the same copy.  Anything else is tuplesort_gettuple_common().
 */
#[inline(always)]
pub(crate) unsafe fn tuplesort_gettuple_fast(
    state: *mut pg_sys::Tuplesortstate,
    forward: bool,
    stup: *mut SortTuple,
) -> bool {
    let st: *mut Tuplesortstate = state as *mut Tuplesortstate;

    if forward && (*st).status == TSS_SORTEDINMEM && (*st).current < (*st).memtupcount {
        *stup = *(*st).memtuples.add((*st).current as usize);
        (*st).current += 1;
        return true;
    }
    tuplesort_gettuple_common(state, forward, stup)
}

/*
 * Internal routine to fetch the next tuple in either forward or back
 * direction into *stup.  Returns false if no more tuples.
 * Returned tuple belongs to tuplesort memory context, and must not be freed
 * by caller.  Note that fetched tuple is stored in memory that may be
 * recycled by any future fetch.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_gettuple_common(
    state: *mut pg_sys::Tuplesortstate,
    forward: bool,
    stup: *mut SortTuple,
) -> bool {
    pg_func!(tuplesort_gettuple_common);
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;
    let mut tuplen: c_uint;
    let mut nmoved: usize;

    Assert!(!WORKER(state));

    match (*state).status {
        TSS_SORTEDINMEM => {
            Assert!(forward || ((*state).base.sortopt & TUPLESORT_RANDOMACCESS) != 0);
            Assert!(!(*state).slabAllocatorUsed);
            if forward {
                if (*state).current < (*state).memtupcount {
                    *stup = *(*state).memtuples.add((*state).current as usize);
                    (*state).current += 1;
                    return true;
                }
                (*state).eof_reached = true;

                /*
                 * Complain if caller tries to retrieve more tuples than
                 * originally asked for in a bounded sort.  This is because
                 * returning EOF here might be the wrong thing.
                 */
                if (*state).bounded && (*state).current >= (*state).bound {
                    elog!(ERROR, "retrieved too many tuples in a bounded sort");
                }

                false
            } else {
                if (*state).current <= 0 {
                    return false;
                }

                /*
                 * if all tuples are fetched already then we return last
                 * tuple, else - tuple before last returned.
                 */
                if (*state).eof_reached {
                    (*state).eof_reached = false;
                } else {
                    (*state).current -= 1; /* last returned tuple */
                    if (*state).current <= 0 {
                        return false;
                    }
                }
                *stup = *(*state).memtuples.add(((*state).current - 1) as usize);
                true
            }
        }

        TSS_SORTEDONTAPE => {
            Assert!(forward || ((*state).base.sortopt & TUPLESORT_RANDOMACCESS) != 0);
            Assert!((*state).slabAllocatorUsed);

            /*
             * The slot that held the tuple that we returned in previous
             * gettuple call can now be reused.
             */
            if !(*state).lastReturnedTuple.is_null() {
                RELEASE_SLAB_SLOT(state, (*state).lastReturnedTuple);
                (*state).lastReturnedTuple = null_mut();
            }

            if forward {
                if (*state).eof_reached {
                    return false;
                }

                tuplen = getlen((*state).result_tape, true);
                if tuplen != 0 {
                    READTUP(state, stup, (*state).result_tape, tuplen);

                    /*
                     * Remember the tuple we return, so that we can recycle
                     * its memory on next call.  (This can be NULL, in the
                     * !state->tuples case).
                     */
                    (*state).lastReturnedTuple = (*stup).tuple;

                    return true;
                } else {
                    (*state).eof_reached = true;
                    return false;
                }
            }

            /*
             * Backward.
             *
             * if all tuples are fetched already then we return last tuple,
             * else - tuple before last returned.
             */
            if (*state).eof_reached {
                /*
                 * Seek position is pointing just past the zero tuplen at the
                 * end of file; back up to fetch last tuple's ending length
                 * word.  If seek fails we must have a completely empty file.
                 */
                nmoved = LogicalTapeBackspace((*state).result_tape, 2 * size_of::<c_uint>());
                if nmoved == 0 {
                    return false;
                } else if nmoved != 2 * size_of::<c_uint>() {
                    elog!(ERROR, "unexpected tape position");
                }
                (*state).eof_reached = false;
            } else {
                /*
                 * Back up and fetch previously-returned tuple's ending length
                 * word.  If seek fails, assume we are at start of file.
                 */
                nmoved = LogicalTapeBackspace((*state).result_tape, size_of::<c_uint>());
                if nmoved == 0 {
                    return false;
                } else if nmoved != size_of::<c_uint>() {
                    elog!(ERROR, "unexpected tape position");
                }
                tuplen = getlen((*state).result_tape, false);

                /*
                 * Back up to get ending length word of tuple before it.
                 */
                nmoved = LogicalTapeBackspace(
                    (*state).result_tape,
                    (tuplen as usize).wrapping_add(2 * size_of::<c_uint>()),
                );
                if nmoved == (tuplen as usize).wrapping_add(size_of::<c_uint>()) {
                    /*
                     * We backed up over the previous tuple, but there was no
                     * ending length word before it.  That means that the prev
                     * tuple is the first tuple in the file.  It is now the
                     * next to read in forward direction (not obviously right,
                     * but that is what in-memory case does).
                     */
                    return false;
                } else if nmoved != (tuplen as usize).wrapping_add(2 * size_of::<c_uint>()) {
                    elog!(ERROR, "bogus tuple length in backward scan");
                }
            }

            tuplen = getlen((*state).result_tape, false);

            /*
             * Now we have the length of the prior tuple, back up and read it.
             * Note: READTUP expects we are positioned after the initial
             * length word of the tuple, so back up to that point.
             */
            nmoved = LogicalTapeBackspace((*state).result_tape, tuplen as usize);
            if nmoved != tuplen as usize {
                elog!(ERROR, "bogus tuple length in backward scan");
            }
            READTUP(state, stup, (*state).result_tape, tuplen);

            /*
             * Remember the tuple we return, so that we can recycle its memory
             * on next call. (This can be NULL, in the Datum case).
             */
            (*state).lastReturnedTuple = (*stup).tuple;

            true
        }

        TSS_FINALMERGE => {
            Assert!(forward);
            /* We are managing memory ourselves, with the slab allocator. */
            Assert!((*state).slabAllocatorUsed);

            /*
             * The slab slot holding the tuple that we returned in previous
             * gettuple call can now be reused.
             */
            if !(*state).lastReturnedTuple.is_null() {
                RELEASE_SLAB_SLOT(state, (*state).lastReturnedTuple);
                (*state).lastReturnedTuple = null_mut();
            }

            /*
             * This code should match the inner loop of mergeonerun().
             */
            if (*state).memtupcount > 0 {
                let srcTapeIndex: c_int = (*(*state).memtuples.add(0)).srctape;
                let srcTape: *mut LogicalTape = *(*state).inputTapes.offset(srcTapeIndex as isize);
                /* uninitialized in the C; zeroed because READTUP() leaves curbyte unset
                 * and the tuple is then copied as a whole */
                let mut newtup: MaybeUninit<SortTuple> = MaybeUninit::zeroed();

                *stup = *(*state).memtuples.add(0);

                /*
                 * Remember the tuple we return, so that we can recycle its
                 * memory on next call. (This can be NULL, in the Datum case).
                 */
                (*state).lastReturnedTuple = (*stup).tuple;

                /*
                 * Pull next tuple from tape, and replace the returned tuple
                 * at top of the heap with it.
                 */
                if !mergereadnext(state, srcTape, newtup.as_mut_ptr()) {
                    /*
                     * If no more data, we've reached end of run on this tape.
                     * Remove the top node from the heap.
                     */
                    tuplesort_heap_delete_top(state);
                    (*state).nInputRuns -= 1;

                    /*
                     * Close the tape.  It'd go away at the end of the sort
                     * anyway, but better to release the memory early.
                     */
                    LogicalTapeClose(srcTape);
                    return true;
                }
                (*newtup.as_mut_ptr()).srctape = srcTapeIndex;
                tuplesort_heap_replace_top(state, newtup.as_mut_ptr());
                return true;
            }
            false
        }

        _ => {
            elog!(ERROR, "invalid tuplesort state");
            /* return false; keep compiler quiet: elog!(ERROR) has type ! here */
        }
    }
}

/*
 * Advance over N tuples in either forward or back direction,
 * without returning any data.  N==0 is a no-op.
 * Returns true if successful, false if ran out of tuples.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_skiptuples(
    state: *mut pg_sys::Tuplesortstate,
    mut ntuples: int64,
    forward: bool,
) -> bool {
    pg_func!(tuplesort_skiptuples);
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;
    let oldcontext: MemoryContext;

    /*
     * We don't actually support backwards skip yet, because no callers need
     * it.  The API is designed to allow for that later, though.
     */
    Assert!(forward);
    Assert!(ntuples >= 0);
    Assert!(!WORKER(state));

    match (*state).status {
        TSS_SORTEDINMEM => {
            if ((*state).memtupcount - (*state).current) as int64 >= ntuples {
                /* int += int64: computed in int64, converted back to int */
                (*state).current = ((*state).current as int64).wrapping_add(ntuples) as c_int;
                return true;
            }
            (*state).current = (*state).memtupcount;
            (*state).eof_reached = true;

            /*
             * Complain if caller tries to retrieve more tuples than
             * originally asked for in a bounded sort.  This is because
             * returning EOF here might be the wrong thing.
             */
            if (*state).bounded && (*state).current >= (*state).bound {
                elog!(ERROR, "retrieved too many tuples in a bounded sort");
            }

            false
        }

        TSS_SORTEDONTAPE | TSS_FINALMERGE => {
            /*
             * We could probably optimize these cases better, but for now it's
             * not worth the trouble.
             */
            oldcontext = MemoryContextSwitchTo((*state).base.sortcontext);
            /* while (ntuples-- > 0); ntuples is not read after the loop */
            while ntuples > 0 {
                ntuples -= 1;
                /* uninitialized in the C; zeroed because READTUP() leaves curbyte unset
                 * and the tuple is then copied as a whole */
                let mut stup: MaybeUninit<SortTuple> = MaybeUninit::zeroed();

                if !tuplesort_gettuple_common(
                    state as *mut pg_sys::Tuplesortstate,
                    forward,
                    stup.as_mut_ptr(),
                ) {
                    MemoryContextSwitchTo(oldcontext);
                    return false;
                }
                CHECK_FOR_INTERRUPTS();
            }
            MemoryContextSwitchTo(oldcontext);
            true
        }

        _ => {
            elog!(ERROR, "invalid tuplesort state");
            /* return false; keep compiler quiet: elog!(ERROR) has type ! here */
        }
    }
}

/*
 * tuplesort_merge_order - report merge order we'll use for given memory
 * (note: "merge order" just means the number of input tapes in the merge).
 *
 * This is exported for use by the planner.  allowedMem is in bytes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_merge_order(allowedMem: int64) -> c_int {
    let mut mOrder: c_int;

    /*----------
     * In the merge phase, we need buffer space for each input and output tape.
     * Each pass in the balanced merge algorithm reads from M input tapes, and
     * writes to N output tapes.  Each tape consumes TAPE_BUFFER_OVERHEAD bytes
     * of memory.  In addition to that, we want MERGE_BUFFER_SIZE workspace per
     * input tape.
     *
     * totalMem = M * (TAPE_BUFFER_OVERHEAD + MERGE_BUFFER_SIZE) +
     *            N * TAPE_BUFFER_OVERHEAD
     *
     * Except for the last and next-to-last merge passes, where there can be
     * fewer tapes left to process, M = N.  We choose M so that we have the
     * desired amount of memory available for the input buffers
     * (TAPE_BUFFER_OVERHEAD + MERGE_BUFFER_SIZE), given the total memory
     * available for the tape buffers (allowedMem).
     *
     * Note: you might be thinking we need to account for the memtuples[]
     * array in this calculation, but we effectively treat that as part of the
     * MERGE_BUFFER_SIZE workspace.
     *----------
     */
    /* int64 / int is computed in int64; the assignment converts to int */
    mOrder = (allowedMem / (2 * TAPE_BUFFER_OVERHEAD + MERGE_BUFFER_SIZE) as int64) as c_int;

    /*
     * Even in minimum memory, use at least a MINORDER merge.  On the other
     * hand, even when we have lots of memory, do not use more than a MAXORDER
     * merge.  Tapes are pretty cheap, but they're not entirely free.  Each
     * additional tape reduces the amount of memory available to build runs,
     * which in turn can cause the same sort to need more runs, which makes
     * merging slower even if it can still be done in a single pass.  Also,
     * high order merges are quite slow due to CPU cache effects; it can be
     * faster to pay the I/O cost of a multi-pass merge than to perform a
     * single merge pass across many hundreds of tapes.
     */
    mOrder = Max(mOrder, MINORDER);
    mOrder = Min(mOrder, MAXORDER);

    mOrder
}

/*
 * Helper function to calculate how much memory to allocate for the read buffer
 * of each input tape in a merge pass.
 *
 * 'avail_mem' is the amount of memory available for the buffers of all the
 *		tapes, both input and output.
 * 'nInputTapes' and 'nInputRuns' are the number of input tapes and runs.
 * 'maxOutputTapes' is the max. number of output tapes we should produce.
 */
unsafe fn merge_read_buffer_size(
    avail_mem: int64,
    nInputTapes: c_int,
    nInputRuns: c_int,
    maxOutputTapes: c_int,
) -> int64 {
    let nOutputRuns: c_int;
    let nOutputTapes: c_int;

    /*
     * How many output tapes will we produce in this pass?
     *
     * This is nInputRuns / nInputTapes, rounded up.
     */
    nOutputRuns = nInputRuns.wrapping_add(nInputTapes).wrapping_sub(1) / nInputTapes;

    nOutputTapes = Min(nOutputRuns, maxOutputTapes);

    /*
     * Each output tape consumes TAPE_BUFFER_OVERHEAD bytes of memory.  All
     * remaining memory is divided evenly between the input tapes.
     *
     * This also follows from the formula in tuplesort_merge_order, but here
     * we derive the input buffer size from the amount of memory available,
     * and M and N.
     */
    /* TAPE_BUFFER_OVERHEAD * nOutputTapes is int; the rest is int64 */
    Max(
        avail_mem.wrapping_sub(TAPE_BUFFER_OVERHEAD.wrapping_mul(nOutputTapes) as int64)
            / nInputTapes as int64,
        0 as int64,
    )
}

/*
 * inittapes - initialize for tape sorting.
 *
 * This is called only if we have found we won't sort in memory.
 */
unsafe fn inittapes(state: *mut Tuplesortstate, mergeruns: bool) {
    pg_func!(inittapes);
    Assert!(!LEADER(state));

    if mergeruns {
        /* Compute number of input tapes to use when merging */
        (*state).maxTapes = tuplesort_merge_order((*state).allowedMem);
    } else {
        /* Workers can sometimes produce single run, output without merge */
        Assert!(WORKER(state));
        (*state).maxTapes = MINORDER;
    }

    if trace_sort {
        elog!(
            LOG,
            "worker %d switching to external sort with %d tapes: %s",
            (*state).worker,
            (*state).maxTapes,
            pg_rusage_show(&raw const (*state).ru_start)
        );
    }

    /* Create the tape set */
    inittapestate(state, (*state).maxTapes);
    (*state).tapeset = LogicalTapeSetCreate(
        false,
        if !(*state).shared.is_null() {
            &raw mut (*(*state).shared).fileset
        } else {
            null_mut()
        },
        (*state).worker,
    );

    (*state).currentRun = 0;

    /*
     * Initialize logical tape arrays.
     */
    (*state).inputTapes = null_mut();
    (*state).nInputTapes = 0;
    (*state).nInputRuns = 0;

    (*state).outputTapes =
        palloc0(((*state).maxTapes as Size).wrapping_mul(size_of::<*mut LogicalTape>()))
            as *mut *mut LogicalTape;
    (*state).nOutputTapes = 0;
    (*state).nOutputRuns = 0;

    (*state).status = TSS_BUILDRUNS;

    selectnewtape(state);
}

/*
 * inittapestate - initialize generic tape management state
 */
unsafe fn inittapestate(state: *mut Tuplesortstate, maxTapes: c_int) {
    let tapeSpace: int64;

    /*
     * Decrease availMem to reflect the space needed for tape buffers; but
     * don't decrease it to the point that we have no room for tuples. (That
     * case is only likely to occur if sorting pass-by-value Datums; in all
     * other scenarios the memtuples[] array is unlikely to occupy more than
     * half of allowedMem.  In the pass-by-value case it's not important to
     * account for tuple space, so we don't care if LACKMEM becomes
     * inaccurate.)
     */
    tapeSpace = (maxTapes as int64).wrapping_mul(TAPE_BUFFER_OVERHEAD as int64);

    /* int64 + Size is computed in Size; allowedMem is converted to Size */
    if (tapeSpace as Size).wrapping_add(GetMemoryChunkSpace((*state).memtuples as *mut c_void))
        < (*state).allowedMem as Size
    {
        USEMEM(state, tapeSpace);
    }

    /*
     * Make sure that the temp file(s) underlying the tape set are created in
     * suitable temp tablespaces.  For parallel sorts, this should have been
     * called already, but it doesn't matter if it is called a second time.
     */
    PrepareTempTablespaces();
}

/*
 * selectnewtape -- select next tape to output to.
 *
 * This is called after finishing a run when we know another run
 * must be started.  This is used both when building the initial
 * runs, and during merge passes.
 */
unsafe fn selectnewtape(state: *mut Tuplesortstate) {
    /*
     * At the beginning of each merge pass, nOutputTapes and nOutputRuns are
     * both zero.  On each call, we create a new output tape to hold the next
     * run, until maxTapes is reached.  After that, we assign new runs to the
     * existing tapes in a round robin fashion.
     */
    if (*state).nOutputTapes < (*state).maxTapes {
        /* Create a new tape to hold the next run */
        Assert!((*(*state).outputTapes.offset((*state).nOutputRuns as isize)).is_null());
        Assert!((*state).nOutputRuns == (*state).nOutputTapes);
        (*state).destTape = LogicalTapeCreate((*state).tapeset);
        *(*state).outputTapes.offset((*state).nOutputTapes as isize) = (*state).destTape;
        (*state).nOutputTapes += 1;
        (*state).nOutputRuns += 1;
    } else {
        /*
         * We have reached the max number of tapes.  Append to an existing
         * tape.
         */
        (*state).destTape = *(*state)
            .outputTapes
            .offset(((*state).nOutputRuns % (*state).nOutputTapes) as isize);
        (*state).nOutputRuns += 1;
    }
}

/*
 * Initialize the slab allocation arena, for the given number of slots.
 */
unsafe fn init_slab_allocator(state: *mut Tuplesortstate, numSlots: c_int) {
    if numSlots > 0 {
        let mut p: *mut c_char;
        let mut i: c_int;

        /* numSlots * SLAB_SLOT_SIZE is int, converted to Size for palloc */
        (*state).slabMemoryBegin =
            palloc(numSlots.wrapping_mul(SLAB_SLOT_SIZE) as Size) as *mut c_char;
        (*state).slabMemoryEnd = (*state)
            .slabMemoryBegin
            .offset(numSlots.wrapping_mul(SLAB_SLOT_SIZE) as isize);
        (*state).slabFreeHead = (*state).slabMemoryBegin as *mut SlabSlot;
        USEMEM(state, numSlots.wrapping_mul(SLAB_SLOT_SIZE) as int64);

        p = (*state).slabMemoryBegin;
        i = 0;
        while i < numSlots - 1 {
            (*(p as *mut SlabSlot)).nextfree = p.offset(SLAB_SLOT_SIZE as isize) as *mut SlabSlot;
            p = p.offset(SLAB_SLOT_SIZE as isize);
            i += 1;
        }
        (*(p as *mut SlabSlot)).nextfree = null_mut();
    } else {
        (*state).slabMemoryEnd = null_mut();
        (*state).slabMemoryBegin = (*state).slabMemoryEnd;
        (*state).slabFreeHead = null_mut();
    }
    (*state).slabAllocatorUsed = true;
}

/*
 * mergeruns -- merge all the completed initial runs.
 *
 * This implements the Balanced k-Way Merge Algorithm.  All input data has
 * already been written to initial runs on tape (see dumptuples).
 */
unsafe fn mergeruns(state: *mut Tuplesortstate) {
    pg_func!(mergeruns);
    let mut tapenum: c_int;

    Assert!((*state).status == TSS_BUILDRUNS);
    Assert!((*state).memtupcount == 0);

    if !(*state).base.sortKeys.is_null() && (*(*state).base.sortKeys).abbrev_converter.is_some() {
        /*
         * If there are multiple runs to be merged, when we go to read back
         * tuples from disk, abbreviated keys will not have been stored, and
         * we don't care to regenerate them.  Disable abbreviation from this
         * point on.
         */
        (*(*state).base.sortKeys).abbrev_converter = None;
        (*(*state).base.sortKeys).comparator = (*(*state).base.sortKeys).abbrev_full_comparator;

        /* Not strictly necessary, but be tidy */
        (*(*state).base.sortKeys).abbrev_abort = None;
        (*(*state).base.sortKeys).abbrev_full_comparator = None;
    }

    /*
     * Reset tuple memory.  We've freed all the tuples that we previously
     * allocated.  We will use the slab allocator from now on.
     */
    MemoryContextResetOnly((*state).base.tuplecontext);

    /*
     * We no longer need a large memtuples array.  (We will allocate a smaller
     * one for the heap later.)
     */
    FREEMEM(
        state,
        GetMemoryChunkSpace((*state).memtuples as *mut c_void) as int64,
    );
    pfree((*state).memtuples as *mut c_void);
    (*state).memtuples = null_mut();

    /*
     * Initialize the slab allocator.  We need one slab slot per input tape,
     * for the tuples in the heap, plus one to hold the tuple last returned
     * from tuplesort_gettuple.  (If we're sorting pass-by-val Datums,
     * however, we don't need to do allocate anything.)
     *
     * In a multi-pass merge, we could shrink this allocation for the last
     * merge pass, if it has fewer tapes than previous passes, but we don't
     * bother.
     *
     * From this point on, we no longer use the USEMEM()/LACKMEM() mechanism
     * to track memory usage of individual tuples.
     */
    if (*state).base.tuples {
        init_slab_allocator(state, (*state).nOutputTapes + 1);
    } else {
        init_slab_allocator(state, 0);
    }

    /*
     * Allocate a new 'memtuples' array, for the heap.  It will hold one tuple
     * from each input tape.
     *
     * We could shrink this, too, between passes in a multi-pass merge, but we
     * don't bother.  (The initial input tapes are still in outputTapes.  The
     * number of input tapes will not increase between passes.)
     */
    (*state).memtupsize = (*state).nOutputTapes;
    (*state).memtuples = MemoryContextAlloc(
        (*state).base.maincontext,
        ((*state).nOutputTapes as Size).wrapping_mul(size_of::<SortTuple>()),
    ) as *mut SortTuple;
    USEMEM(
        state,
        GetMemoryChunkSpace((*state).memtuples as *mut c_void) as int64,
    );

    /*
     * Use all the remaining memory we have available for tape buffers among
     * all the input tapes.  At the beginning of each merge pass, we will
     * divide this memory between the input and output tapes in the pass.
     */
    (*state).tape_buffer_mem = (*state).availMem as usize;
    USEMEM(state, (*state).tape_buffer_mem as int64);
    if trace_sort {
        elog!(
            LOG,
            "worker %d using %zu KB of memory for tape buffers",
            (*state).worker,
            (*state).tape_buffer_mem / 1024
        );
    }

    loop {
        /*
         * On the first iteration, or if we have read all the runs from the
         * input tapes in a multi-pass merge, it's time to start a new pass.
         * Rewind all the output tapes, and make them inputs for the next
         * pass.
         */
        if (*state).nInputRuns == 0 {
            let input_buffer_size: int64;

            /* Close the old, emptied, input tapes */
            if (*state).nInputTapes > 0 {
                tapenum = 0;
                while tapenum < (*state).nInputTapes {
                    LogicalTapeClose(*(*state).inputTapes.offset(tapenum as isize));
                    tapenum += 1;
                }
                pfree((*state).inputTapes as *mut c_void);
            }

            /* Previous pass's outputs become next pass's inputs. */
            (*state).inputTapes = (*state).outputTapes;
            (*state).nInputTapes = (*state).nOutputTapes;
            (*state).nInputRuns = (*state).nOutputRuns;

            /*
             * Reset output tape variables.  The actual LogicalTapes will be
             * created as needed, here we only allocate the array to hold
             * them.
             */
            (*state).outputTapes =
                palloc0(((*state).nInputTapes as Size).wrapping_mul(size_of::<*mut LogicalTape>()))
                    as *mut *mut LogicalTape;
            (*state).nOutputTapes = 0;
            (*state).nOutputRuns = 0;

            /*
             * Redistribute the memory allocated for tape buffers, among the
             * new input and output tapes.
             */
            input_buffer_size = merge_read_buffer_size(
                (*state).tape_buffer_mem as int64,
                (*state).nInputTapes,
                (*state).nInputRuns,
                (*state).maxTapes,
            );

            if trace_sort {
                elog!(
                    LOG,
                    "starting merge pass of %d input runs on %d tapes, %lld KB of memory for each input tape: %s",
                    (*state).nInputRuns,
                    (*state).nInputTapes,
                    input_buffer_size / 1024,
                    pg_rusage_show(&raw const (*state).ru_start)
                );
            }

            /* Prepare the new input tapes for merge pass. */
            tapenum = 0;
            while tapenum < (*state).nInputTapes {
                LogicalTapeRewindForRead(
                    *(*state).inputTapes.offset(tapenum as isize),
                    input_buffer_size as usize,
                );
                tapenum += 1;
            }

            /*
             * If there's just one run left on each input tape, then only one
             * merge pass remains.  If we don't have to produce a materialized
             * sorted tape, we can stop at this point and do the final merge
             * on-the-fly.
             */
            if ((*state).base.sortopt & TUPLESORT_RANDOMACCESS) == 0
                && (*state).nInputRuns <= (*state).nInputTapes
                && !WORKER(state)
            {
                /* Tell logtape.c we won't be writing anymore */
                LogicalTapeSetForgetFreeSpace((*state).tapeset);
                /* Initialize for the final merge pass */
                beginmerge(state);
                (*state).status = TSS_FINALMERGE;
                return;
            }
        }

        /* Select an output tape */
        selectnewtape(state);

        /* Merge one run from each input tape. */
        mergeonerun(state);

        /*
         * If the input tapes are empty, and we output only one output run,
         * we're done.  The current output tape contains the final result.
         */
        if (*state).nInputRuns == 0 && (*state).nOutputRuns <= 1 {
            break;
        }
    }

    /*
     * Done.  The result is on a single run on a single tape.
     */
    (*state).result_tape = *(*state).outputTapes.add(0);
    if !WORKER(state) {
        LogicalTapeFreeze((*state).result_tape, null_mut());
    } else {
        worker_freeze_result_tape(state);
    }
    (*state).status = TSS_SORTEDONTAPE;

    /* Close all the now-empty input tapes, to release their read buffers. */
    tapenum = 0;
    while tapenum < (*state).nInputTapes {
        LogicalTapeClose(*(*state).inputTapes.offset(tapenum as isize));
        tapenum += 1;
    }
}

/*
 * Merge one run from each input tape.
 */
unsafe fn mergeonerun(state: *mut Tuplesortstate) {
    let mut srcTapeIndex: c_int;
    let mut srcTape: *mut LogicalTape;

    /*
     * Start the merge by loading one tuple from each active source tape into
     * the heap.
     */
    beginmerge(state);

    Assert!((*state).slabAllocatorUsed);

    /*
     * Execute merge by repeatedly extracting lowest tuple in heap, writing it
     * out, and replacing it with next tuple from same tape (if there is
     * another one).
     */
    while (*state).memtupcount > 0 {
        /* uninitialized in the C; zeroed because READTUP() leaves curbyte unset
         * and the tuple is then copied as a whole */
        let mut stup: MaybeUninit<SortTuple> = MaybeUninit::zeroed();

        /* write the tuple to destTape */
        srcTapeIndex = (*(*state).memtuples.add(0)).srctape;
        srcTape = *(*state).inputTapes.offset(srcTapeIndex as isize);
        WRITETUP(state, (*state).destTape, (*state).memtuples.add(0));

        /* recycle the slot of the tuple we just wrote out, for the next read */
        if !(*(*state).memtuples.add(0)).tuple.is_null() {
            RELEASE_SLAB_SLOT(state, (*(*state).memtuples.add(0)).tuple);
        }

        /*
         * pull next tuple from the tape, and replace the written-out tuple in
         * the heap with it.
         */
        if mergereadnext(state, srcTape, stup.as_mut_ptr()) {
            (*stup.as_mut_ptr()).srctape = srcTapeIndex;
            tuplesort_heap_replace_top(state, stup.as_mut_ptr());
        } else {
            tuplesort_heap_delete_top(state);
            (*state).nInputRuns -= 1;
        }
    }

    /*
     * When the heap empties, we're done.  Write an end-of-run marker on the
     * output tape.
     */
    markrunend((*state).destTape);
}

/*
 * beginmerge - initialize for a merge pass
 *
 * Fill the merge heap with the first tuple from each input tape.
 */
unsafe fn beginmerge(state: *mut Tuplesortstate) {
    let activeTapes: c_int;
    let mut srcTapeIndex: c_int;

    /* Heap should be empty here */
    Assert!((*state).memtupcount == 0);

    activeTapes = Min((*state).nInputTapes, (*state).nInputRuns);

    srcTapeIndex = 0;
    while srcTapeIndex < activeTapes {
        /* uninitialized in the C; zeroed because READTUP() leaves curbyte unset
         * and the tuple is then copied as a whole */
        let mut tup: MaybeUninit<SortTuple> = MaybeUninit::zeroed();

        if mergereadnext(
            state,
            *(*state).inputTapes.offset(srcTapeIndex as isize),
            tup.as_mut_ptr(),
        ) {
            (*tup.as_mut_ptr()).srctape = srcTapeIndex;
            tuplesort_heap_insert(state, tup.as_mut_ptr());
        }
        srcTapeIndex += 1;
    }
}

/*
 * mergereadnext - read next tuple from one merge input tape
 *
 * Returns false on EOF.
 */
unsafe fn mergereadnext(
    state: *mut Tuplesortstate,
    srcTape: *mut LogicalTape,
    stup: *mut SortTuple,
) -> bool {
    let tuplen: c_uint;

    /* read next tuple, if any */
    tuplen = getlen(srcTape, true);
    if tuplen == 0 {
        return false;
    }
    READTUP(state, stup, srcTape, tuplen);

    true
}

/*
 * dumptuples - remove tuples from memtuples and write initial run to tape
 *
 * When alltuples = true, dump everything currently in memory.  (This case is
 * only used at end of input data.)
 */
unsafe fn dumptuples(state: *mut Tuplesortstate, alltuples: bool) {
    pg_func!(dumptuples);
    let memtupwrite: c_int;
    let mut i: c_int;

    /*
     * Nothing to do if we still fit in available memory and have array slots,
     * unless this is the final call during initial run generation.
     */
    if (*state).memtupcount < (*state).memtupsize && !LACKMEM(state) && !alltuples {
        return;
    }

    /*
     * Final call might require no sorting, in rare cases where we just so
     * happen to have previously LACKMEM()'d at the point where exactly all
     * remaining tuples are loaded into memory, just before input was
     * exhausted.  In general, short final runs are quite possible, but avoid
     * creating a completely empty run.  In a worker, though, we must produce
     * at least one tape, even if it's empty.
     */
    if (*state).memtupcount == 0 && (*state).currentRun > 0 {
        return;
    }

    Assert!((*state).status == TSS_BUILDRUNS);

    /*
     * It seems unlikely that this limit will ever be exceeded, but take no
     * chances
     */
    if (*state).currentRun == INT_MAX {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "cannot have more than %d runs for an external sort",
                INT_MAX
            )
        );
    }

    if (*state).currentRun > 0 {
        selectnewtape(state);
    }

    (*state).currentRun += 1;

    if trace_sort {
        elog!(
            LOG,
            "worker %d starting quicksort of run %d: %s",
            (*state).worker,
            (*state).currentRun,
            pg_rusage_show(&raw const (*state).ru_start)
        );
    }

    /*
     * Sort all tuples accumulated within the allowed amount of memory for
     * this run.
     */
    tuplesort_sort_memtuples(state);

    if trace_sort {
        elog!(
            LOG,
            "worker %d finished quicksort of run %d: %s",
            (*state).worker,
            (*state).currentRun,
            pg_rusage_show(&raw const (*state).ru_start)
        );
    }

    memtupwrite = (*state).memtupcount;
    i = 0;
    while i < memtupwrite {
        let stup: *mut SortTuple = (*state).memtuples.offset(i as isize);

        WRITETUP(state, (*state).destTape, stup);
        i += 1;
    }

    (*state).memtupcount = 0;

    /*
     * Reset tuple memory.  We've freed all of the tuples that we previously
     * allocated.  It's important to avoid fragmentation when there is a stark
     * change in the sizes of incoming tuples.  In bounded sorts,
     * fragmentation due to AllocSetFree's bucketing by size class might be
     * particularly bad if this step wasn't taken.
     */
    MemoryContextReset((*state).base.tuplecontext);

    /*
     * Now update the memory accounting to subtract the memory used by the
     * tuple.
     */
    FREEMEM(state, (*state).tupleMem);
    (*state).tupleMem = 0;

    markrunend((*state).destTape);

    if trace_sort {
        elog!(
            LOG,
            "worker %d finished writing run %d to tape %d: %s",
            (*state).worker,
            (*state).currentRun,
            ((*state).currentRun - 1) % (*state).nOutputTapes + 1,
            pg_rusage_show(&raw const (*state).ru_start)
        );
    }
}

/*
 * tuplesort_rescan		- rewind and replay the scan
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_rescan(state: *mut pg_sys::Tuplesortstate) {
    pg_func!(tuplesort_rescan);
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*state).base.sortcontext);

    Assert!(((*state).base.sortopt & TUPLESORT_RANDOMACCESS) != 0);

    match (*state).status {
        TSS_SORTEDINMEM => {
            (*state).current = 0;
            (*state).eof_reached = false;
            (*state).markpos_offset = 0;
            (*state).markpos_eof = false;
        }
        TSS_SORTEDONTAPE => {
            LogicalTapeRewindForRead((*state).result_tape, 0);
            (*state).eof_reached = false;
            (*state).markpos_block = 0;
            (*state).markpos_offset = 0;
            (*state).markpos_eof = false;
        }
        _ => {
            elog!(ERROR, "invalid tuplesort state");
        }
    }

    MemoryContextSwitchTo(oldcontext);
}

/*
 * tuplesort_markpos	- saves current position in the merged sort file
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_markpos(state: *mut pg_sys::Tuplesortstate) {
    pg_func!(tuplesort_markpos);
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*state).base.sortcontext);

    Assert!(((*state).base.sortopt & TUPLESORT_RANDOMACCESS) != 0);

    match (*state).status {
        TSS_SORTEDINMEM => {
            (*state).markpos_offset = (*state).current;
            (*state).markpos_eof = (*state).eof_reached;
        }
        TSS_SORTEDONTAPE => {
            LogicalTapeTell(
                (*state).result_tape,
                &raw mut (*state).markpos_block,
                &raw mut (*state).markpos_offset,
            );
            (*state).markpos_eof = (*state).eof_reached;
        }
        _ => {
            elog!(ERROR, "invalid tuplesort state");
        }
    }

    MemoryContextSwitchTo(oldcontext);
}

/*
 * tuplesort_restorepos - restores current position in merged sort file to
 *						  last saved position
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_restorepos(state: *mut pg_sys::Tuplesortstate) {
    pg_func!(tuplesort_restorepos);
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;
    let oldcontext: MemoryContext = MemoryContextSwitchTo((*state).base.sortcontext);

    Assert!(((*state).base.sortopt & TUPLESORT_RANDOMACCESS) != 0);

    match (*state).status {
        TSS_SORTEDINMEM => {
            (*state).current = (*state).markpos_offset;
            (*state).eof_reached = (*state).markpos_eof;
        }
        TSS_SORTEDONTAPE => {
            LogicalTapeSeek(
                (*state).result_tape,
                (*state).markpos_block,
                (*state).markpos_offset,
            );
            (*state).eof_reached = (*state).markpos_eof;
        }
        _ => {
            elog!(ERROR, "invalid tuplesort state");
        }
    }

    MemoryContextSwitchTo(oldcontext);
}

/*
 * tuplesort_get_stats - extract summary statistics
 *
 * This can be called after tuplesort_performsort() finishes to obtain
 * printable summary information about how the sort was performed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_get_stats(
    state: *mut pg_sys::Tuplesortstate,
    stats: *mut TuplesortInstrumentation,
) {
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;

    /*
     * Note: it might seem we should provide both memory and disk usage for a
     * disk-based sort.  However, the current code doesn't track memory space
     * accurately once we have begun to return tuples to the caller (since we
     * don't account for pfree's the caller is expected to do), so we cannot
     * rely on availMem in a disk sort.  This does not seem worth the overhead
     * to fix.  Is it worth creating an API for the memory context code to
     * tell us how much is actually used in sortcontext?
     */
    tuplesort_updatemax(state);

    if (*state).isMaxSpaceDisk {
        (*stats).spaceType = SORT_SPACE_TYPE_DISK;
    } else {
        (*stats).spaceType = SORT_SPACE_TYPE_MEMORY;
    }
    (*stats).spaceUsed = (*state).maxSpace.wrapping_add(1023) / 1024;

    match (*state).maxSpaceStatus {
        TSS_SORTEDINMEM => {
            if (*state).boundUsed {
                (*stats).sortMethod = SORT_TYPE_TOP_N_HEAPSORT;
            } else {
                (*stats).sortMethod = SORT_TYPE_QUICKSORT;
            }
        }
        TSS_SORTEDONTAPE => {
            (*stats).sortMethod = SORT_TYPE_EXTERNAL_SORT;
        }
        TSS_FINALMERGE => {
            (*stats).sortMethod = SORT_TYPE_EXTERNAL_MERGE;
        }
        _ => {
            (*stats).sortMethod = SORT_TYPE_STILL_IN_PROGRESS;
        }
    }
}

/*
 * Convert TuplesortMethod to a string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_method_name(m: TuplesortMethod) -> *const c_char {
    match m {
        SORT_TYPE_STILL_IN_PROGRESS => return c"still in progress".as_ptr(),
        SORT_TYPE_TOP_N_HEAPSORT => return c"top-N heapsort".as_ptr(),
        SORT_TYPE_QUICKSORT => return c"quicksort".as_ptr(),
        SORT_TYPE_EXTERNAL_SORT => return c"external sort".as_ptr(),
        SORT_TYPE_EXTERNAL_MERGE => return c"external merge".as_ptr(),
        _ => {}
    }

    c"unknown".as_ptr()
}

/*
 * Convert TuplesortSpaceType to a string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_space_type_name(t: TuplesortSpaceType) -> *const c_char {
    Assert!(t == SORT_SPACE_TYPE_DISK || t == SORT_SPACE_TYPE_MEMORY);
    if t == SORT_SPACE_TYPE_DISK {
        c"Disk".as_ptr()
    } else {
        c"Memory".as_ptr()
    }
}

/*
 * Heap manipulation routines, per Knuth's Algorithm 5.2.3H.
 */

/*
 * Convert the existing unordered array of SortTuples to a bounded heap,
 * discarding all but the smallest "state->bound" tuples.
 *
 * When working with a bounded heap, we want to keep the largest entry
 * at the root (array entry zero), instead of the smallest as in the normal
 * sort case.  This allows us to discard the largest entry cheaply.
 * Therefore, we temporarily reverse the sort direction.
 */
unsafe fn make_bounded_heap(state: *mut Tuplesortstate) {
    let tupcount: c_int = (*state).memtupcount;
    let mut i: c_int;

    Assert!((*state).status == TSS_INITIAL);
    Assert!((*state).bounded);
    Assert!(tupcount >= (*state).bound);
    Assert!(SERIAL(state));

    /* Reverse sort direction so largest entry will be at root */
    reversedirection(state);

    (*state).memtupcount = 0; /* make the heap empty */
    i = 0;
    while i < tupcount {
        if (*state).memtupcount < (*state).bound {
            /* Insert next tuple into heap */
            /* Must copy source tuple to avoid possible overwrite */
            let mut stup: SortTuple = *(*state).memtuples.offset(i as isize);

            tuplesort_heap_insert(state, &raw mut stup);
        } else {
            /*
             * The heap is full.  Replace the largest entry with the new
             * tuple, or just discard it, if it's larger than anything already
             * in the heap.
             */
            if COMPARETUP(
                state,
                (*state).memtuples.offset(i as isize),
                (*state).memtuples.add(0),
            ) <= 0
            {
                free_sort_tuple(state, (*state).memtuples.offset(i as isize));
                CHECK_FOR_INTERRUPTS();
            } else {
                tuplesort_heap_replace_top(state, (*state).memtuples.offset(i as isize));
            }
        }
        i += 1;
    }

    Assert!((*state).memtupcount == (*state).bound);
    (*state).status = TSS_BOUNDED;
}

/*
 * Convert the bounded heap to a properly-sorted array
 */
/* the loop's condition changes through tuplesort_heap_delete_top's pointer */
#[allow(clippy::while_immutable_condition)]
unsafe fn sort_bounded_heap(state: *mut Tuplesortstate) {
    let tupcount: c_int = (*state).memtupcount;

    Assert!((*state).status == TSS_BOUNDED);
    Assert!((*state).bounded);
    Assert!(tupcount == (*state).bound);
    Assert!(SERIAL(state));

    /*
     * We can unheapify in place because each delete-top call will remove the
     * largest entry, which we can promptly store in the newly freed slot at
     * the end.  Once we're down to a single-entry heap, we're done.
     */
    while (*state).memtupcount > 1 {
        let stup: SortTuple = *(*state).memtuples.add(0);

        /* this sifts-up the next-largest entry and decreases memtupcount */
        tuplesort_heap_delete_top(state);
        *(*state).memtuples.offset((*state).memtupcount as isize) = stup;
    }
    (*state).memtupcount = tupcount;

    /*
     * Reverse sort direction back to the original state.  This is not
     * actually necessary but seems like a good idea for tidiness.
     */
    reversedirection(state);

    (*state).status = TSS_SORTEDINMEM;
    (*state).boundUsed = true;
}

/* radix sort routines */

/*
 * Retrieve byte from datum, indexed by 'level': 0 for MSB, 7 for LSB
 */
#[inline]
unsafe fn current_byte(key: Datum, level: c_int) -> uint8 {
    /* computed in size_t, converted to int */
    let shift: c_int = ((size_of::<Datum>() - 1).wrapping_sub(level as usize))
        .wrapping_mul(BITS_PER_BYTE as usize) as c_int;

    ((key >> shift) & 0xFF) as uint8
}

/*
 * Normalize datum such that unsigned comparison is order-preserving,
 * taking ASC/DESC into account as well.
 *
 * The comparators are compared by address, as the C does: the names are
 * this file's own exported functions, which is what other files store in
 * ssup->comparator.
 */
#[inline]
#[allow(unpredictable_function_pointer_comparisons)]
unsafe fn normalize_datum(orig: Datum, ssup: SortSupport) -> Datum {
    let mut norm_datum1: Datum;

    if (*ssup).comparator == Some(ssup_datum_signed_cmp) {
        norm_datum1 = orig
            .wrapping_add(Int64GetDatum(PG_INT64_MAX))
            .wrapping_add(1);
    } else if (*ssup).comparator == Some(ssup_datum_int32_cmp) {
        /*
         * First truncate to uint32. Technically, we don't need to do this,
         * but it forces the upper half of the datum to be zero regardless of
         * sign.
         */
        let u32: uint32 = DatumGetUInt32(orig)
            .wrapping_add(PG_INT32_MAX as uint32)
            .wrapping_add(1);

        norm_datum1 = UInt32GetDatum(u32);
    } else {
        Assert!((*ssup).comparator == Some(ssup_datum_unsigned_cmp));
        norm_datum1 = orig;
    }

    if (*ssup).ssup_reverse {
        norm_datum1 = !norm_datum1;
    }

    norm_datum1
}

/*
 * PERF: the counting loop of radix_sort_recursive(), for one of
 * normalize_datum()'s three comparators, chosen by the caller as
 * normalize_datum() chooses it.  normalize_datum() tests the comparator and
 * ssup_reverse for every tuple; here the comparator is the KIND parameter
 * and the reversal is an exclusive-or with all ones (~x) or with zero (x),
 * taken once.  Each tuple gets the same normalized datum, the same curbyte
 * and the same count, and common_upper_bits the same bits, in the same
 * order, with CHECK_FOR_INTERRUPTS() at the same place.
 */
const RADIX_UNSIGNED: c_int = 0;
const RADIX_SIGNED: c_int = 1;
const RADIX_INT32: c_int = 2;

#[inline(always)]
unsafe fn radix_count<const KIND: c_int>(
    begin: *mut SortTuple,
    n_elems: usize,
    level: c_int,
    ssup: SortSupport,
    ref_datum: Datum,
    partitions: &mut [RadixSortInfo; 256],
    common_upper_bits: &mut Datum,
) {
    let flip: Datum = if (*ssup).ssup_reverse { !0 } else { 0 };
    let mut common: Datum = *common_upper_bits;
    let end: *mut SortTuple = begin.add(n_elems);
    let mut st: *mut SortTuple = begin;

    while st < end {
        let orig: Datum = (*st).datum1;
        let norm: Datum = match KIND {
            RADIX_SIGNED => orig
                .wrapping_add(Int64GetDatum(PG_INT64_MAX))
                .wrapping_add(1),
            RADIX_INT32 => UInt32GetDatum(
                DatumGetUInt32(orig)
                    .wrapping_add(PG_INT32_MAX as uint32)
                    .wrapping_add(1),
            ),
            _ => orig,
        };
        let this_datum: Datum = norm ^ flip;
        let this_partition: uint8;

        /* accumulate bits different from the reference datum */
        common |= ref_datum ^ this_datum;

        /* extract the byte for this level from the normalized datum */
        this_partition = current_byte(this_datum, level);

        /* save it for the permutation step */
        (*st).curbyte = this_partition;

        partitions[this_partition as usize].u.count += 1;

        CHECK_FOR_INTERRUPTS();
        st = st.add(1);
    }
    *common_upper_bits = common;
}

/*
 * radix_sort_recursive
 *
 * Radix sort by (pass-by-value) datum1, diverting to qsort_tuple()
 * for tiebreaks.
 *
 * This is a modification of ska_byte_sort() from
 * https://github.com/skarupke/ska_sort
 * The original copyright notice follows:
 *
 * Copyright Malte Skarupke 2016.
 * Distributed under the Boost Software License, Version 1.0.
 *
 * Boost Software License - Version 1.0 - August 17th, 2003
 *
 * Permission is hereby granted, free of charge, to any person or organization
 * obtaining a copy of the software and accompanying documentation covered by
 * this license (the "Software") to use, reproduce, display, distribute,
 * execute, and transmit the Software, and to prepare derivative works of the
 * Software, and to permit third-parties to whom the Software is furnished to
 * do so, all subject to the following:
 *
 * The copyright notices in the Software and this entire statement, including
 * the above license grant, this restriction and the following disclaimer,
 * must be included in all copies of the Software, in whole or in part, and
 * all derivative works of the Software, unless such copies or derivative
 * works are solely in the form of machine-executable object code generated by
 * a source language processor.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE, TITLE AND NON-INFRINGEMENT. IN NO EVENT
 * SHALL THE COPYRIGHT HOLDERS OR ANYONE DISTRIBUTING THE SOFTWARE BE LIABLE
 * FOR ANY DAMAGES OR OTHER LIABILITY, WHETHER IN CONTRACT, TORT OR OTHERWISE,
 * ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
 * DEALINGS IN THE SOFTWARE.
 */
unsafe fn radix_sort_recursive(
    begin: *mut SortTuple,
    n_elems: usize,
    level: c_int,
    state: *mut Tuplesortstate,
) {
    /* RadixSortInfo partitions[256] = {0}; */
    let mut partitions: [RadixSortInfo; 256] = core::mem::zeroed();
    /* uninitialized in the C */
    let mut remaining_partitions: [uint8; 256] = [0; 256];
    let mut total: usize = 0;
    let mut num_partitions: c_int = 0;
    let mut num_remaining: c_int;
    let ssup: SortSupport = (*state).base.sortKeys.add(0);
    let ref_datum: Datum;
    let mut common_upper_bits: Datum = 0;
    let mut start_offset: usize = 0;
    let mut partition_begin: *mut SortTuple = begin;
    let next_level: c_int;

    /* count number of occurrences of each byte */
    ref_datum = normalize_datum((*begin.add(0)).datum1, ssup);
    /*
     * PERF: the loop below, with normalize_datum()'s choice of comparator and
     * its ssup_reverse test made once: radix_count() (see there).
     */
    #[allow(unpredictable_function_pointer_comparisons)]
    if (*ssup).comparator == Some(ssup_datum_signed_cmp) {
        radix_count::<RADIX_SIGNED>(
            begin,
            n_elems,
            level,
            ssup,
            ref_datum,
            &mut partitions,
            &mut common_upper_bits,
        );
    } else if (*ssup).comparator == Some(ssup_datum_int32_cmp) {
        radix_count::<RADIX_INT32>(
            begin,
            n_elems,
            level,
            ssup,
            ref_datum,
            &mut partitions,
            &mut common_upper_bits,
        );
    } else {
        radix_count::<RADIX_UNSIGNED>(
            begin,
            n_elems,
            level,
            ssup,
            ref_datum,
            &mut partitions,
            &mut common_upper_bits,
        );
    }

    /* compute partition offsets */
    let mut i: c_int = 0;
    while i < 256 {
        let count: usize = partitions[i as usize].u.count;

        if count != 0 {
            partitions[i as usize].u.offset = total;
            total += count;
            remaining_partitions[num_partitions as usize] = i as uint8;
            num_partitions += 1;
        }
        partitions[i as usize].next_offset = total;
        i += 1;
    }

    /*
     * Swap tuples to correct partition.
     *
     * In traditional American flag sort, a swap sends the current element to
     * the correct partition, but the array pointer only advances if the
     * partner of the swap happens to be an element that belongs in the
     * current partition. That only requires one pass through the array, but
     * the disadvantage is we don't know if the pointer can advance until the
     * swap completes. Here lies the most interesting innovation from the
     * upstream ska_byte_sort: After initiating the swap, we immediately
     * proceed to the next element. This makes better use of CPU pipelining,
     * but also means that we will often need multiple iterations of this
     * loop. ska_byte_sort() maintains a separate list of which partitions
     * haven't finished, which is updated every loop iteration. Here we simply
     * check each partition during every iteration.
     *
     * If we started with a single partition, there is nothing to do. If a
     * previous loop iteration results in only one partition that hasn't been
     * counted as sorted, we know it's actually sorted and can exit the loop.
     */
    num_remaining = num_partitions;
    while num_remaining > 1 {
        /* start the count over */
        num_remaining = num_partitions;

        let mut i: c_int = 0;
        while i < num_partitions {
            let idx: uint8 = remaining_partitions[i as usize];

            let mut st: *mut SortTuple = begin.add(partitions[idx as usize].u.offset);
            while st < begin.add(partitions[idx as usize].next_offset) {
                /* partitions[st->curbyte].offset++ */
                let offset: usize = partitions[(*st).curbyte as usize].u.offset;
                partitions[(*st).curbyte as usize].u.offset += 1;
                let tmp: SortTuple;

                /* swap current tuple with destination position */
                Assert!(offset < n_elems);
                tmp = *st;
                *st = *begin.add(offset);
                *begin.add(offset) = tmp;

                CHECK_FOR_INTERRUPTS();
                st = st.add(1);
            }

            /* Is this partition sorted? */
            if partitions[idx as usize].u.offset == partitions[idx as usize].next_offset {
                num_remaining -= 1;
            }
            i += 1;
        }
    }

    /* recurse */

    if num_partitions == 1 {
        /*
         * There is only one distinct byte at the current level. It can happen
         * that some subsequent bytes are also the same for all input values,
         * such as the upper bytes of small integers. To skip unproductive
         * passes for that case, we compute the level where the input has more
         * than one distinct byte, so that the next recursion can start there.
         */
        if common_upper_bits == 0 {
            next_level = size_of::<Datum>() as c_int;
        } else {
            let diffpos: c_int;

            /*
             * The upper bits of common_upper_bits are zero where all datums
             * have the same bits.
             */
            diffpos = pg_leftmost_one_pos64(DatumGetUInt64(common_upper_bits));
            /* computed in size_t, converted to int */
            next_level = ((size_of::<Datum>() - 1).wrapping_sub((diffpos / BITS_PER_BYTE) as usize))
                as c_int;
        }
    } else {
        next_level = level + 1;
    }

    Assert!(next_level > level);

    let mut rp: *mut uint8 = (&raw mut remaining_partitions) as *mut uint8;
    while rp < ((&raw mut remaining_partitions) as *mut uint8).offset(num_partitions as isize) {
        let end_offset: usize = partitions[*rp as usize].next_offset;
        let partition_end: *mut SortTuple = begin.add(end_offset);
        let num_elements: usize = end_offset - start_offset;

        if num_elements > 1 {
            /* int next_level is converted to size_t */
            if (next_level as usize) < size_of::<Datum>() {
                if num_elements < QSORT_THRESHOLD as usize {
                    qsort_tuple_fast(
                        partition_begin,
                        num_elements,
                        (*state).base.comparetup,
                        state as *mut pg_sys::Tuplesortstate,
                    );
                } else {
                    radix_sort_recursive(partition_begin, num_elements, next_level, state);
                }
            } else if (*state).base.onlyKey.is_null() {
                /*
                 * We've finished radix sort on all bytes of the pass-by-value
                 * datum (possibly abbreviated), now sort using the tiebreak
                 * comparator.
                 */
                prefetch_sort_tuples(partition_begin, num_elements);
                qsort_tuple_fast(
                    partition_begin,
                    num_elements,
                    (*state).base.comparetup_tiebreak,
                    state as *mut pg_sys::Tuplesortstate,
                );
            }
        }

        start_offset = end_offset;
        partition_begin = partition_end;
        rp = rp.add(1);
    }
}

/*
 * Entry point for radix_sort_recursive
 *
 * Partition tuples by isnull1, then sort both partitions, using
 * radix sort on the NOT NULL partition if it's large enough.
 */
unsafe fn radix_sort_tuple(data: *mut SortTuple, n: usize, state: *mut Tuplesortstate) {
    let nulls_first: bool = (*(*state).base.sortKeys.add(0)).ssup_nulls_first;
    let null_start: *mut SortTuple;
    let not_null_start: *mut SortTuple;
    let mut d1: usize = 0;
    let d2: usize;
    let null_count: usize;
    let not_null_count: usize;

    /*
     * Find the first NOT NULL if NULLS FIRST, or first NULL if NULLS LAST.
     * This also serves as a quick check for the common case where all tuples
     * are NOT NULL in the first sort key with the default order ASC NULLS
     * LAST.
     */
    while d1 < n && (*data.add(d1)).isnull1 == nulls_first {
        d1 += 1;
        CHECK_FOR_INTERRUPTS();
    }

    /*
     * If we have more than one tuple left after the quick check, partition
     * the remainder using branchless cyclic permutation, based on
     * https://orlp.net/blog/branchless-lomuto-partitioning/
     */
    Assert!(n > 0);
    if d1 < n.wrapping_sub(1) {
        let mut i: usize = d1;
        let mut j: usize = d1;
        let tmp: SortTuple = *data.add(d1); /* create gap at front */

        while j < n - 1 {
            /* gap is at j, move i's element to gap */
            *data.add(j) = *data.add(i);
            /* advance j to the first unknown element */
            j += 1;
            /* move the first unknown element back to i */
            *data.add(i) = *data.add(j);
            /* advance i if this element belongs in the left partition */
            i += ((*data.add(i)).isnull1 == nulls_first) as usize;

            CHECK_FOR_INTERRUPTS();
        }

        /* place gap between left and right partitions */
        *data.add(j) = *data.add(i);
        /* restore the saved element */
        *data.add(i) = tmp;
        /* assign it to the correct partition */
        i += ((*data.add(i)).isnull1 == nulls_first) as usize;

        /* d1 is now the number of elements in the left partition */
        d1 = i;
    }

    d2 = n - d1;

    /* set pointers and counts for each partition */
    if nulls_first {
        null_start = data;
        null_count = d1;
        not_null_start = data.add(d1);
        not_null_count = d2;
    } else {
        not_null_start = data;
        not_null_count = d1;
        null_start = data.add(d1);
        null_count = d2;
    }

    let mut st: *mut SortTuple = null_start;
    while st < null_start.add(null_count) {
        Assert!((*st).isnull1);
        st = st.add(1);
    }
    let mut st: *mut SortTuple = not_null_start;
    while st < not_null_start.add(not_null_count) {
        Assert!(!(*st).isnull1);
        st = st.add(1);
    }

    /*
     * Sort the NULL partition using tiebreak comparator, if necessary.
     */
    if (*state).base.onlyKey.is_null() && null_count > 1 {
        qsort_tuple_fast(
            null_start,
            null_count,
            (*state).base.comparetup_tiebreak,
            state as *mut pg_sys::Tuplesortstate,
        );
    }

    /*
     * Sort the NOT NULL partition, using radix sort if large enough,
     * otherwise fall back to quicksort.
     */
    if not_null_count < QSORT_THRESHOLD as usize {
        qsort_tuple_fast(
            not_null_start,
            not_null_count,
            (*state).base.comparetup,
            state as *mut pg_sys::Tuplesortstate,
        );
    } else {
        let mut presorted: bool = true;

        let mut st: *mut SortTuple = not_null_start.add(1);
        while st < not_null_start.add(not_null_count) {
            if COMPARETUP(state, st.sub(1), st) > 0 {
                presorted = false;
                break;
            }

            CHECK_FOR_INTERRUPTS();
            st = st.add(1);
        }

        if presorted {
            return;
        } else {
            radix_sort_recursive(not_null_start, not_null_count, 0, state);
        }
    }
}

/* Verify in-memory sort using standard comparator. */
unsafe fn verify_memtuples_sorted(state: *mut Tuplesortstate) {
    if ASSERT_CHECKING {
        let mut st: *mut SortTuple = (*state).memtuples.add(1);
        while st < (*state).memtuples.offset((*state).memtupcount as isize) {
            Assert!(COMPARETUP(state, st.sub(1), st) <= 0);
            st = st.add(1);
        }
    }
}

/*
 * Sort all memtuples using specialized routines.
 *
 * Quicksort or radix sort is used for small in-memory sorts,
 * and external sort runs.
 */
#[allow(unpredictable_function_pointer_comparisons)]
unsafe fn tuplesort_sort_memtuples(state: *mut Tuplesortstate) {
    Assert!(!LEADER(state));

    if (*state).memtupcount > 1 {
        /*
         * Do we have the leading column's value or abbreviation in datum1?
         */
        if (*state).base.haveDatum1 && !(*state).base.sortKeys.is_null() {
            let ssup: SortSupport = (*state).base.sortKeys.add(0);

            /* Does it compare as an integer? */
            if (*state).memtupcount >= QSORT_THRESHOLD
                && ((*ssup).comparator == Some(ssup_datum_unsigned_cmp)
                    || (*ssup).comparator == Some(ssup_datum_signed_cmp)
                    || (*ssup).comparator == Some(ssup_datum_int32_cmp))
            {
                radix_sort_tuple((*state).memtuples, (*state).memtupcount as usize, state);
                verify_memtuples_sorted(state);
                return;
            }
        }

        /* Can we use the single-key sort function? */
        if !(*state).base.onlyKey.is_null() {
            qsort_ssup(
                (*state).memtuples,
                (*state).memtupcount as usize,
                (*state).base.onlyKey,
            );
        } else {
            qsort_tuple_fast(
                (*state).memtuples,
                (*state).memtupcount as usize,
                (*state).base.comparetup,
                state as *mut pg_sys::Tuplesortstate,
            );
        }
    }
}

/*
 * Insert a new tuple into an empty or existing heap, maintaining the
 * heap invariant.  Caller is responsible for ensuring there's room.
 *
 * Note: For some callers, tuple points to a memtuples[] entry above the
 * end of the heap.  This is safe as long as it's not immediately adjacent
 * to the end of the heap (ie, in the [memtupcount] array entry) --- if it
 * is, it might get overwritten before being moved into the heap!
 */
unsafe fn tuplesort_heap_insert(state: *mut Tuplesortstate, tuple: *mut SortTuple) {
    let memtuples: *mut SortTuple;
    let mut j: c_int;

    memtuples = (*state).memtuples;
    Assert!((*state).memtupcount < (*state).memtupsize);

    CHECK_FOR_INTERRUPTS();

    /*
     * Sift-up the new entry, per Knuth 5.2.3 exercise 16. Note that Knuth is
     * using 1-based array indexes, not 0-based.
     */
    j = (*state).memtupcount;
    (*state).memtupcount += 1;
    while j > 0 {
        let i: c_int = (j - 1) >> 1;

        if COMPARETUP(state, tuple, memtuples.offset(i as isize)) >= 0 {
            break;
        }
        *memtuples.offset(j as isize) = *memtuples.offset(i as isize);
        j = i;
    }
    *memtuples.offset(j as isize) = *tuple;
}

/*
 * Remove the tuple at state->memtuples[0] from the heap.  Decrement
 * memtupcount, and sift up to maintain the heap invariant.
 *
 * The caller has already free'd the tuple the top node points to,
 * if necessary.
 */
unsafe fn tuplesort_heap_delete_top(state: *mut Tuplesortstate) {
    let memtuples: *mut SortTuple = (*state).memtuples;
    let tuple: *mut SortTuple;

    (*state).memtupcount -= 1;
    if (*state).memtupcount <= 0 {
        return;
    }

    /*
     * Remove the last tuple in the heap, and re-insert it, by replacing the
     * current top node with it.
     */
    tuple = memtuples.offset((*state).memtupcount as isize);
    tuplesort_heap_replace_top(state, tuple);
}

/*
 * Replace the tuple at state->memtuples[0] with a new tuple.  Sift up to
 * maintain the heap invariant.
 *
 * This corresponds to Knuth's "sift-up" algorithm (Algorithm 5.2.3H,
 * Heapsort, steps H3-H8).
 */
unsafe fn tuplesort_heap_replace_top(state: *mut Tuplesortstate, tuple: *mut SortTuple) {
    let memtuples: *mut SortTuple = (*state).memtuples;
    let mut i: c_uint;
    let n: c_uint;

    Assert!((*state).memtupcount >= 1);

    CHECK_FOR_INTERRUPTS();

    /*
     * state->memtupcount is "int", but we use "unsigned int" for i, j, n.
     * This prevents overflow in the "2 * i + 1" calculation, since at the top
     * of the loop we must have i < n <= INT_MAX <= UINT_MAX/2.
     */
    n = (*state).memtupcount as c_uint;
    i = 0; /* i is where the "hole" is */
    loop {
        let mut j: c_uint = 2 * i + 1;

        if j >= n {
            break;
        }
        if j + 1 < n
            && COMPARETUP(
                state,
                memtuples.add(j as usize),
                memtuples.add((j + 1) as usize),
            ) > 0
        {
            j += 1;
        }
        if COMPARETUP(state, tuple, memtuples.add(j as usize)) <= 0 {
            break;
        }
        *memtuples.add(i as usize) = *memtuples.add(j as usize);
        i = j;
    }
    *memtuples.add(i as usize) = *tuple;
}

/*
 * Function to reverse the sort direction from its current state
 *
 * It is not safe to call this when performing hash tuplesorts
 */
unsafe fn reversedirection(state: *mut Tuplesortstate) {
    let mut sortKey: SortSupport = (*state).base.sortKeys;
    let mut nkey: c_int;

    nkey = 0;
    while nkey < (*state).base.nKeys {
        (*sortKey).ssup_reverse = !(*sortKey).ssup_reverse;
        (*sortKey).ssup_nulls_first = !(*sortKey).ssup_nulls_first;
        nkey += 1;
        sortKey = sortKey.add(1);
    }
}

/*
 * Tape interface routines
 */

unsafe fn getlen(tape: *mut LogicalTape, eofOK: bool) -> c_uint {
    pg_func!(getlen);
    let mut len: c_uint = 0; /* uninitialized in the C; filled in by the read */

    if LogicalTapeRead(tape, (&raw mut len) as *mut c_void, size_of::<c_uint>())
        != size_of::<c_uint>()
    {
        elog!(ERROR, "unexpected end of tape");
    }
    if len == 0 && !eofOK {
        elog!(ERROR, "unexpected end of data");
    }
    len
}

unsafe fn markrunend(tape: *mut LogicalTape) {
    let len: c_uint = 0;

    LogicalTapeWrite(tape, (&raw const len) as *const c_void, size_of::<c_uint>());
}

/*
 * Get memory for tuple from within READTUP() routine.
 *
 * We use next free slot from the slab allocator, or palloc() if the tuple
 * is too large for that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_readtup_alloc(
    state: *mut pg_sys::Tuplesortstate,
    tuplen: Size,
) -> *mut c_void {
    let state: *mut Tuplesortstate = state as *mut Tuplesortstate;
    let buf: *mut SlabSlot;

    /*
     * We pre-allocate enough slots in the slab arena that we should never run
     * out.
     */
    Assert!(!(*state).slabFreeHead.is_null());

    if tuplen > SLAB_SLOT_SIZE as Size || (*state).slabFreeHead.is_null() {
        MemoryContextAlloc((*state).base.sortcontext, tuplen)
    } else {
        buf = (*state).slabFreeHead;
        /* Reuse this slot */
        (*state).slabFreeHead = (*buf).nextfree;

        buf as *mut c_void
    }
}

/*
 * Parallel sort routines
 */

/*
 * tuplesort_estimate_shared - estimate required shared memory allocation
 *
 * nWorkers is an estimate of the number of workers (it's the number that
 * will be requested).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_estimate_shared(nWorkers: c_int) -> Size {
    let mut tapesSize: Size;

    Assert!(nWorkers > 0);

    /* Make sure that BufFile shared state is MAXALIGN'd */
    tapesSize = mul_size(size_of::<TapeShare>(), nWorkers as Size);
    tapesSize = MAXALIGN(add_size(
        tapesSize,
        core::mem::offset_of!(Sharedsort, tapes),
    ));

    tapesSize
}

/*
 * tuplesort_initialize_shared - initialize shared tuplesort state
 *
 * Must be called from leader process before workers are launched, to
 * establish state needed up-front for worker tuplesortstates.  nWorkers
 * should match the argument passed to tuplesort_estimate_shared().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_initialize_shared(
    shared: *mut pg_sys::Sharedsort,
    nWorkers: c_int,
    seg: *mut dsm_segment,
) {
    let shared: *mut Sharedsort = shared as *mut Sharedsort;
    let mut i: c_int;

    Assert!(nWorkers > 0);

    SpinLockInit(&raw mut (*shared).mutex);
    (*shared).currentWorker = 0;
    (*shared).workersFinished = 0;
    SharedFileSetInit(&raw mut (*shared).fileset, seg);
    (*shared).nTapes = nWorkers;
    i = 0;
    while i < nWorkers {
        (*((&raw mut (*shared).tapes) as *mut TapeShare).offset(i as isize)).firstblocknumber = 0;
        i += 1;
    }
}

/*
 * tuplesort_attach_shared - attach to shared tuplesort state
 *
 * Must be called by all worker processes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tuplesort_attach_shared(
    shared: *mut pg_sys::Sharedsort,
    seg: *mut dsm_segment,
) {
    let shared: *mut Sharedsort = shared as *mut Sharedsort;

    /* Attach to SharedFileSet */
    SharedFileSetAttach(&raw mut (*shared).fileset, seg);
}

/*
 * worker_get_identifier - Assign and return ordinal identifier for worker
 *
 * The order in which these are assigned is not well defined, and should not
 * matter; worker numbers across parallel sort participants need only be
 * distinct and gapless.  logtape.c requires this.
 *
 * Note that the identifiers assigned from here have no relation to
 * ParallelWorkerNumber number, to avoid making any assumption about
 * caller's requirements.  However, we do follow the ParallelWorkerNumber
 * convention of representing a non-worker with worker number -1.  This
 * includes the leader, as well as serial Tuplesort processes.
 */
unsafe fn worker_get_identifier(state: *mut Tuplesortstate) -> c_int {
    let shared: *mut Sharedsort = (*state).shared;
    let worker: c_int;

    Assert!(WORKER(state));

    SpinLockAcquire(&raw mut (*shared).mutex);
    worker = (*shared).currentWorker;
    (*shared).currentWorker += 1;
    SpinLockRelease(&raw mut (*shared).mutex);

    worker
}

/*
 * worker_freeze_result_tape - freeze worker's result tape for leader
 *
 * This is called by workers just after the result tape has been determined,
 * instead of calling LogicalTapeFreeze() directly.  They do so because
 * workers require a few additional steps over similar serial
 * TSS_SORTEDONTAPE external sort cases, which also happen here.  The extra
 * steps are around freeing now unneeded resources, and representing to
 * leader that worker's input run is available for its merge.
 *
 * There should only be one final output run for each worker, which consists
 * of all tuples that were originally input into worker.
 */
unsafe fn worker_freeze_result_tape(state: *mut Tuplesortstate) {
    let shared: *mut Sharedsort = (*state).shared;
    let mut output: MaybeUninit<TapeShare> = MaybeUninit::uninit();

    Assert!(WORKER(state));
    Assert!(!(*state).result_tape.is_null());
    Assert!((*state).memtupcount == 0);

    /*
     * Free most remaining memory, in case caller is sensitive to our holding
     * on to it.  memtuples may not be a tiny merge heap at this point.
     */
    pfree((*state).memtuples as *mut c_void);
    /* Be tidy */
    (*state).memtuples = null_mut();
    (*state).memtupsize = 0;

    /*
     * Parallel worker requires result tape metadata, which is to be stored in
     * shared memory for leader
     */
    LogicalTapeFreeze((*state).result_tape, output.as_mut_ptr());

    /* Store properties of output tape, and update finished worker count */
    SpinLockAcquire(&raw mut (*shared).mutex);
    *((&raw mut (*shared).tapes) as *mut TapeShare).offset((*state).worker as isize) =
        output.assume_init();
    (*shared).workersFinished += 1;
    SpinLockRelease(&raw mut (*shared).mutex);
}

/*
 * worker_nomergeruns - dump memtuples in worker, without merging
 *
 * This called as an alternative to mergeruns() with a worker when no
 * merging is required.
 */
unsafe fn worker_nomergeruns(state: *mut Tuplesortstate) {
    Assert!(WORKER(state));
    Assert!((*state).result_tape.is_null());
    Assert!((*state).nOutputRuns == 1);

    (*state).result_tape = (*state).destTape;
    worker_freeze_result_tape(state);
}

/*
 * leader_takeover_tapes - create tapeset for leader from worker tapes
 *
 * So far, leader Tuplesortstate has performed no actual sorting.  By now, all
 * sorting has occurred in workers, all of which must have already returned
 * from tuplesort_performsort().
 *
 * When this returns, leader process is left in a state that is virtually
 * indistinguishable from it having generated runs as a serial external sort
 * might have.
 */
unsafe fn leader_takeover_tapes(state: *mut Tuplesortstate) {
    pg_func!(leader_takeover_tapes);
    let shared: *mut Sharedsort = (*state).shared;
    let nParticipants: c_int = (*state).nParticipants;
    let workersFinished: c_int;
    let mut j: c_int;

    Assert!(LEADER(state));
    Assert!(nParticipants >= 1);

    SpinLockAcquire(&raw mut (*shared).mutex);
    workersFinished = (*shared).workersFinished;
    SpinLockRelease(&raw mut (*shared).mutex);

    if nParticipants != workersFinished {
        elog!(ERROR, "cannot take over tapes before all workers finish");
    }

    /*
     * Create the tapeset from worker tapes, including a leader-owned tape at
     * the end.  Parallel workers are far more expensive than logical tapes,
     * so the number of tapes allocated here should never be excessive.
     */
    inittapestate(state, nParticipants);
    (*state).tapeset = LogicalTapeSetCreate(false, &raw mut (*shared).fileset, -1);

    /*
     * Set currentRun to reflect the number of runs we will merge (it's not
     * used for anything, this is just pro forma)
     */
    (*state).currentRun = nParticipants;

    /*
     * Initialize the state to look the same as after building the initial
     * runs.
     *
     * There will always be exactly 1 run per worker, and exactly one input
     * tape per run, because workers always output exactly 1 run, even when
     * there were no input tuples for workers to sort.
     */
    (*state).inputTapes = null_mut();
    (*state).nInputTapes = 0;
    (*state).nInputRuns = 0;

    (*state).outputTapes =
        palloc0((nParticipants as Size).wrapping_mul(size_of::<*mut LogicalTape>()))
            as *mut *mut LogicalTape;
    (*state).nOutputTapes = nParticipants;
    (*state).nOutputRuns = nParticipants;

    j = 0;
    while j < nParticipants {
        *(*state).outputTapes.offset(j as isize) = LogicalTapeImport(
            (*state).tapeset,
            j,
            ((&raw mut (*shared).tapes) as *mut TapeShare).offset(j as isize),
        );
        j += 1;
    }

    (*state).status = TSS_BUILDRUNS;
}

/*
 * Convenience routine to free a tuple previously loaded into sort memory
 */
unsafe fn free_sort_tuple(state: *mut Tuplesortstate, stup: *mut SortTuple) {
    if !(*stup).tuple.is_null() {
        FREEMEM(state, GetMemoryChunkSpace((*stup).tuple) as int64);
        pfree((*stup).tuple);
        (*stup).tuple = null_mut();
    }
}

/* its address is compared: a section of its own (port/RULES.md, section 3) */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
#[unsafe(link_section = pg_sys::fn_address_section!("ssup_u"))]
pub unsafe extern "C" fn ssup_datum_unsigned_cmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    if x < y {
        -1
    } else if x > y {
        1
    } else {
        0
    }
}

/* its address is compared: a section of its own (port/RULES.md, section 3) */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
#[unsafe(link_section = pg_sys::fn_address_section!("ssup_s"))]
pub unsafe extern "C" fn ssup_datum_signed_cmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let xx: int64 = DatumGetInt64(x);
    let yy: int64 = DatumGetInt64(y);

    if xx < yy {
        -1
    } else if xx > yy {
        1
    } else {
        0
    }
}

/* its address is compared: a section of its own (port/RULES.md, section 3) */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
#[unsafe(link_section = pg_sys::fn_address_section!("ssup_i32"))]
pub unsafe extern "C" fn ssup_datum_int32_cmp(x: Datum, y: Datum, ssup: SortSupport) -> c_int {
    let xx: int32 = DatumGetInt32(x);
    let yy: int32 = DatumGetInt32(y);

    if xx < yy {
        -1
    } else if xx > yy {
        1
    } else {
        0
    }
}

/*
 * PERF: ApplySortComparator() with the three datum comparators above called
 * directly rather than through ssup->comparator.
 *
 * 19.0 calls ssup->comparator through the pointer for every comparison.
 * Where the pointer is the address of ssup_datum_unsigned_cmp,
 * ssup_datum_signed_cmp or ssup_datum_int32_cmp (compared by address, as
 * tuplesort_sort_memtuples() and normalize_datum() do), this calls that
 * same function directly, so the compiler can inline its body; any other
 * comparator is still called through the pointer.  The NULL ordering and
 * the inversion for ssup_reverse are ApplySortComparator()'s own, so every
 * comparison returns what 19.0's returns.
 */
#[inline(always)]
#[allow(unpredictable_function_pointer_comparisons)]
pub(crate) unsafe fn apply_sort_comparator_fast(
    datum1: Datum,
    isNull1: bool,
    datum2: Datum,
    isNull2: bool,
    ssup: SortSupport,
) -> c_int {
    let mut compare: c_int;

    if isNull1 {
        if isNull2 {
            compare = 0; /* NULL "=" NULL */
        } else if (*ssup).ssup_nulls_first {
            compare = -1; /* NULL "<" NOT_NULL */
        } else {
            compare = 1; /* NULL ">" NOT_NULL */
        }
    } else if isNull2 {
        if (*ssup).ssup_nulls_first {
            compare = 1; /* NOT_NULL ">" NULL */
        } else {
            compare = -1; /* NOT_NULL "<" NULL */
        }
    } else {
        let comparator = (*ssup).comparator;

        compare = if comparator == Some(ssup_datum_signed_cmp) {
            ssup_datum_signed_cmp(datum1, datum2, ssup)
        } else if comparator == Some(ssup_datum_int32_cmp) {
            ssup_datum_int32_cmp(datum1, datum2, ssup)
        } else if comparator == Some(ssup_datum_unsigned_cmp) {
            ssup_datum_unsigned_cmp(datum1, datum2, ssup)
        } else {
            comparator.unwrap_unchecked()(datum1, datum2, ssup)
        };
        if (*ssup).ssup_reverse {
            INVERT_COMPARE_RESULT(&raw mut compare);
        }
    }

    compare
}
