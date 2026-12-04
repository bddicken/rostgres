/*-------------------------------------------------------------------------
 *
 * vacuumlazy.rs
 *	  Concurrent ("lazy") vacuuming.
 *
 * Heap relations are vacuumed in three main phases. In phase I, vacuum scans
 * relation pages, pruning and freezing tuples and saving dead tuples' TIDs in
 * a TID store. If that TID store fills up or vacuum finishes scanning the
 * relation, it progresses to phase II: index vacuuming. Index vacuuming
 * deletes the dead index entries referenced in the TID store. In phase III,
 * vacuum scans the blocks of the relation referred to by the TIDs in the TID
 * store and reaps the corresponding dead items, freeing that space for future
 * tuples.
 *
 * If there are no indexes or index scanning is disabled, phase II may be
 * skipped. If phase I identified very few dead index entries or if vacuum's
 * failsafe mechanism has triggered (to avoid transaction ID wraparound),
 * vacuum may skip phases II and III.
 *
 * If the TID store fills up in phase I, vacuum suspends phase I and proceeds
 * to phases II and III, cleaning up the dead tuples referenced in the current
 * TID store. This empties the TID store, allowing vacuum to resume phase I.
 *
 * In a way, the phases are more like states in a state machine, but they have
 * been referred to colloquially as phases for so long that they are referred
 * to as such here.
 *
 * Manually invoked VACUUMs may scan indexes during phase II in parallel. For
 * more information on this, see the comment at the top of vacuumparallel.c.
 *
 * In between phases, vacuum updates the freespace map (every
 * VACUUM_FSM_EVERY_PAGES).
 *
 * After completing all three phases, vacuum may truncate the relation if it
 * has emptied pages at the end. Finally, vacuum updates relation statistics
 * in pg_class and the cumulative statistics subsystem.
 *
 * Relation Scanning:
 *
 * Vacuum scans the heap relation, starting at the beginning and progressing
 * to the end, skipping pages as permitted by their visibility status, vacuum
 * options, and various other requirements.
 *
 * Vacuums are either aggressive or normal. Aggressive vacuums must scan every
 * unfrozen tuple in order to advance relfrozenxid and avoid transaction ID
 * wraparound. Normal vacuums may scan otherwise skippable pages for one of
 * two reasons:
 *
 * When page skipping is not disabled, a normal vacuum may scan pages that are
 * marked all-visible (and even all-frozen) in the visibility map if the range
 * of skippable pages is below SKIP_PAGES_THRESHOLD. This is primarily for the
 * benefit of kernel readahead (see comment in heap_vac_scan_next_block()).
 *
 * A normal vacuum may also scan skippable pages in an effort to freeze them
 * and decrease the backlog of all-visible but not all-frozen pages that have
 * to be processed by the next aggressive vacuum. These are referred to as
 * eagerly scanned pages. Pages scanned due to SKIP_PAGES_THRESHOLD do not
 * count as eagerly scanned pages.
 *
 * Eagerly scanned pages that are set all-frozen in the VM are successful
 * eager freezes and those not set all-frozen in the VM are failed eager
 * freezes.
 *
 * Because we want to amortize the overhead of freezing pages over multiple
 * vacuums, normal vacuums cap the number of successful eager freezes to
 * MAX_EAGER_FREEZE_SUCCESS_RATE of the number of all-visible but not
 * all-frozen pages at the beginning of the vacuum. Since eagerly frozen pages
 * may be unfrozen before the next aggressive vacuum, capping the number of
 * successful eager freezes also caps the downside of eager freezing:
 * potentially wasted work.
 *
 * Once the success cap has been hit, eager scanning is disabled for the
 * remainder of the vacuum of the relation.
 *
 * Success is capped globally because we don't want to limit our successes if
 * old data happens to be concentrated in a particular part of the table. This
 * is especially likely to happen for append-mostly workloads where the oldest
 * data is at the beginning of the unfrozen portion of the relation.
 *
 * On the assumption that different regions of the table are likely to contain
 * similarly aged data, normal vacuums use a localized eager freeze failure
 * cap. The failure count is reset for each region of the table -- comprised
 * of EAGER_SCAN_REGION_SIZE blocks. In each region, we tolerate
 * vacuum_max_eager_freeze_failure_rate of EAGER_SCAN_REGION_SIZE failures
 * before suspending eager scanning until the end of the region.
 * vacuum_max_eager_freeze_failure_rate is configurable both globally and per
 * table.
 *
 * Aggressive vacuums must examine every unfrozen tuple and thus are not
 * subject to any of the limits imposed by the eager scanning algorithm.
 *
 * Once vacuum has decided to scan a given block, it must read the block and
 * obtain a cleanup lock to prune tuples on the page. A non-aggressive vacuum
 * may choose to skip pruning and freezing if it cannot acquire a cleanup lock
 * on the buffer right away. In this case, it may miss cleaning up dead tuples
 * and their associated index entries (though it is free to reap any existing
 * dead items on the page).
 *
 * After pruning and freezing, pages that are newly all-visible and all-frozen
 * are marked as such in the visibility map.
 *
 * Dead TID Storage:
 *
 * The major space usage for vacuuming is storage for the dead tuple IDs that
 * are to be removed from indexes.  We want to ensure we can vacuum even the
 * very largest relations with finite memory space usage.  To do that, we set
 * upper bounds on the memory that can be used for keeping track of dead TIDs
 * at once.
 *
 * We are willing to use at most maintenance_work_mem (or perhaps
 * autovacuum_work_mem) memory space to keep track of dead TIDs.  If the
 * TID store is full, we must call lazy_vacuum to vacuum indexes (and to vacuum
 * the pages that we've pruned). This frees up the memory space dedicated to
 * store dead TIDs.
 *
 * In practice VACUUM will often complete its initial pass over the target
 * heap relation without ever running out of space to store TIDs.  This means
 * that there only needs to be one call to lazy_vacuum, after the initial pass
 * completes.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/heap/vacuumlazy.rs
 *
 * Ported from vacuumlazy.c.
 *
 * Port notes.
 *
 * LVRelState and LVSavedErrInfo are #[repr(C)] with compile-time size and
 * offset assertions whose numbers come from a C program compiled against
 * the oracle's headers.  VacErrPhase is a C enum with no negative value, an
 * unsigned int.
 *
 * vacuum_error_callback, heap_vac_scan_next_block,
 * vacuum_reap_lp_read_stream_next and cmpOffsetNumbers are stored or passed
 * as function pointers, so they are private extern "C" functions.
 *
 * The C chooses some log-report formats first (msgfmt = _(...)) and then
 * makes one appendStringInfo() call with the chosen format.  The formats of
 * each such choice take the same arguments, so the port makes the call in
 * each branch with the literal, which keeps the format check.
 *
 * heap_page_is_all_visible exists only in builds with USE_ASSERT_CHECKING,
 * as in the C and in access/heapam.h.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::cconv::double_to_int64_as_c;
use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(heap_vacuum_rel(_, _, _));
#[cfg(USE_ASSERT_CHECKING)]
pg_check_decl!(heap_page_is_all_visible(_, _, _, _, _, _));

/*
 * Space/time tradeoff parameters: do these need to be user-tunable?
 *
 * To consider truncating the relation, we want there to be at least
 * REL_TRUNCATE_MINIMUM or (relsize / REL_TRUNCATE_FRACTION) (whichever
 * is less) potentially-freeable pages.
 */
const REL_TRUNCATE_MINIMUM: c_int = 1000;
const REL_TRUNCATE_FRACTION: c_int = 16;

/*
 * Timing parameters for truncate locking heuristics.
 *
 * These were not exposed as user tunable GUC values because it didn't seem
 * that the potential for improvement was great enough to merit the cost of
 * supporting them.
 */
const VACUUM_TRUNCATE_LOCK_CHECK_INTERVAL: c_int = 20; /* ms */
const VACUUM_TRUNCATE_LOCK_WAIT_INTERVAL: c_int = 50; /* ms */
const VACUUM_TRUNCATE_LOCK_TIMEOUT: c_int = 5000; /* ms */

/*
 * Threshold that controls whether we bypass index vacuuming and heap
 * vacuuming as an optimization
 */
const BYPASS_THRESHOLD_PAGES: f64 = 0.02; /* i.e. 2% of rel_pages */

/*
 * Perform a failsafe check each time we scan another 4GB of pages.
 * (Note that this is deliberately kept to a power-of-two, usually 2^19.)
 */
/* ((BlockNumber) (((uint64) 4 * 1024 * 1024 * 1024) / BLCKSZ)) */
const FAILSAFE_EVERY_PAGES: BlockNumber =
    ((4 as uint64 * 1024 * 1024 * 1024) / BLCKSZ as uint64) as BlockNumber;

/*
 * When a table has no indexes, vacuum the FSM after every 8GB, approximately
 * (it won't be exact because we only vacuum FSM after processing a heap page
 * that has some removable tuples).  When there are indexes, this is ignored,
 * and we vacuum FSM after each index/heap cleaning pass.
 */
/* ((BlockNumber) (((uint64) 8 * 1024 * 1024 * 1024) / BLCKSZ)) */
const VACUUM_FSM_EVERY_PAGES: BlockNumber =
    ((8 as uint64 * 1024 * 1024 * 1024) / BLCKSZ as uint64) as BlockNumber;

/*
 * Before we consider skipping a page that's marked as clean in
 * visibility map, we must've seen at least this many clean pages.
 */
const SKIP_PAGES_THRESHOLD: BlockNumber = 32;

/*
 * Size of the prefetch window for lazy vacuum backwards truncation scan.
 * Needs to be a power of 2.
 */
const PREFETCH_SIZE: BlockNumber = 32;

/*
 * Macro to check if we are in a parallel vacuum.  If true, we are in the
 * parallel mode and the DSM segment is initialized.
 */
/* #define ParallelVacuumIsActive(vacrel) ((vacrel)->pvs != NULL) */
#[inline(always)]
unsafe fn ParallelVacuumIsActive(vacrel: *const LVRelState) -> bool {
    !(*vacrel).pvs.is_null()
}

/* Phases of vacuum during which we report error context. */
type VacErrPhase = c_uint;
const VACUUM_ERRCB_PHASE_UNKNOWN: VacErrPhase = 0;
const VACUUM_ERRCB_PHASE_SCAN_HEAP: VacErrPhase = 1;
const VACUUM_ERRCB_PHASE_VACUUM_INDEX: VacErrPhase = 2;
const VACUUM_ERRCB_PHASE_VACUUM_HEAP: VacErrPhase = 3;
const VACUUM_ERRCB_PHASE_INDEX_CLEANUP: VacErrPhase = 4;
const VACUUM_ERRCB_PHASE_TRUNCATE: VacErrPhase = 5;

/*
 * An eager scan of a page that is set all-frozen in the VM is considered
 * "successful". To spread out freezing overhead across multiple normal
 * vacuums, we limit the number of successful eager page freezes. The maximum
 * number of eager page freezes is calculated as a ratio of the all-visible
 * but not all-frozen pages at the beginning of the vacuum.
 */
const MAX_EAGER_FREEZE_SUCCESS_RATE: f64 = 0.2;

/*
 * On the assumption that different regions of the table tend to have
 * similarly aged data, once vacuum fails to freeze
 * vacuum_max_eager_freeze_failure_rate of the blocks in a region of size
 * EAGER_SCAN_REGION_SIZE, it suspends eager scanning until it has progressed
 * to another region of the table with potentially older data.
 */
const EAGER_SCAN_REGION_SIZE: c_int = 4096;

#[repr(C)]
struct LVRelState {
    /* Target heap relation and its indexes */
    rel: Relation,
    indrels: *mut Relation,
    nindexes: c_int,

    /* Buffer access strategy and parallel vacuum state */
    bstrategy: BufferAccessStrategy,
    pvs: *mut ParallelVacuumState,

    /* Aggressive VACUUM? (must set relfrozenxid >= FreezeLimit) */
    aggressive: bool,
    /* Use visibility map to skip? (disabled by DISABLE_PAGE_SKIPPING) */
    skipwithvm: bool,
    /* Consider index vacuuming bypass optimization? */
    consider_bypass_optimization: bool,

    /* Doing index vacuuming, index cleanup, rel truncation? */
    do_index_vacuuming: bool,
    do_index_cleanup: bool,
    do_rel_truncate: bool,

    /* VACUUM operation's cutoffs for freezing and pruning */
    cutoffs: VacuumCutoffs,
    vistest: *mut GlobalVisState,
    /* Tracks oldest extant XID/MXID for setting relfrozenxid/relminmxid */
    NewRelfrozenXid: TransactionId,
    NewRelminMxid: MultiXactId,
    skippedallvis: bool,

    /* Error reporting state */
    dbname: *mut c_char,
    relnamespace: *mut c_char,
    relname: *mut c_char,
    indname: *mut c_char, /* Current index name */
    blkno: BlockNumber,   /* used only for heap operations */
    offnum: OffsetNumber, /* used only for heap operations */
    phase: VacErrPhase,
    verbose: bool, /* VACUUM VERBOSE? */

    /*
     * dead_items stores TIDs whose index tuples are deleted by index
     * vacuuming. Each TID points to an LP_DEAD line pointer from a heap page
     * that has been processed by lazy_scan_prune.  Also needed by
     * lazy_vacuum_heap_rel, which marks the same LP_DEAD line pointers as
     * LP_UNUSED during second heap pass.
     *
     * Both dead_items and dead_items_info are allocated in shared memory in
     * parallel vacuum cases.
     */
    dead_items: *mut TidStore, /* TIDs whose index tuples we'll delete */
    dead_items_info: *mut VacDeadItemsInfo,

    rel_pages: BlockNumber,         /* total number of pages */
    scanned_pages: BlockNumber,     /* # pages examined (not skipped via VM) */
    scanned_new_pages: BlockNumber, /* # scanned pages that were PageIsNew */

    /*
     * Count of all-visible blocks eagerly scanned (for logging only). This
     * does not include skippable blocks scanned due to SKIP_PAGES_THRESHOLD.
     */
    eager_scanned_pages: BlockNumber,

    removed_pages: BlockNumber, /* # pages removed by relation truncation */
    new_frozen_tuple_pages: BlockNumber, /* # pages with newly frozen tuples */

    /* # pages newly set all-visible in the VM */
    new_all_visible_pages: BlockNumber,

    /*
     * # pages newly set all-visible and all-frozen in the VM. This is a
     * subset of new_all_visible_pages. That is, new_all_visible_pages
     * includes all pages set all-visible, but
     * new_all_visible_all_frozen_pages includes only those which were also
     * set all-frozen.
     */
    new_all_visible_all_frozen_pages: BlockNumber,

    /* # all-visible pages newly set all-frozen in the VM */
    new_all_frozen_pages: BlockNumber,

    lpdead_item_pages: BlockNumber, /* # pages with LP_DEAD items */
    missed_dead_pages: BlockNumber, /* # pages with missed dead tuples */
    nonempty_pages: BlockNumber,    /* actually, last nonempty page + 1 */

    /* Statistics output by us, for table */
    new_rel_tuples: f64,  /* new estimated total # of tuples */
    new_live_tuples: f64, /* new estimated total # of live tuples */
    /* Statistics output by index AMs */
    indstats: *mut *mut IndexBulkDeleteResult,

    /* Instrumentation counters */
    num_index_scans: c_int,
    num_dead_items_resets: c_int,
    total_dead_items_bytes: Size,

    /*
     * Total number of planned and actually launched parallel workers for
     * index vacuuming and index cleanup.
     */
    worker_usage: PVWorkerUsage,

    /* Counters that follow are only for scanned_pages */
    tuples_deleted: int64,       /* # deleted from table */
    tuples_frozen: int64,        /* # newly frozen */
    lpdead_items: int64,         /* # deleted from indexes */
    live_tuples: int64,          /* # live tuples remaining */
    recently_dead_tuples: int64, /* # dead, but not yet removable */
    missed_dead_tuples: int64,   /* # removable, but not removed */

    /* State maintained by heap_vac_scan_next_block() */
    current_block: BlockNumber,           /* last block returned */
    next_unskippable_block: BlockNumber,  /* next unskippable block */
    next_unskippable_eager_scanned: bool, /* if it was eagerly scanned */
    next_unskippable_vmbuffer: Buffer,    /* buffer containing its VM bit */

    /* State related to managing eager scanning of all-visible pages */

    /*
     * A normal vacuum that has failed to freeze too many eagerly scanned
     * blocks in a region suspends eager scanning.
     * next_eager_scan_region_start is the block number of the first block
     * eligible for resumed eager scanning.
     *
     * When eager scanning is permanently disabled, either initially
     * (including for aggressive vacuum) or due to hitting the success cap,
     * this is set to InvalidBlockNumber.
     */
    next_eager_scan_region_start: BlockNumber,

    /*
     * The remaining number of blocks a normal vacuum will consider eager
     * scanning when it is successful. When eager scanning is enabled, this is
     * initialized to MAX_EAGER_FREEZE_SUCCESS_RATE of the total number of
     * all-visible but not all-frozen pages. For each eager freeze success,
     * this is decremented. Once it hits 0, eager scanning is permanently
     * disabled. It is initialized to 0 if eager scanning starts out disabled
     * (including for aggressive vacuum).
     */
    eager_scan_remaining_successes: BlockNumber,

    /*
     * The maximum number of blocks which may be eagerly scanned and not
     * frozen before eager scanning is temporarily suspended. This is
     * configurable both globally, via the
     * vacuum_max_eager_freeze_failure_rate GUC, and per table, with a table
     * storage parameter of the same name. It is calculated as
     * vacuum_max_eager_freeze_failure_rate of EAGER_SCAN_REGION_SIZE blocks.
     * It is 0 when eager scanning is disabled.
     */
    eager_scan_max_fails_per_region: BlockNumber,

    /*
     * The number of eagerly scanned blocks vacuum failed to freeze (due to
     * age) in the current eager scan region. Vacuum resets it to
     * eager_scan_max_fails_per_region each time it enters a new region of the
     * relation. If eager_scan_remaining_fails hits 0, eager scanning is
     * suspended until the next region. It is also 0 if eager scanning has
     * been permanently disabled.
     */
    eager_scan_remaining_fails: BlockNumber,
}

/* Struct for saving and restoring vacuum error information. */
#[repr(C)]
struct LVSavedErrInfo {
    blkno: BlockNumber,
    offnum: OffsetNumber,
    phase: VacErrPhase,
}

/* sizeof and offsetof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<VacErrPhase>() == 4);

    assert!(size_of::<LVRelState>() == 344);
    assert!(align_of::<LVRelState>() == 8);
    assert!(offset_of!(LVRelState, rel) == 0);
    assert!(offset_of!(LVRelState, indrels) == 8);
    assert!(offset_of!(LVRelState, nindexes) == 16);
    assert!(offset_of!(LVRelState, bstrategy) == 24);
    assert!(offset_of!(LVRelState, pvs) == 32);
    assert!(offset_of!(LVRelState, aggressive) == 40);
    assert!(offset_of!(LVRelState, skipwithvm) == 41);
    assert!(offset_of!(LVRelState, consider_bypass_optimization) == 42);
    assert!(offset_of!(LVRelState, do_index_vacuuming) == 43);
    assert!(offset_of!(LVRelState, do_index_cleanup) == 44);
    assert!(offset_of!(LVRelState, do_rel_truncate) == 45);
    assert!(offset_of!(LVRelState, cutoffs) == 48);
    assert!(offset_of!(LVRelState, vistest) == 72);
    assert!(offset_of!(LVRelState, NewRelfrozenXid) == 80);
    assert!(offset_of!(LVRelState, NewRelminMxid) == 84);
    assert!(offset_of!(LVRelState, skippedallvis) == 88);
    assert!(offset_of!(LVRelState, dbname) == 96);
    assert!(offset_of!(LVRelState, relnamespace) == 104);
    assert!(offset_of!(LVRelState, relname) == 112);
    assert!(offset_of!(LVRelState, indname) == 120);
    assert!(offset_of!(LVRelState, blkno) == 128);
    assert!(offset_of!(LVRelState, offnum) == 132);
    assert!(offset_of!(LVRelState, phase) == 136);
    assert!(offset_of!(LVRelState, verbose) == 140);
    assert!(offset_of!(LVRelState, dead_items) == 144);
    assert!(offset_of!(LVRelState, dead_items_info) == 152);
    assert!(offset_of!(LVRelState, rel_pages) == 160);
    assert!(offset_of!(LVRelState, scanned_pages) == 164);
    assert!(offset_of!(LVRelState, scanned_new_pages) == 168);
    assert!(offset_of!(LVRelState, eager_scanned_pages) == 172);
    assert!(offset_of!(LVRelState, removed_pages) == 176);
    assert!(offset_of!(LVRelState, new_frozen_tuple_pages) == 180);
    assert!(offset_of!(LVRelState, new_all_visible_pages) == 184);
    assert!(offset_of!(LVRelState, new_all_visible_all_frozen_pages) == 188);
    assert!(offset_of!(LVRelState, new_all_frozen_pages) == 192);
    assert!(offset_of!(LVRelState, lpdead_item_pages) == 196);
    assert!(offset_of!(LVRelState, missed_dead_pages) == 200);
    assert!(offset_of!(LVRelState, nonempty_pages) == 204);
    assert!(offset_of!(LVRelState, new_rel_tuples) == 208);
    assert!(offset_of!(LVRelState, new_live_tuples) == 216);
    assert!(offset_of!(LVRelState, indstats) == 224);
    assert!(offset_of!(LVRelState, num_index_scans) == 232);
    assert!(offset_of!(LVRelState, num_dead_items_resets) == 236);
    assert!(offset_of!(LVRelState, total_dead_items_bytes) == 240);
    assert!(offset_of!(LVRelState, worker_usage) == 248);
    assert!(offset_of!(LVRelState, tuples_deleted) == 264);
    assert!(offset_of!(LVRelState, tuples_frozen) == 272);
    assert!(offset_of!(LVRelState, lpdead_items) == 280);
    assert!(offset_of!(LVRelState, live_tuples) == 288);
    assert!(offset_of!(LVRelState, recently_dead_tuples) == 296);
    assert!(offset_of!(LVRelState, missed_dead_tuples) == 304);
    assert!(offset_of!(LVRelState, current_block) == 312);
    assert!(offset_of!(LVRelState, next_unskippable_block) == 316);
    assert!(offset_of!(LVRelState, next_unskippable_eager_scanned) == 320);
    assert!(offset_of!(LVRelState, next_unskippable_vmbuffer) == 324);
    assert!(offset_of!(LVRelState, next_eager_scan_region_start) == 328);
    assert!(offset_of!(LVRelState, eager_scan_remaining_successes) == 332);
    assert!(offset_of!(LVRelState, eager_scan_max_fails_per_region) == 336);
    assert!(offset_of!(LVRelState, eager_scan_remaining_fails) == 340);

    assert!(size_of::<LVSavedErrInfo>() == 12);
    assert!(align_of::<LVSavedErrInfo>() == 4);
    assert!(offset_of!(LVSavedErrInfo, blkno) == 0);
    assert!(offset_of!(LVSavedErrInfo, offnum) == 4);
    assert!(offset_of!(LVSavedErrInfo, phase) == 8);

    /* FAILSAFE_EVERY_PAGES and VACUUM_FSM_EVERY_PAGES at BLCKSZ 8192 */
    assert!(BLCKSZ != 8192 || FAILSAFE_EVERY_PAGES == 524288);
    assert!(BLCKSZ != 8192 || VACUUM_FSM_EVERY_PAGES == 1048576);
};

/* non-export function prototypes: none needed in Rust */

/*
 * Helper to set up the eager scanning state for vacuuming a single relation.
 * Initializes the eager scan management related members of the LVRelState.
 *
 * Caller provides whether or not an aggressive vacuum is required due to
 * vacuum options or for relfrozenxid/relminmxid advancement.
 */
unsafe fn heap_vacuum_eager_scan_setup(vacrel: *mut LVRelState, params: *const VacuumParams) {
    let randseed: uint32;
    let mut allvisible: BlockNumber = 0;
    let mut allfrozen: BlockNumber = 0;
    let first_region_ratio: f32;
    let mut oldest_unfrozen_before_cutoff: bool = false;

    /*
     * Initialize eager scan management fields to their disabled values.
     * Aggressive vacuums, normal vacuums of small tables, and normal vacuums
     * of tables without sufficiently old tuples disable eager scanning.
     */
    (*vacrel).next_eager_scan_region_start = InvalidBlockNumber;
    (*vacrel).eager_scan_max_fails_per_region = 0;
    (*vacrel).eager_scan_remaining_fails = 0;
    (*vacrel).eager_scan_remaining_successes = 0;

    /* If eager scanning is explicitly disabled, just return. */
    if (*params).max_eager_freeze_failure_rate == 0.0 {
        return;
    }

    /*
     * The caller will have determined whether or not an aggressive vacuum is
     * required by either the vacuum parameters or the relative age of the
     * oldest unfrozen transaction IDs. An aggressive vacuum must scan every
     * all-visible page to safely advance the relfrozenxid and/or relminmxid,
     * so scans of all-visible pages are not considered eager.
     */
    if (*vacrel).aggressive {
        return;
    }

    /*
     * Aggressively vacuuming a small relation shouldn't take long, so it
     * isn't worth amortizing. We use two times the region size as the size
     * cutoff because the eager scan start block is a random spot somewhere in
     * the first region, making the second region the first to be eager
     * scanned normally.
     */
    if (*vacrel).rel_pages < (2 * EAGER_SCAN_REGION_SIZE) as BlockNumber {
        return;
    }

    /*
     * We only want to enable eager scanning if we are likely to be able to
     * freeze some of the pages in the relation.
     *
     * Tuples with XIDs older than OldestXmin or MXIDs older than OldestMxact
     * are technically freezable, but we won't freeze them unless the criteria
     * for opportunistic freezing is met. Only tuples with XIDs/MXIDs older
     * than the FreezeLimit/MultiXactCutoff are frozen in the common case.
     *
     * So, as a heuristic, we wait until the FreezeLimit has advanced past the
     * relfrozenxid or the MultiXactCutoff has advanced past the relminmxid to
     * enable eager scanning.
     */
    if TransactionIdIsNormal((*vacrel).cutoffs.relfrozenxid)
        && TransactionIdPrecedes(
            (*vacrel).cutoffs.relfrozenxid,
            (*vacrel).cutoffs.FreezeLimit,
        )
    {
        oldest_unfrozen_before_cutoff = true;
    }

    if !oldest_unfrozen_before_cutoff
        && MultiXactIdIsValid((*vacrel).cutoffs.relminmxid)
        && MultiXactIdPrecedes(
            (*vacrel).cutoffs.relminmxid,
            (*vacrel).cutoffs.MultiXactCutoff,
        )
    {
        oldest_unfrozen_before_cutoff = true;
    }

    if !oldest_unfrozen_before_cutoff {
        return;
    }

    /* We have met the criteria to eagerly scan some pages. */

    /*
     * Our success cap is MAX_EAGER_FREEZE_SUCCESS_RATE of the number of
     * all-visible but not all-frozen blocks in the relation.
     */
    visibilitymap_count((*vacrel).rel, &raw mut allvisible, &raw mut allfrozen);

    /*
     * The double is 0.2 times a uint32 (the C's unsigned difference, which
     * wraps), so it lies in [0, 0.2 * UINT32_MAX] and converts exactly as
     * in C.
     */
    (*vacrel).eager_scan_remaining_successes =
        (MAX_EAGER_FREEZE_SUCCESS_RATE * allvisible.wrapping_sub(allfrozen) as f64) as BlockNumber;

    /* If every all-visible page is frozen, eager scanning is disabled. */
    if (*vacrel).eager_scan_remaining_successes == 0 {
        return;
    }

    /*
     * Now calculate the bounds of the first eager scan region. Its end block
     * will be a random spot somewhere in the first EAGER_SCAN_REGION_SIZE
     * blocks. This affects the bounds of all subsequent regions and avoids
     * eager scanning and failing to freeze the same blocks each vacuum of the
     * relation.
     */
    randseed = pg_prng_uint32(&raw mut pg_global_prng_state);

    (*vacrel).next_eager_scan_region_start = randseed % EAGER_SCAN_REGION_SIZE as uint32;

    Assert!(
        (*params).max_eager_freeze_failure_rate > 0.0
            && (*params).max_eager_freeze_failure_rate <= 1.0
    );

    /*
     * The rate is in (0, 1] (the GUC's and the reloption's range, as the
     * Assert says), so the double is in [0, 4096].
     */
    (*vacrel).eager_scan_max_fails_per_region =
        ((*params).max_eager_freeze_failure_rate * EAGER_SCAN_REGION_SIZE as f64) as BlockNumber;

    /*
     * The first region will be smaller than subsequent regions. As such,
     * adjust the eager freeze failures tolerated for this region.
     */
    first_region_ratio =
        1.0f32 - (*vacrel).next_eager_scan_region_start as f32 / EAGER_SCAN_REGION_SIZE as f32;

    /* a value in [0, 4096] times a ratio in (0, 1]: in range */
    (*vacrel).eager_scan_remaining_fails =
        ((*vacrel).eager_scan_max_fails_per_region as f32 * first_region_ratio) as BlockNumber;
}

/*
 *	heap_vacuum_rel() -- perform VACUUM for one heap relation
 *
 *		This routine sets things up for and then calls lazy_scan_heap, where
 *		almost all work actually takes place.  Finalizes everything after call
 *		returns by managing relation truncation and updating rel's pg_class
 *		entry. (Also updates pg_class entries for any indexes that need it.)
 *
 *		At entry, we have already established a transaction and opened
 *		and locked the relation.
 */
#[allow(unused_assignments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_vacuum_rel(
    rel: Relation,
    params: *const VacuumParams,
    bstrategy: BufferAccessStrategy,
) {
    pg_func!(heap_vacuum_rel);
    let vacrel: *mut LVRelState;
    let verbose: bool;
    let instrument: bool;
    let mut skipwithvm: bool;
    let mut frozenxid_updated: bool = false;
    let mut minmulti_updated: bool = false;
    let orig_rel_pages: BlockNumber;
    let new_rel_pages: BlockNumber;
    let mut new_rel_allvisible: BlockNumber = 0;
    let mut new_rel_allfrozen: BlockNumber = 0;
    let mut ru0 = MaybeUninit::<PGRUsage>::uninit();
    let mut starttime: TimestampTz = 0;
    let startwalusage: WalUsage = pgWalUsage;
    let startbufferusage: BufferUsage = pgBufferUsage;
    let mut errcallback: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let mut indnames: *mut *mut c_char = null_mut();
    let mut dead_items_max_bytes: Size = 0;

    verbose = ((*params).options & VACOPT_VERBOSE as uint32) != 0;
    instrument = verbose || (AmAutoVacuumWorkerProcess() && (*params).log_vacuum_min_duration >= 0);
    if instrument {
        pg_rusage_init(ru0.as_mut_ptr());
    }

    /* Used for instrumentation and stats report */
    starttime = GetCurrentTimestamp();

    pgstat_progress_start_command(PROGRESS_COMMAND_VACUUM, RelationGetRelid(rel));
    if AmAutoVacuumWorkerProcess() {
        pgstat_progress_update_param(
            PROGRESS_VACUUM_STARTED_BY,
            (if (*params).is_wraparound {
                PROGRESS_VACUUM_STARTED_BY_AUTOVACUUM_WRAPAROUND
            } else {
                PROGRESS_VACUUM_STARTED_BY_AUTOVACUUM
            }) as int64,
        );
    } else {
        pgstat_progress_update_param(
            PROGRESS_VACUUM_STARTED_BY,
            PROGRESS_VACUUM_STARTED_BY_MANUAL as int64,
        );
    }

    /*
     * Setup error traceback support for ereport() first.  The idea is to set
     * up an error context callback to display additional information on any
     * error during a vacuum.  During different phases of vacuum, we update
     * the state so that the error context callback always display current
     * information.
     *
     * Copy the names of heap rel into local memory for error reporting
     * purposes, too.  It isn't always safe to assume that we can get the name
     * of each rel.  It's convenient for code in lazy_scan_heap to always use
     * these temp copies.
     */
    vacrel = palloc0_object::<LVRelState>();
    (*vacrel).dbname = get_database_name(MyDatabaseId);
    (*vacrel).relnamespace = get_namespace_name(RelationGetNamespace(rel));
    (*vacrel).relname = pstrdup(RelationGetRelationName(rel));
    (*vacrel).indname = null_mut();
    (*vacrel).phase = VACUUM_ERRCB_PHASE_UNKNOWN;
    (*vacrel).verbose = verbose;
    errcallback.callback = Some(vacuum_error_callback);
    errcallback.arg = vacrel as *mut c_void;
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* Set up high level stuff about rel and its indexes */
    (*vacrel).rel = rel;
    vac_open_indexes(
        (*vacrel).rel,
        RowExclusiveLock as LOCKMODE,
        &raw mut (*vacrel).nindexes,
        &raw mut (*vacrel).indrels,
    );
    (*vacrel).bstrategy = bstrategy;
    if instrument && (*vacrel).nindexes > 0 {
        /* Copy index names used by instrumentation (not error reporting) */
        indnames = palloc_array::<*mut c_char>((*vacrel).nindexes as Size);
        let mut i: c_int = 0;
        while i < (*vacrel).nindexes {
            *indnames.offset(i as isize) = pstrdup(RelationGetRelationName(
                *(*vacrel).indrels.offset(i as isize),
            ));
            i += 1;
        }
    }

    /*
     * The index_cleanup param either disables index vacuuming and cleanup or
     * forces it to go ahead when we would otherwise apply the index bypass
     * optimization.  The default is 'auto', which leaves the final decision
     * up to lazy_vacuum().
     *
     * The truncate param allows user to avoid attempting relation truncation,
     * though it can't force truncation to happen.
     */
    Assert!((*params).index_cleanup != VACOPTVALUE_UNSPECIFIED);
    Assert!(
        (*params).truncate != VACOPTVALUE_UNSPECIFIED && (*params).truncate != VACOPTVALUE_AUTO
    );

    /*
     * While VacuumFailSafeActive is reset to false before calling this, we
     * still need to reset it here due to recursive calls.
     */
    VacuumFailsafeActive = false;
    (*vacrel).consider_bypass_optimization = true;
    (*vacrel).do_index_vacuuming = true;
    (*vacrel).do_index_cleanup = true;
    (*vacrel).do_rel_truncate = (*params).truncate != VACOPTVALUE_DISABLED;
    if (*params).index_cleanup == VACOPTVALUE_DISABLED {
        /* Force disable index vacuuming up-front */
        (*vacrel).do_index_vacuuming = false;
        (*vacrel).do_index_cleanup = false;
    } else if (*params).index_cleanup == VACOPTVALUE_ENABLED {
        /* Force index vacuuming.  Note that failsafe can still bypass. */
        (*vacrel).consider_bypass_optimization = false;
    } else {
        /* Default/auto, make all decisions dynamically */
        Assert!((*params).index_cleanup == VACOPTVALUE_AUTO);
    }

    /* Initialize page counters explicitly (be tidy) */
    (*vacrel).scanned_pages = 0;
    (*vacrel).scanned_new_pages = 0;
    (*vacrel).eager_scanned_pages = 0;
    (*vacrel).removed_pages = 0;
    (*vacrel).new_frozen_tuple_pages = 0;
    (*vacrel).lpdead_item_pages = 0;
    (*vacrel).missed_dead_pages = 0;
    (*vacrel).nonempty_pages = 0;
    /* dead_items_alloc allocates vacrel->dead_items later on */

    /* Allocate/initialize output statistics state */
    (*vacrel).new_rel_tuples = 0.0;
    (*vacrel).new_live_tuples = 0.0;
    (*vacrel).indstats =
        palloc0(((*vacrel).nindexes as Size).wrapping_mul(size_of::<*mut IndexBulkDeleteResult>()))
            as *mut *mut IndexBulkDeleteResult;

    /* Initialize remaining counters (be tidy) */
    (*vacrel).num_index_scans = 0;
    (*vacrel).num_dead_items_resets = 0;
    (*vacrel).total_dead_items_bytes = 0;
    (*vacrel).tuples_deleted = 0;
    (*vacrel).tuples_frozen = 0;
    (*vacrel).lpdead_items = 0;
    (*vacrel).live_tuples = 0;
    (*vacrel).recently_dead_tuples = 0;
    (*vacrel).missed_dead_tuples = 0;

    (*vacrel).new_all_visible_pages = 0;
    (*vacrel).new_all_visible_all_frozen_pages = 0;
    (*vacrel).new_all_frozen_pages = 0;

    (*vacrel).worker_usage.vacuum.nlaunched = 0;
    (*vacrel).worker_usage.vacuum.nplanned = 0;
    (*vacrel).worker_usage.cleanup.nlaunched = 0;
    (*vacrel).worker_usage.cleanup.nplanned = 0;

    /*
     * Get cutoffs that determine which deleted tuples are considered DEAD,
     * not just RECENTLY_DEAD, and which XIDs/MXIDs to freeze.  Then determine
     * the extent of the blocks that we'll scan in lazy_scan_heap.  It has to
     * happen in this order to ensure that the OldestXmin cutoff field works
     * as an upper bound on the XIDs stored in the pages we'll actually scan
     * (NewRelfrozenXid tracking must never be allowed to miss unfrozen XIDs).
     *
     * Next acquire vistest, a related cutoff that's used in pruning.  We use
     * vistest in combination with OldestXmin to ensure that
     * heap_page_prune_and_freeze() always removes any deleted tuple whose
     * xmax is < OldestXmin.  lazy_scan_prune must never become confused about
     * whether a tuple should be frozen or removed.  (In the future we might
     * want to teach lazy_scan_prune to recompute vistest from time to time,
     * to increase the number of dead tuples it can prune away.)
     */
    (*vacrel).aggressive = vacuum_get_cutoffs(rel, params, &raw mut (*vacrel).cutoffs);
    /* vacrel->rel_pages = orig_rel_pages = RelationGetNumberOfBlocks(rel); */
    orig_rel_pages = RelationGetNumberOfBlocks(rel);
    (*vacrel).rel_pages = orig_rel_pages;
    (*vacrel).vistest = GlobalVisTestFor(rel);

    /* Initialize state used to track oldest extant XID/MXID */
    (*vacrel).NewRelfrozenXid = (*vacrel).cutoffs.OldestXmin;
    (*vacrel).NewRelminMxid = (*vacrel).cutoffs.OldestMxact;

    /*
     * Initialize state related to tracking all-visible page skipping. This is
     * very important to determine whether or not it is safe to advance the
     * relfrozenxid/relminmxid.
     */
    (*vacrel).skippedallvis = false;
    skipwithvm = true;
    if ((*params).options & VACOPT_DISABLE_PAGE_SKIPPING as uint32) != 0 {
        /*
         * Force aggressive mode, and disable skipping blocks using the
         * visibility map (even those set all-frozen)
         */
        (*vacrel).aggressive = true;
        skipwithvm = false;
    }

    (*vacrel).skipwithvm = skipwithvm;

    /*
     * Set up eager scan tracking state. This must happen after determining
     * whether or not the vacuum must be aggressive, because only normal
     * vacuums use the eager scan algorithm.
     */
    heap_vacuum_eager_scan_setup(vacrel, params);

    /* Report the vacuum mode: 'normal' or 'aggressive' */
    pgstat_progress_update_param(
        PROGRESS_VACUUM_MODE,
        (if (*vacrel).aggressive {
            PROGRESS_VACUUM_MODE_AGGRESSIVE
        } else {
            PROGRESS_VACUUM_MODE_NORMAL
        }) as int64,
    );

    if verbose {
        if (*vacrel).aggressive {
            ereport!(
                INFO,
                errmsg!(
                    "aggressively vacuuming \"%s.%s.%s\"",
                    (*vacrel).dbname,
                    (*vacrel).relnamespace,
                    (*vacrel).relname
                )
            );
        } else {
            ereport!(
                INFO,
                errmsg!(
                    "vacuuming \"%s.%s.%s\"",
                    (*vacrel).dbname,
                    (*vacrel).relnamespace,
                    (*vacrel).relname
                )
            );
        }
    }

    /*
     * Allocate dead_items memory using dead_items_alloc.  This handles
     * parallel VACUUM initialization as part of allocating shared memory
     * space used for dead_items.  (But do a failsafe precheck first, to
     * ensure that parallel VACUUM won't be attempted at all when relfrozenxid
     * is already dangerously old.)
     */
    lazy_check_wraparound_failsafe(vacrel);
    dead_items_alloc(vacrel, (*params).nworkers);

    #[cfg(USE_INJECTION_POINTS)]
    {
        /*
         * Used by tests to pause before parallel vacuum is launched, allowing
         * test code to modify configuration that the leader then propagates to
         * workers.
         */
        if AmAutoVacuumWorkerProcess() && ParallelVacuumIsActive(vacrel) {
            INJECTION_POINT(c"autovacuum-start-parallel-vacuum".as_ptr(), null_mut());
        }
    }

    /*
     * Call lazy_scan_heap to perform all required heap pruning, index
     * vacuuming, and heap vacuuming (plus related processing)
     */
    lazy_scan_heap(vacrel);

    /*
     * Save dead items max_bytes and update the memory usage statistics before
     * cleanup, they are freed in parallel vacuum cases during
     * dead_items_cleanup().
     */
    dead_items_max_bytes = (*(*vacrel).dead_items_info).max_bytes;
    (*vacrel).total_dead_items_bytes = (*vacrel)
        .total_dead_items_bytes
        .wrapping_add(TidStoreMemoryUsage((*vacrel).dead_items));

    /*
     * Free resources managed by dead_items_alloc.  This ends parallel mode in
     * passing when necessary.
     */
    dead_items_cleanup(vacrel);
    Assert!(!IsInParallelMode());

    /*
     * Update pg_class entries for each of rel's indexes where appropriate.
     *
     * Unlike the later update to rel's pg_class entry, this is not critical.
     * Maintains relpages/reltuples statistics used by the planner only.
     */
    if (*vacrel).do_index_cleanup {
        update_relstats_all_indexes(vacrel);
    }

    /* Done with rel's indexes */
    vac_close_indexes((*vacrel).nindexes, (*vacrel).indrels, NoLock as LOCKMODE);

    /* Optionally truncate rel */
    if should_attempt_truncation(vacrel) {
        lazy_truncate_heap(vacrel);
    }

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;

    /* Report that we are now doing final cleanup */
    pgstat_progress_update_param(
        PROGRESS_VACUUM_PHASE,
        PROGRESS_VACUUM_PHASE_FINAL_CLEANUP as int64,
    );

    /*
     * Prepare to update rel's pg_class entry.
     *
     * Aggressive VACUUMs must always be able to advance relfrozenxid to a
     * value >= FreezeLimit, and relminmxid to a value >= MultiXactCutoff.
     * Non-aggressive VACUUMs may advance them by any amount, or not at all.
     */
    Assert!(
        (*vacrel).NewRelfrozenXid == (*vacrel).cutoffs.OldestXmin
            || TransactionIdPrecedesOrEquals(
                if (*vacrel).aggressive {
                    (*vacrel).cutoffs.FreezeLimit
                } else {
                    (*vacrel).cutoffs.relfrozenxid
                },
                (*vacrel).NewRelfrozenXid
            )
    );
    Assert!(
        (*vacrel).NewRelminMxid == (*vacrel).cutoffs.OldestMxact
            || MultiXactIdPrecedesOrEquals(
                if (*vacrel).aggressive {
                    (*vacrel).cutoffs.MultiXactCutoff
                } else {
                    (*vacrel).cutoffs.relminmxid
                },
                (*vacrel).NewRelminMxid
            )
    );
    if (*vacrel).skippedallvis {
        /*
         * Must keep original relfrozenxid in a non-aggressive VACUUM that
         * chose to skip an all-visible page range.  The state that tracks new
         * values will have missed unfrozen XIDs from the pages we skipped.
         */
        Assert!(!(*vacrel).aggressive);
        (*vacrel).NewRelfrozenXid = InvalidTransactionId;
        (*vacrel).NewRelminMxid = InvalidMultiXactId;
    }

    /*
     * For safety, clamp relallvisible to be not more than what we're setting
     * pg_class.relpages to
     */
    new_rel_pages = (*vacrel).rel_pages; /* After possible rel truncation */
    visibilitymap_count(rel, &raw mut new_rel_allvisible, &raw mut new_rel_allfrozen);
    if new_rel_allvisible > new_rel_pages {
        new_rel_allvisible = new_rel_pages;
    }

    /*
     * An all-frozen block _must_ be all-visible. As such, clamp the count of
     * all-frozen blocks to the count of all-visible blocks. This matches the
     * clamping of relallvisible above.
     */
    if new_rel_allfrozen > new_rel_allvisible {
        new_rel_allfrozen = new_rel_allvisible;
    }

    /*
     * Now actually update rel's pg_class entry.
     *
     * new_live_tuples can be -1 when VACUUM skipped nearly all initialized
     * pages and had no prior tuple-density estimate.
     */
    vac_update_relstats(
        rel,
        new_rel_pages,
        (*vacrel).new_live_tuples,
        new_rel_allvisible,
        new_rel_allfrozen,
        (*vacrel).nindexes > 0,
        (*vacrel).NewRelfrozenXid,
        (*vacrel).NewRelminMxid,
        &raw mut frozenxid_updated,
        &raw mut minmulti_updated,
        false,
    );

    /*
     * Report results to the cumulative stats system, too.
     *
     * Deliberately avoid telling the stats system about LP_DEAD items that
     * remain in the table due to VACUUM bypassing index and heap vacuuming.
     * ANALYZE will consider the remaining LP_DEAD items to be dead "tuples".
     * It seems like a good idea to err on the side of not vacuuming again too
     * soon in cases where the failsafe prevented significant amounts of heap
     * vacuuming.
     */
    /*
     * livetuples is a PgStat_Counter (int64): the double is converted
     * implicitly.  It is an estimate built from pg_class.reltuples, which
     * can be anything, so the conversion takes the compiled C's result.
     */
    pgstat_report_vacuum(
        rel,
        double_to_int64_as_c((*vacrel).new_live_tuples),
        (*vacrel)
            .recently_dead_tuples
            .wrapping_add((*vacrel).missed_dead_tuples),
        starttime,
    );
    pgstat_progress_end_command();

    if instrument {
        let endtime: TimestampTz = GetCurrentTimestamp();

        if verbose
            || (*params).log_vacuum_min_duration == 0
            || TimestampDifferenceExceeds(starttime, endtime, (*params).log_vacuum_min_duration)
        {
            let mut secs_dur: c_long = 0;
            let mut usecs_dur: c_int = 0;
            let mut walusage: WalUsage = zeroed(); /* uninitialized in the C */
            let mut bufferusage: BufferUsage = zeroed(); /* uninitialized in the C */
            let mut buf = MaybeUninit::<StringInfoData>::uninit();
            /* char *msgfmt: see the port notes at the top of the file */
            let mut diff: int32;
            let mut read_rate: f64 = 0.0;
            let mut write_rate: f64 = 0.0;
            let total_blks_hit: int64;
            let total_blks_read: int64;
            let total_blks_dirtied: int64;

            TimestampDifference(starttime, endtime, &raw mut secs_dur, &raw mut usecs_dur);
            memset(&raw mut walusage as *mut c_void, 0, size_of::<WalUsage>());
            WalUsageAccumDiff(
                &raw mut walusage,
                &raw const pgWalUsage,
                &raw const startwalusage,
            );
            memset(
                &raw mut bufferusage as *mut c_void,
                0,
                size_of::<BufferUsage>(),
            );
            BufferUsageAccumDiff(
                &raw mut bufferusage,
                &raw const pgBufferUsage,
                &raw const startbufferusage,
            );

            total_blks_hit = bufferusage
                .shared_blks_hit
                .wrapping_add(bufferusage.local_blks_hit);
            total_blks_read = bufferusage
                .shared_blks_read
                .wrapping_add(bufferusage.local_blks_read);
            total_blks_dirtied = bufferusage
                .shared_blks_dirtied
                .wrapping_add(bufferusage.local_blks_dirtied);

            initStringInfo(buf.as_mut_ptr());
            if verbose {
                /*
                 * Aggressiveness already reported earlier, in dedicated
                 * VACUUM VERBOSE ereport
                 */
                Assert!(!(*params).is_wraparound);
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("finished vacuuming \"%s.%s.%s\": index scans: %d\n"),
                    (*vacrel).dbname,
                    (*vacrel).relnamespace,
                    (*vacrel).relname,
                    (*vacrel).num_index_scans
                );
            } else if (*params).is_wraparound {
                /*
                 * While it's possible for a VACUUM to be both is_wraparound
                 * and !aggressive, that's just a corner-case -- is_wraparound
                 * implies aggressive.  Produce distinct output for the corner
                 * case all the same, just in case.
                 */
                if (*vacrel).aggressive {
                    appendStringInfo!(
                        buf.as_mut_ptr(),
                        _(
                            "automatic aggressive vacuum to prevent wraparound of table \"%s.%s.%s\": index scans: %d\n"
                        ),
                        (*vacrel).dbname,
                        (*vacrel).relnamespace,
                        (*vacrel).relname,
                        (*vacrel).num_index_scans
                    );
                } else {
                    appendStringInfo!(
                        buf.as_mut_ptr(),
                        _(
                            "automatic vacuum to prevent wraparound of table \"%s.%s.%s\": index scans: %d\n"
                        ),
                        (*vacrel).dbname,
                        (*vacrel).relnamespace,
                        (*vacrel).relname,
                        (*vacrel).num_index_scans
                    );
                }
            } else if (*vacrel).aggressive {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("automatic aggressive vacuum of table \"%s.%s.%s\": index scans: %d\n"),
                    (*vacrel).dbname,
                    (*vacrel).relnamespace,
                    (*vacrel).relname,
                    (*vacrel).num_index_scans
                );
            } else {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("automatic vacuum of table \"%s.%s.%s\": index scans: %d\n"),
                    (*vacrel).dbname,
                    (*vacrel).relnamespace,
                    (*vacrel).relname,
                    (*vacrel).num_index_scans
                );
            }
            appendStringInfo!(
                buf.as_mut_ptr(),
                _(
                    "pages: %u removed, %u remain, %u scanned (%.2f%% of total), %u eagerly scanned\n"
                ),
                (*vacrel).removed_pages,
                new_rel_pages,
                (*vacrel).scanned_pages,
                if orig_rel_pages == 0 {
                    100.0
                } else {
                    100.0 * (*vacrel).scanned_pages as f64 / orig_rel_pages as f64
                },
                (*vacrel).eager_scanned_pages
            );
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("tuples: %lld removed, %lld remain, %lld are dead but not yet removable\n"),
                (*vacrel).tuples_deleted,
                /*
                 * (int64) of a double estimate built from pg_class.reltuples:
                 * the compiled C's result if out of range
                 */
                double_to_int64_as_c((*vacrel).new_rel_tuples),
                (*vacrel).recently_dead_tuples
            );
            if (*vacrel).missed_dead_tuples > 0 {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _(
                        "tuples missed: %lld dead from %u pages not removed due to cleanup lock contention\n"
                    ),
                    (*vacrel).missed_dead_tuples,
                    (*vacrel).missed_dead_pages
                );
            }
            diff = ReadNextTransactionId().wrapping_sub((*vacrel).cutoffs.OldestXmin) as int32;
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("removable cutoff: %u, which was %d XIDs old when operation ended\n"),
                (*vacrel).cutoffs.OldestXmin,
                diff
            );
            if frozenxid_updated {
                diff = (*vacrel)
                    .NewRelfrozenXid
                    .wrapping_sub((*vacrel).cutoffs.relfrozenxid) as int32;
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("new relfrozenxid: %u, which is %d XIDs ahead of previous value\n"),
                    (*vacrel).NewRelfrozenXid,
                    diff
                );
            }
            if minmulti_updated {
                diff = (*vacrel)
                    .NewRelminMxid
                    .wrapping_sub((*vacrel).cutoffs.relminmxid) as int32;
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("new relminmxid: %u, which is %d MXIDs ahead of previous value\n"),
                    (*vacrel).NewRelminMxid,
                    diff
                );
            }
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("frozen: %u pages from table (%.2f%% of total) had %lld tuples frozen\n"),
                (*vacrel).new_frozen_tuple_pages,
                if orig_rel_pages == 0 {
                    100.0
                } else {
                    100.0 * (*vacrel).new_frozen_tuple_pages as f64 / orig_rel_pages as f64
                },
                (*vacrel).tuples_frozen
            );

            appendStringInfo!(
                buf.as_mut_ptr(),
                _(
                    "visibility map: %u pages set all-visible, %u pages set all-frozen (%u were all-visible)\n"
                ),
                (*vacrel).new_all_visible_pages,
                (*vacrel)
                    .new_all_visible_all_frozen_pages
                    .wrapping_add((*vacrel).new_all_frozen_pages),
                (*vacrel).new_all_frozen_pages
            );
            if (*vacrel).do_index_vacuuming {
                if (*vacrel).nindexes == 0 || (*vacrel).num_index_scans == 0 {
                    appendStringInfoString(
                        buf.as_mut_ptr(),
                        gettext(c"index scan not needed: ".as_ptr()),
                    );
                } else {
                    appendStringInfoString(
                        buf.as_mut_ptr(),
                        gettext(c"index scan needed: ".as_ptr()),
                    );
                }

                /*
                 * msgfmt = _("%u pages from table (%.2f%% of total) had %"
                 * PRId64 " dead item identifiers removed\n");
                 */
            } else {
                if !VacuumFailsafeActive {
                    appendStringInfoString(
                        buf.as_mut_ptr(),
                        gettext(c"index scan bypassed: ".as_ptr()),
                    );
                } else {
                    appendStringInfoString(
                        buf.as_mut_ptr(),
                        gettext(c"index scan bypassed by failsafe: ".as_ptr()),
                    );
                }

                /*
                 * msgfmt = _("%u pages from table (%.2f%% of total) have %"
                 * PRId64 " dead item identifiers\n");
                 */
            }
            /* appendStringInfo(&buf, msgfmt, ...), one call per format */
            if (*vacrel).do_index_vacuuming {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _(
                        "%u pages from table (%.2f%% of total) had %lld dead item identifiers removed\n"
                    ),
                    (*vacrel).lpdead_item_pages,
                    if orig_rel_pages == 0 {
                        100.0
                    } else {
                        100.0 * (*vacrel).lpdead_item_pages as f64 / orig_rel_pages as f64
                    },
                    (*vacrel).lpdead_items
                );
            } else {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("%u pages from table (%.2f%% of total) have %lld dead item identifiers\n"),
                    (*vacrel).lpdead_item_pages,
                    if orig_rel_pages == 0 {
                        100.0
                    } else {
                        100.0 * (*vacrel).lpdead_item_pages as f64 / orig_rel_pages as f64
                    },
                    (*vacrel).lpdead_items
                );
            }

            if (*vacrel).worker_usage.vacuum.nplanned > 0 {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("parallel workers: index vacuum: %d planned, %d launched in total\n"),
                    (*vacrel).worker_usage.vacuum.nplanned,
                    (*vacrel).worker_usage.vacuum.nlaunched
                );
            }

            if (*vacrel).worker_usage.cleanup.nplanned > 0 {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("parallel workers: index cleanup: %d planned, %d launched\n"),
                    (*vacrel).worker_usage.cleanup.nplanned,
                    (*vacrel).worker_usage.cleanup.nlaunched
                );
            }

            let mut i: c_int = 0;
            while i < (*vacrel).nindexes {
                let istat: *mut IndexBulkDeleteResult = *(*vacrel).indstats.offset(i as isize);

                if istat.is_null() {
                    i += 1;
                    continue;
                }

                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _(
                        "index \"%s\": pages: %u in total, %u newly deleted, %u currently deleted, %u reusable\n"
                    ),
                    *indnames.offset(i as isize),
                    (*istat).num_pages,
                    (*istat).pages_newly_deleted,
                    (*istat).pages_deleted,
                    (*istat).pages_free
                );
                i += 1;
            }
            if track_cost_delay_timing {
                /*
                 * We bypass the changecount mechanism because this value is
                 * only updated by the calling process.  We also rely on the
                 * above call to pgstat_progress_end_command() to not clear
                 * the st_progress_param array.
                 */
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("delay time: %.3f ms\n"),
                    (*MyBEEntry).st_progress_param[PROGRESS_VACUUM_DELAY_TIME as usize] as f64
                        / 1000000.0
                );
            }
            if track_io_timing {
                /*
                 * Take the timings from the same buffer usage delta as the
                 * block counts, so that the parallel workers are included in
                 * both.
                 */
                let read_ms: f64 = INSTR_TIME_GET_MILLISEC(bufferusage.shared_blk_read_time)
                    + INSTR_TIME_GET_MILLISEC(bufferusage.local_blk_read_time);
                let write_ms: f64 = INSTR_TIME_GET_MILLISEC(bufferusage.shared_blk_write_time)
                    + INSTR_TIME_GET_MILLISEC(bufferusage.local_blk_write_time);

                appendStringInfo!(
                    buf.as_mut_ptr(),
                    _("I/O timings: read: %.3f ms, write: %.3f ms\n"),
                    read_ms,
                    write_ms
                );
            }
            if secs_dur > 0 || usecs_dur > 0 {
                read_rate = BLCKSZ as f64 * total_blks_read as f64
                    / (1024 * 1024) as f64
                    / (secs_dur as f64 + usecs_dur as f64 / 1000000.0);
                write_rate = BLCKSZ as f64 * total_blks_dirtied as f64
                    / (1024 * 1024) as f64
                    / (secs_dur as f64 + usecs_dur as f64 / 1000000.0);
            }
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("avg read rate: %.3f MB/s, avg write rate: %.3f MB/s\n"),
                read_rate,
                write_rate
            );
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("buffer usage: %lld hits, %lld reads, %lld dirtied\n"),
                total_blks_hit,
                total_blks_read,
                total_blks_dirtied
            );
            appendStringInfo!(
                buf.as_mut_ptr(),
                _(
                    "WAL usage: %lld records, %lld full page images, %llu bytes, %llu full page image bytes, %lld buffers full\n"
                ),
                walusage.wal_records,
                walusage.wal_fpi,
                walusage.wal_bytes,
                walusage.wal_fpi_bytes,
                walusage.wal_buffers_full
            );

            /*
             * Report the dead items memory usage.
             *
             * The num_dead_items_resets counter increases when we reset the
             * collected dead items, so the counter is non-zero if at least
             * one dead items are collected, even if index vacuuming is
             * disabled.
             */
            appendStringInfo!(
                buf.as_mut_ptr(),
                ngettext(
                    "memory usage: dead item storage %.2f MB accumulated across %d reset (limit %.2f MB each)\n",
                    "memory usage: dead item storage %.2f MB accumulated across %d resets (limit %.2f MB each)\n",
                    (*vacrel).num_dead_items_resets as c_ulong
                ),
                (*vacrel).total_dead_items_bytes as f64 / (1024 * 1024) as f64,
                (*vacrel).num_dead_items_resets,
                dead_items_max_bytes as f64 / (1024 * 1024) as f64
            );
            appendStringInfo!(
                buf.as_mut_ptr(),
                _("system usage: %s"),
                pg_rusage_show(ru0.as_ptr())
            );

            ereport!(
                if verbose { INFO } else { LOG },
                errmsg_internal!("%s", (*buf.as_ptr()).data)
            );
            pfree((*buf.as_ptr()).data as *mut c_void);
        }
    }

    /* Cleanup index statistics and index names */
    let mut i: c_int = 0;
    while i < (*vacrel).nindexes {
        if !(*(*vacrel).indstats.offset(i as isize)).is_null() {
            pfree(*(*vacrel).indstats.offset(i as isize) as *mut c_void);
        }

        if instrument {
            pfree(*indnames.offset(i as isize) as *mut c_void);
        }
        i += 1;
    }
}

/*
 *	lazy_scan_heap() -- workhorse function for VACUUM
 *
 *		This routine prunes each page in the heap, and considers the need to
 *		freeze remaining tuples with storage (not including pages that can be
 *		skipped using the visibility map).  Also performs related maintenance
 *		of the FSM and visibility map.  These steps all take place during an
 *		initial pass over the target heap relation.
 *
 *		Also invokes lazy_vacuum_all_indexes to vacuum indexes, which largely
 *		consists of deleting index tuples that point to LP_DEAD items left in
 *		heap pages following pruning.  Earlier initial pass over the heap will
 *		have collected the TIDs whose index tuples need to be removed.
 *
 *		Finally, invokes lazy_vacuum_heap_rel to vacuum heap pages, which
 *		largely consists of marking LP_DEAD items (from vacrel->dead_items)
 *		as LP_UNUSED.  This has to happen in a second, final pass over the
 *		heap, to preserve a basic invariant that all index AMs rely on: no
 *		extant index tuple can ever be allowed to contain a TID that points to
 *		an LP_UNUSED line pointer in the heap.  We must disallow premature
 *		recycling of line pointers to avoid index scans that get confused
 *		about which TID points to which tuple immediately after recycling.
 *		(Actually, this isn't a concern when target heap relation happens to
 *		have no indexes, which allows us to safely apply the one-pass strategy
 *		as an optimization).
 *
 *		In practice we often have enough space to fit all TIDs, and so won't
 *		need to call lazy_vacuum more than once, after our initial pass over
 *		the heap has totally finished.  Otherwise things are slightly more
 *		complicated: our "initial pass" over the heap applies only to those
 *		pages that were pruned before we needed to call lazy_vacuum, and our
 *		"final pass" over the heap only vacuums these same heap pages.
 *		However, we process indexes in full every time lazy_vacuum is called,
 *		which makes index processing very inefficient when memory is in short
 *		supply.
 */
#[allow(unused_assignments)]
unsafe fn lazy_scan_heap(vacrel: *mut LVRelState) {
    pg_func!(lazy_scan_heap);
    let stream: *mut ReadStream;
    let rel_pages: BlockNumber = (*vacrel).rel_pages;
    let mut blkno: BlockNumber = 0;
    let mut next_fsm_block_to_vacuum: BlockNumber = 0;
    let orig_eager_scan_success_limit: BlockNumber = (*vacrel).eager_scan_remaining_successes; /* for logging */
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut strategy_cleared: bool = false;
    let initprog_index: [c_int; 3] = [
        PROGRESS_VACUUM_PHASE,
        PROGRESS_VACUUM_TOTAL_HEAP_BLKS,
        PROGRESS_VACUUM_MAX_DEAD_TUPLE_BYTES,
    ];
    let mut initprog_val: [int64; 3] = [0; 3]; /* uninitialized in the C */

    /* Report that we're scanning the heap, advertising total # of blocks */
    initprog_val[0] = PROGRESS_VACUUM_PHASE_SCAN_HEAP as int64;
    initprog_val[1] = rel_pages as int64;
    initprog_val[2] = (*(*vacrel).dead_items_info).max_bytes as int64;
    pgstat_progress_update_multi_param(3, initprog_index.as_ptr(), initprog_val.as_ptr());

    /* Initialize for the first heap_vac_scan_next_block() call */
    (*vacrel).current_block = InvalidBlockNumber;
    (*vacrel).next_unskippable_block = InvalidBlockNumber;
    (*vacrel).next_unskippable_eager_scanned = false;
    (*vacrel).next_unskippable_vmbuffer = InvalidBuffer;

    /*
     * Set up the read stream for vacuum's first pass through the heap.
     *
     * This could be made safe for READ_STREAM_USE_BATCHING, but only with
     * explicit work in heap_vac_scan_next_block.
     */
    stream = read_stream_begin_relation(
        READ_STREAM_MAINTENANCE,
        (*vacrel).bstrategy,
        (*vacrel).rel,
        MAIN_FORKNUM,
        Some(heap_vac_scan_next_block),
        vacrel as *mut c_void,
        size_of::<bool>(),
    );

    loop {
        let buf: Buffer;
        let page: Page;
        let mut was_eager_scanned: bool = false;
        let mut ndeleted: c_int = 0;
        let mut has_lpdead_items: bool = false; /* uninitialized in the C */
        let mut per_buffer_data: *mut c_void = null_mut();
        let mut vm_page_frozen: bool = false;
        let mut got_cleanup_lock: bool = false;

        vacuum_delay_point(false);

        /*
         * Regularly check if wraparound failsafe should trigger.
         *
         * There is a similar check inside lazy_vacuum_all_indexes(), but
         * relfrozenxid might start to look dangerously old before we reach
         * that point.  This check also provides failsafe coverage for the
         * one-pass strategy, and the two-pass strategy with the index_cleanup
         * param set to 'off'.
         */
        /* vacrel->scanned_pages % FAILSAFE_EVERY_PAGES == 0 */
        if (*vacrel).scanned_pages > 0
            && (*vacrel).scanned_pages.is_multiple_of(FAILSAFE_EVERY_PAGES)
        {
            lazy_check_wraparound_failsafe(vacrel);
        }

        /*
         * Consider if we definitely have enough space to process TIDs on page
         * already.  If we are close to overrunning the available space for
         * dead_items TIDs, pause and do a cycle of vacuuming before we tackle
         * this page. However, let's force at least one page-worth of tuples
         * to be stored as to ensure we do at least some work when the memory
         * configured is so low that we run out before storing anything.
         */
        if (*(*vacrel).dead_items_info).num_items > 0
            && TidStoreMemoryUsage((*vacrel).dead_items) > (*(*vacrel).dead_items_info).max_bytes
        {
            /*
             * Before beginning index vacuuming, we release any pin we may
             * hold on the visibility map page.  This isn't necessary for
             * correctness, but we do it anyway to avoid holding the pin
             * across a lengthy, unrelated operation.
             */
            if BufferIsValid(vmbuffer) {
                ReleaseBuffer(vmbuffer);
                vmbuffer = InvalidBuffer;
            }

            /* Perform a round of index and heap vacuuming */
            (*vacrel).consider_bypass_optimization = false;
            lazy_vacuum(vacrel);

            /*
             * Vacuum the Free Space Map to make newly-freed space visible on
             * upper-level FSM pages. Note that blkno is the previously
             * processed block.
             */
            FreeSpaceMapVacuumRange(
                (*vacrel).rel,
                next_fsm_block_to_vacuum,
                blkno.wrapping_add(1),
            );
            next_fsm_block_to_vacuum = blkno;

            /* Report that we are once again scanning the heap */
            pgstat_progress_update_param(
                PROGRESS_VACUUM_PHASE,
                PROGRESS_VACUUM_PHASE_SCAN_HEAP as int64,
            );
        }

        /*
         * If the wraparound failsafe has engaged -- either via the check
         * above or during index vacuuming invoked from this loop -- stop
         * using the buffer access strategy so that the rest of the vacuum may
         * use all of shared buffers. Failsafe mode stays engaged once
         * triggered, so we only need to do this once.
         */
        if VacuumFailsafeActive && !strategy_cleared {
            read_stream_clear_strategy(stream);
            strategy_cleared = true;
        }

        buf = read_stream_next_buffer(stream, &raw mut per_buffer_data);

        /* The relation is exhausted. */
        if !BufferIsValid(buf) {
            break;
        }

        was_eager_scanned = *(per_buffer_data as *mut bool);
        CheckBufferIsPinnedOnce(buf);
        page = BufferGetPage(buf);
        blkno = BufferGetBlockNumber(buf);

        (*vacrel).scanned_pages = (*vacrel).scanned_pages.wrapping_add(1);
        if was_eager_scanned {
            (*vacrel).eager_scanned_pages = (*vacrel).eager_scanned_pages.wrapping_add(1);
        }

        /* Report as block scanned, update error traceback information */
        pgstat_progress_update_param(PROGRESS_VACUUM_HEAP_BLKS_SCANNED, blkno as int64);
        update_vacuum_error_info(
            vacrel,
            null_mut(),
            VACUUM_ERRCB_PHASE_SCAN_HEAP as c_int,
            blkno,
            InvalidOffsetNumber,
        );

        /*
         * Pin the visibility map page in case we need to mark the page
         * all-visible.  In most cases this will be very cheap, because we'll
         * already have the correct page pinned anyway.
         */
        visibilitymap_pin((*vacrel).rel, blkno, &raw mut vmbuffer);

        /*
         * We need a buffer cleanup lock to prune HOT chains and defragment
         * the page in lazy_scan_prune.  But when it's not possible to acquire
         * a cleanup lock right away, we may be able to settle for reduced
         * processing using lazy_scan_noprune.
         */
        got_cleanup_lock = ConditionalLockBufferForCleanup(buf);

        if !got_cleanup_lock {
            LockBuffer(buf, BUFFER_LOCK_SHARE);
        }

        /* Check for new or empty pages before lazy_scan_[no]prune call */
        if lazy_scan_new_or_empty(vacrel, buf, blkno, page, !got_cleanup_lock, vmbuffer) {
            /* Processed as new/empty page (lock and pin released) */
            continue;
        }

        /*
         * If we didn't get the cleanup lock, we can still collect LP_DEAD
         * items in the dead_items area for later vacuuming, count live and
         * recently dead tuples for vacuum logging, and determine if this
         * block could later be truncated. If we encounter any xid/mxids that
         * require advancing the relfrozenxid/relminxid, we'll have to wait
         * for a cleanup lock and call lazy_scan_prune().
         */
        if !got_cleanup_lock
            && !lazy_scan_noprune(vacrel, buf, blkno, page, &raw mut has_lpdead_items)
        {
            /*
             * lazy_scan_noprune could not do all required processing.  Wait
             * for a cleanup lock, and call lazy_scan_prune in the usual way.
             */
            Assert!((*vacrel).aggressive);
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);
            LockBufferForCleanup(buf);
            got_cleanup_lock = true;
        }

        /*
         * If we have a cleanup lock, we must now prune, freeze, and count
         * tuples. We may have acquired the cleanup lock originally, or we may
         * have gone back and acquired it after lazy_scan_noprune() returned
         * false. Either way, the page hasn't been processed yet.
         *
         * Like lazy_scan_noprune(), lazy_scan_prune() will count
         * recently_dead_tuples and live tuples for vacuum logging, determine
         * if the block can later be truncated, and accumulate the details of
         * remaining LP_DEAD line pointers on the page into dead_items. These
         * dead items include those pruned by lazy_scan_prune() as well as
         * line pointers previously marked LP_DEAD.
         */
        if got_cleanup_lock {
            ndeleted = lazy_scan_prune(
                vacrel,
                buf,
                blkno,
                page,
                vmbuffer,
                &raw mut has_lpdead_items,
                &raw mut vm_page_frozen,
            );
        }

        /*
         * Count an eagerly scanned page as a failure or a success.
         *
         * Only lazy_scan_prune() freezes pages, so if we didn't get the
         * cleanup lock, we won't have frozen the page. However, we only count
         * pages that were too new to require freezing as eager freeze
         * failures.
         *
         * We could gather more information from lazy_scan_noprune() about
         * whether or not there were tuples with XIDs or MXIDs older than the
         * FreezeLimit or MultiXactCutoff. However, for simplicity, we simply
         * exclude pages skipped due to cleanup lock contention from eager
         * freeze algorithm caps.
         */
        if got_cleanup_lock && was_eager_scanned {
            /* Aggressive vacuums do not eager scan. */
            Assert!(!(*vacrel).aggressive);

            if vm_page_frozen {
                if (*vacrel).eager_scan_remaining_successes > 0 {
                    (*vacrel).eager_scan_remaining_successes -= 1;
                }

                if (*vacrel).eager_scan_remaining_successes == 0 {
                    /*
                     * Report only once that we disabled eager scanning. We
                     * may eagerly read ahead blocks in excess of the success
                     * or failure caps before attempting to freeze them, so we
                     * could reach here even after disabling additional eager
                     * scanning.
                     */
                    if (*vacrel).eager_scan_max_fails_per_region > 0 {
                        ereport!(
                            if (*vacrel).verbose { INFO } else { DEBUG2 },
                            errmsg!(
                                "disabling eager scanning after freezing %u eagerly scanned blocks of relation \"%s.%s.%s\"",
                                orig_eager_scan_success_limit,
                                (*vacrel).dbname,
                                (*vacrel).relnamespace,
                                (*vacrel).relname
                            )
                        );
                    }

                    /*
                     * If we hit our success cap, permanently disable eager
                     * scanning by setting the other eager scan management
                     * fields to their disabled values.
                     */
                    (*vacrel).eager_scan_remaining_fails = 0;
                    (*vacrel).next_eager_scan_region_start = InvalidBlockNumber;
                    (*vacrel).eager_scan_max_fails_per_region = 0;
                }
            } else if (*vacrel).eager_scan_remaining_fails > 0 {
                (*vacrel).eager_scan_remaining_fails -= 1;
            }
        }

        /*
         * Now drop the buffer lock and, potentially, update the FSM.
         *
         * Our goal is to update the freespace map the last time we touch the
         * page. If we'll process a block in the second pass, we may free up
         * additional space on the page, so it is better to update the FSM
         * after the second pass. If the relation has no indexes, or if index
         * vacuuming is disabled, there will be no second heap pass; if this
         * particular page has no dead items, the second heap pass will not
         * touch this page. So, in those cases, update the FSM now.
         *
         * Note: In corner cases, it's possible to miss updating the FSM
         * entirely. If index vacuuming is currently enabled, we'll skip the
         * FSM update now. But if failsafe mode is later activated, or there
         * are so few dead tuples that index vacuuming is bypassed, there will
         * also be no opportunity to update the FSM later, because we'll never
         * revisit this page. Since updating the FSM is desirable but not
         * absolutely required, that's OK.
         */
        if (*vacrel).nindexes == 0 || !(*vacrel).do_index_vacuuming || !has_lpdead_items {
            let freespace: Size = PageGetHeapFreeSpace(page);

            UnlockReleaseBuffer(buf);
            RecordPageWithFreeSpace((*vacrel).rel, blkno, freespace);

            /*
             * Periodically perform FSM vacuuming to make newly-freed space
             * visible on upper FSM pages. This is done after vacuuming if the
             * table has indexes. There will only be newly-freed space if we
             * held the cleanup lock and lazy_scan_prune() was called.
             */
            if got_cleanup_lock
                && (*vacrel).nindexes == 0
                && ndeleted > 0
                && blkno.wrapping_sub(next_fsm_block_to_vacuum) >= VACUUM_FSM_EVERY_PAGES
            {
                FreeSpaceMapVacuumRange((*vacrel).rel, next_fsm_block_to_vacuum, blkno);
                next_fsm_block_to_vacuum = blkno;
            }
        } else {
            UnlockReleaseBuffer(buf);
        }
    }

    (*vacrel).blkno = InvalidBlockNumber;
    if BufferIsValid(vmbuffer) {
        ReleaseBuffer(vmbuffer);
    }

    /*
     * Report that everything is now scanned. We never skip scanning the last
     * block in the relation, so we can pass rel_pages here.
     */
    pgstat_progress_update_param(PROGRESS_VACUUM_HEAP_BLKS_SCANNED, rel_pages as int64);

    /* now we can compute the new value for pg_class.reltuples */
    (*vacrel).new_live_tuples = vac_estimate_reltuples(
        (*vacrel).rel,
        rel_pages,
        (*vacrel).scanned_pages,
        (*vacrel).scanned_new_pages,
        (*vacrel).live_tuples as f64,
    );

    /*
     * Also compute the total number of surviving heap entries.  In the
     * (unlikely) scenario that new_live_tuples is -1, take it as zero.
     */
    (*vacrel).new_rel_tuples = Max((*vacrel).new_live_tuples, 0.0)
        + (*vacrel).recently_dead_tuples as f64
        + (*vacrel).missed_dead_tuples as f64;

    read_stream_end(stream);

    /*
     * Do index vacuuming (call each index's ambulkdelete routine), then do
     * related heap vacuuming
     */
    if (*(*vacrel).dead_items_info).num_items > 0 {
        lazy_vacuum(vacrel);
    }

    /*
     * Vacuum the remainder of the Free Space Map.  We must do this whether or
     * not there were indexes, and whether or not we bypassed index vacuuming.
     * We can pass rel_pages here because we never skip scanning the last
     * block of the relation.
     */
    if rel_pages > next_fsm_block_to_vacuum {
        FreeSpaceMapVacuumRange((*vacrel).rel, next_fsm_block_to_vacuum, rel_pages);
    }

    /* report all blocks vacuumed */
    pgstat_progress_update_param(PROGRESS_VACUUM_HEAP_BLKS_VACUUMED, rel_pages as int64);

    /* Do final index cleanup (call each index's amvacuumcleanup routine) */
    if (*vacrel).nindexes > 0 && (*vacrel).do_index_cleanup {
        lazy_cleanup_all_indexes(vacrel);
    }
}

/*
 *	heap_vac_scan_next_block() -- read stream callback to get the next block
 *	for vacuum to process
 *
 * Every time lazy_scan_heap() needs a new block to process during its first
 * phase, it invokes read_stream_next_buffer() with a stream set up to call
 * heap_vac_scan_next_block() to get the next block.
 *
 * heap_vac_scan_next_block() uses the visibility map, vacuum options, and
 * various thresholds to skip blocks which do not need to be processed and
 * returns the next block to process or InvalidBlockNumber if there are no
 * remaining blocks.
 *
 * The visibility status of the next block to process and whether or not it
 * was eager scanned is set in the per_buffer_data.
 *
 * callback_private_data contains a reference to the LVRelState, passed to the
 * read stream API during stream setup. The LVRelState is an in/out parameter
 * here (locally named `vacrel`). Vacuum options and information about the
 * relation are read from it. vacrel->skippedallvis is set if we skip a block
 * that's all-visible but not all-frozen (to ensure that we don't update
 * relfrozenxid in that case). vacrel also holds information about the next
 * unskippable block -- as bookkeeping for this function.
 */
unsafe extern "C" fn heap_vac_scan_next_block(
    stream: *mut ReadStream,
    callback_private_data: *mut c_void,
    per_buffer_data: *mut c_void,
) -> BlockNumber {
    let _ = stream;
    let mut next_block: BlockNumber;
    let vacrel: *mut LVRelState = callback_private_data as *mut LVRelState;

    /* relies on InvalidBlockNumber + 1 overflowing to 0 on first call */
    next_block = (*vacrel).current_block.wrapping_add(1);

    /* Have we reached the end of the relation? */
    if next_block >= (*vacrel).rel_pages {
        if BufferIsValid((*vacrel).next_unskippable_vmbuffer) {
            ReleaseBuffer((*vacrel).next_unskippable_vmbuffer);
            (*vacrel).next_unskippable_vmbuffer = InvalidBuffer;
        }
        return InvalidBlockNumber;
    }

    /*
     * We must be in one of the three following states:
     */
    if next_block > (*vacrel).next_unskippable_block
        || (*vacrel).next_unskippable_block == InvalidBlockNumber
    {
        /*
         * 1. We have just processed an unskippable block (or we're at the
         * beginning of the scan).  Find the next unskippable block using the
         * visibility map.
         */
        let mut skipsallvis: bool = false; /* uninitialized in the C */

        find_next_unskippable_block(vacrel, &raw mut skipsallvis);

        /*
         * We now know the next block that we must process.  It can be the
         * next block after the one we just processed, or something further
         * ahead.  If it's further ahead, we can jump to it, but we choose to
         * do so only if we can skip at least SKIP_PAGES_THRESHOLD consecutive
         * pages.  Since we're reading sequentially, the OS should be doing
         * readahead for us, so there's no gain in skipping a page now and
         * then.  Skipping such a range might even discourage sequential
         * detection.
         *
         * This test also enables more frequent relfrozenxid advancement
         * during non-aggressive VACUUMs.  If the range has any all-visible
         * pages then skipping makes updating relfrozenxid unsafe, which is a
         * real downside.
         */
        if (*vacrel).next_unskippable_block.wrapping_sub(next_block) >= SKIP_PAGES_THRESHOLD {
            next_block = (*vacrel).next_unskippable_block;
            if skipsallvis {
                (*vacrel).skippedallvis = true;
            }
        }
    }

    /* Now we must be in one of the two remaining states: */
    if next_block < (*vacrel).next_unskippable_block {
        /*
         * 2. We are processing a range of blocks that we could have skipped
         * but chose not to.  We know that they are all-visible in the VM,
         * otherwise they would've been unskippable.
         */
        (*vacrel).current_block = next_block;
        /* Block was not eager scanned */
        *(per_buffer_data as *mut bool) = false;
        (*vacrel).current_block
    } else {
        /*
         * 3. We reached the next unskippable block.  Process it.  On next
         * iteration, we will be back in state 1.
         */
        Assert!(next_block == (*vacrel).next_unskippable_block);

        (*vacrel).current_block = next_block;
        *(per_buffer_data as *mut bool) = (*vacrel).next_unskippable_eager_scanned;
        (*vacrel).current_block
    }
}

/*
 * Find the next unskippable block in a vacuum scan using the visibility map.
 * The next unskippable block and its visibility information is updated in
 * vacrel.
 *
 * Note: our opinion of which blocks can be skipped can go stale immediately.
 * It's okay if caller "misses" a page whose all-visible or all-frozen marking
 * was concurrently cleared, though.  All that matters is that caller scan all
 * pages whose tuples might contain XIDs < OldestXmin, or MXIDs < OldestMxact.
 * (Actually, non-aggressive VACUUMs can choose to skip all-visible pages with
 * older XIDs/MXIDs.  The *skippedallvis flag will be set here when the choice
 * to skip such a range is actually made, making everything safe.)
 */
unsafe fn find_next_unskippable_block(vacrel: *mut LVRelState, skipsallvis: *mut bool) {
    let rel_pages: BlockNumber = (*vacrel).rel_pages;
    let mut next_unskippable_block: BlockNumber = (*vacrel).next_unskippable_block.wrapping_add(1);
    let mut next_unskippable_vmbuffer: Buffer = (*vacrel).next_unskippable_vmbuffer;
    let mut next_unskippable_eager_scanned: bool = false;

    *skipsallvis = false;

    /*
     * for (;; next_unskippable_block++): the step is repeated before each
     * continue.  The block number stays below rel_pages: the caller starts
     * the search at a block below rel_pages, and the last block always ends
     * it.
     */
    loop {
        let mapbits: uint8 = visibilitymap_get_status(
            (*vacrel).rel,
            next_unskippable_block,
            &raw mut next_unskippable_vmbuffer,
        );

        /*
         * At the start of each eager scan region, normal vacuums with eager
         * scanning enabled reset the failure counter, allowing vacuum to
         * resume eager scanning if it had been suspended in the previous
         * region.
         */
        if next_unskippable_block >= (*vacrel).next_eager_scan_region_start {
            (*vacrel).eager_scan_remaining_fails = (*vacrel).eager_scan_max_fails_per_region;
            (*vacrel).next_eager_scan_region_start = (*vacrel)
                .next_eager_scan_region_start
                .wrapping_add(EAGER_SCAN_REGION_SIZE as BlockNumber);
        }

        /*
         * A block is unskippable if it is not all visible according to the
         * visibility map.
         */
        if (mapbits as c_int & VISIBILITYMAP_ALL_VISIBLE) == 0 {
            Assert!((mapbits as c_int & VISIBILITYMAP_ALL_FROZEN) == 0);
            break;
        }

        /*
         * Caller must scan the last page to determine whether it has tuples
         * (caller must have the opportunity to set vacrel->nonempty_pages).
         * This rule avoids having lazy_truncate_heap() take access-exclusive
         * lock on rel to attempt a truncation that fails anyway, just because
         * there are tuples on the last page (it is likely that there will be
         * tuples on other nearby pages as well, but those can be skipped).
         *
         * Implement this by always treating the last block as unsafe to skip.
         */
        if next_unskippable_block == rel_pages.wrapping_sub(1) {
            break;
        }

        /* DISABLE_PAGE_SKIPPING makes all skipping unsafe */
        if !(*vacrel).skipwithvm {
            break;
        }

        /*
         * All-frozen pages cannot contain XIDs < OldestXmin (XIDs that aren't
         * already frozen by now), so this page can be skipped.
         */
        if (mapbits as c_int & VISIBILITYMAP_ALL_FROZEN) != 0 {
            next_unskippable_block += 1;
            continue;
        }

        /*
         * Aggressive vacuums cannot skip any all-visible pages that are not
         * also all-frozen.
         */
        if (*vacrel).aggressive {
            break;
        }

        /*
         * Normal vacuums with eager scanning enabled only skip all-visible
         * but not all-frozen pages if they have hit the failure limit for the
         * current eager scan region.
         */
        if (*vacrel).eager_scan_remaining_fails > 0 {
            next_unskippable_eager_scanned = true;
            break;
        }

        /*
         * All-visible blocks are safe to skip in a normal vacuum. But
         * remember that the final range contains such a block for later.
         */
        *skipsallvis = true;
        next_unskippable_block += 1;
    }

    /* write the local variables back to vacrel */
    (*vacrel).next_unskippable_block = next_unskippable_block;
    (*vacrel).next_unskippable_eager_scanned = next_unskippable_eager_scanned;
    (*vacrel).next_unskippable_vmbuffer = next_unskippable_vmbuffer;
}

/*
 *	lazy_scan_new_or_empty() -- lazy_scan_heap() new/empty page handling.
 *
 * Must call here to handle both new and empty pages before calling
 * lazy_scan_prune or lazy_scan_noprune, since they're not prepared to deal
 * with new or empty pages.
 *
 * It's necessary to consider new pages as a special case, since the rules for
 * maintaining the visibility map and FSM with empty pages are a little
 * different (though new pages can be truncated away during rel truncation).
 *
 * Empty pages are not really a special case -- they're just heap pages that
 * have no allocated tuples (including even LP_UNUSED items).  You might
 * wonder why we need to handle them here all the same.  It's only necessary
 * because of a corner-case involving a hard crash during heap relation
 * extension.  If we ever make relation-extension crash safe, then it should
 * no longer be necessary to deal with empty pages here (or new pages, for
 * that matter).
 *
 * Caller must hold at least a shared lock.  We might need to escalate the
 * lock in that case, so the type of lock caller holds needs to be specified
 * using 'sharelock' argument.
 *
 * Returns false in common case where caller should go on to call
 * lazy_scan_prune (or lazy_scan_noprune).  Otherwise returns true, indicating
 * that lazy_scan_heap is done processing the page, releasing lock on caller's
 * behalf.
 *
 * No vm_page_frozen output parameter (like that passed to lazy_scan_prune())
 * is passed here because neither empty nor new pages can be eagerly frozen.
 * New pages are never frozen. Empty pages are always set frozen in the VM at
 * the same time that they are set all-visible, and we don't eagerly scan
 * frozen pages.
 */
unsafe fn lazy_scan_new_or_empty(
    vacrel: *mut LVRelState,
    buf: Buffer,
    blkno: BlockNumber,
    page: Page,
    sharelock: bool,
    vmbuffer: Buffer,
) -> bool {
    let freespace: Size;

    if PageIsNew(page) {
        (*vacrel).scanned_new_pages = (*vacrel).scanned_new_pages.wrapping_add(1);

        /*
         * All-zeroes pages can be left over if either a backend extends the
         * relation by a single page, but crashes before the newly initialized
         * page has been written out, or when bulk-extending the relation
         * (which creates a number of empty pages at the tail end of the
         * relation), and then enters them into the FSM.
         *
         * Note we do not enter the page into the visibilitymap. That has the
         * downside that we repeatedly visit this page in subsequent vacuums,
         * but otherwise we'll never discover the space on a promoted standby.
         * The harm of repeated checking ought to normally not be too bad. The
         * space usually should be used at some point, otherwise there
         * wouldn't be any regular vacuums.
         *
         * Make sure these pages are in the FSM, to ensure they can be reused.
         * Do that by testing if there's any space recorded for the page. If
         * not, enter it. We do so after releasing the lock on the heap page,
         * the FSM is approximate, after all.
         */
        UnlockReleaseBuffer(buf);

        if GetRecordedFreeSpace((*vacrel).rel, blkno) == 0 {
            /* BLCKSZ - SizeOfPageHeaderData: int - size_t, in size_t */
            freespace = BLCKSZ as Size - SizeOfPageHeaderData;

            RecordPageWithFreeSpace((*vacrel).rel, blkno, freespace);
        }

        return true;
    }

    if PageIsEmpty(page) {
        /*
         * It seems likely that caller will always be able to get a cleanup
         * lock on an empty page.  But don't take any chances -- escalate to
         * an exclusive lock (still don't need a cleanup lock, though).
         */
        if sharelock {
            LockBuffer(buf, BUFFER_LOCK_UNLOCK);
            LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);

            if !PageIsEmpty(page) {
                /* page isn't new or empty -- keep lock and pin for now */
                return false;
            }
        } else {
            /* Already have a full cleanup lock (which is more than enough) */
        }

        /*
         * Unlike new pages, empty pages are always set all-visible and
         * all-frozen.
         */
        if !PageIsAllVisible(page) {
            /* Lock vmbuffer before entering critical section */
            LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);

            START_CRIT_SECTION();

            /* mark buffer dirty before writing a WAL record */
            MarkBufferDirty(buf);

            PageSetAllVisible(page);
            PageClearPrunable(page);
            let _ = visibilitymap_set(
                blkno,
                vmbuffer,
                (VISIBILITYMAP_ALL_VISIBLE | VISIBILITYMAP_ALL_FROZEN) as uint8,
                (*(*vacrel).rel).rd_locator,
            );

            /*
             * Emit WAL for setting PD_ALL_VISIBLE on the heap page and
             * setting the VM.
             */
            if RelationNeedsWAL((*vacrel).rel) {
                log_heap_prune_and_freeze(
                    (*vacrel).rel,
                    buf,
                    vmbuffer,
                    (VISIBILITYMAP_ALL_VISIBLE | VISIBILITYMAP_ALL_FROZEN) as uint8,
                    InvalidTransactionId, /* conflict xid */
                    false,                /* cleanup lock */
                    PRUNE_VACUUM_SCAN,    /* reason */
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                );
            }

            END_CRIT_SECTION();

            LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);

            /* Count the newly all-frozen pages for logging */
            (*vacrel).new_all_visible_pages = (*vacrel).new_all_visible_pages.wrapping_add(1);
            (*vacrel).new_all_visible_all_frozen_pages =
                (*vacrel).new_all_visible_all_frozen_pages.wrapping_add(1);
        }

        freespace = PageGetHeapFreeSpace(page);
        UnlockReleaseBuffer(buf);
        RecordPageWithFreeSpace((*vacrel).rel, blkno, freespace);
        return true;
    }

    /* page isn't new or empty -- keep lock and pin */
    false
}

/* qsort comparator for sorting OffsetNumbers */
unsafe extern "C" fn cmpOffsetNumbers(a: *const c_void, b: *const c_void) -> c_int {
    pg_cmp_u16(*(a as *const OffsetNumber), *(b as *const OffsetNumber))
}

/*
 *	lazy_scan_prune() -- lazy_scan_heap() pruning and freezing.
 *
 * Caller must hold pin and buffer cleanup lock on the buffer.
 *
 * vmbuffer is the buffer containing the VM block with visibility information
 * for the heap block, blkno.
 *
 * *has_lpdead_items is set to true or false depending on whether, upon return
 * from this function, any LP_DEAD items are still present on the page.
 *
 * *vm_page_frozen is set to true if the page is newly set all-frozen in the
 * VM. The caller currently only uses this for determining whether an eagerly
 * scanned page was successfully set all-frozen.
 *
 * Returns the number of tuples deleted from the page during HOT pruning.
 */
unsafe fn lazy_scan_prune(
    vacrel: *mut LVRelState,
    buf: Buffer,
    blkno: BlockNumber,
    page: Page,
    vmbuffer: Buffer,
    has_lpdead_items: *mut bool,
    vm_page_frozen: *mut bool,
) -> c_int {
    let rel: Relation = (*vacrel).rel;
    let mut presult: PruneFreezeResult = zeroed(); /* uninitialized in the C */
    let mut params: PruneFreezeParams = PruneFreezeParams {
        relation: rel,
        buffer: buf,
        vmbuffer,
        reason: PRUNE_VACUUM_SCAN,
        options: HEAP_PAGE_PRUNE_FREEZE | HEAP_PAGE_PRUNE_SET_VM,
        vistest: (*vacrel).vistest,
        cutoffs: &raw mut (*vacrel).cutoffs,
    };
    let _ = page;

    Assert!(BufferGetBlockNumber(buf) == blkno);

    /*
     * Prune all HOT-update chains and potentially freeze tuples on this page.
     *
     * If the relation has no indexes, we can immediately mark would-be dead
     * items LP_UNUSED.
     *
     * The number of tuples removed from the page is returned in
     * presult.ndeleted.  It should not be confused with presult.lpdead_items;
     * presult.lpdead_items's final value can be thought of as the number of
     * tuples that were deleted from indexes.
     *
     * We will update the VM after collecting LP_DEAD items and freezing
     * tuples. Pruning will have determined whether or not the page is
     * all-visible.
     */
    if (*vacrel).nindexes == 0 {
        params.options |= HEAP_PAGE_PRUNE_MARK_UNUSED_NOW;
    }

    /*
     * Allow skipping full inspection of pages that the VM indicates are
     * already all-frozen (which may be scanned due to SKIP_PAGES_THRESHOLD).
     * However, if DISABLE_PAGE_SKIPPING was specified, we can't trust the VM,
     * so we must examine the page to make sure it is truly all-frozen and fix
     * it otherwise.
     */
    if (*vacrel).skipwithvm {
        params.options |= HEAP_PAGE_PRUNE_ALLOW_FAST_PATH;
    }

    heap_page_prune_and_freeze(
        &raw mut params,
        &raw mut presult,
        &raw mut (*vacrel).offnum,
        &raw mut (*vacrel).NewRelfrozenXid,
        &raw mut (*vacrel).NewRelminMxid,
    );

    Assert!(MultiXactIdIsValid((*vacrel).NewRelminMxid));
    Assert!(TransactionIdIsValid((*vacrel).NewRelfrozenXid));

    if presult.nfrozen > 0 {
        /*
         * We don't increment the new_frozen_tuple_pages instrumentation
         * counter when nfrozen == 0, since it only counts pages with newly
         * frozen tuples (don't confuse that with pages newly set all-frozen
         * in VM).
         */
        (*vacrel).new_frozen_tuple_pages = (*vacrel).new_frozen_tuple_pages.wrapping_add(1);
    }

    /*
     * Now save details of the LP_DEAD items from the page in vacrel
     */
    if presult.lpdead_items > 0 {
        (*vacrel).lpdead_item_pages = (*vacrel).lpdead_item_pages.wrapping_add(1);

        /*
         * deadoffsets are collected incrementally in
         * heap_page_prune_and_freeze() as each dead line pointer is recorded,
         * with an indeterminate order, but dead_items_add requires them to be
         * sorted.
         */
        qsort(
            presult.deadoffsets.as_mut_ptr(),
            presult.lpdead_items as usize,
            size_of::<OffsetNumber>(),
            cmpOffsetNumbers,
        );

        dead_items_add(
            vacrel,
            blkno,
            presult.deadoffsets.as_mut_ptr(),
            presult.lpdead_items,
        );
    }

    /* Finally, add page-local counts to whole-VACUUM counts */
    if presult.newly_all_visible {
        (*vacrel).new_all_visible_pages = (*vacrel).new_all_visible_pages.wrapping_add(1);
    }
    if presult.newly_all_visible_frozen {
        (*vacrel).new_all_visible_all_frozen_pages =
            (*vacrel).new_all_visible_all_frozen_pages.wrapping_add(1);
    }
    if presult.newly_all_frozen {
        (*vacrel).new_all_frozen_pages = (*vacrel).new_all_frozen_pages.wrapping_add(1);
    }

    /* Capture if the page was newly set frozen */
    *vm_page_frozen = presult.newly_all_visible_frozen || presult.newly_all_frozen;

    (*vacrel).tuples_deleted = (*vacrel)
        .tuples_deleted
        .wrapping_add(presult.ndeleted as int64);
    (*vacrel).tuples_frozen = (*vacrel)
        .tuples_frozen
        .wrapping_add(presult.nfrozen as int64);
    (*vacrel).lpdead_items = (*vacrel)
        .lpdead_items
        .wrapping_add(presult.lpdead_items as int64);
    (*vacrel).live_tuples = (*vacrel)
        .live_tuples
        .wrapping_add(presult.live_tuples as int64);
    (*vacrel).recently_dead_tuples = (*vacrel)
        .recently_dead_tuples
        .wrapping_add(presult.recently_dead_tuples as int64);

    /* Can't truncate this page */
    if presult.hastup {
        (*vacrel).nonempty_pages = blkno.wrapping_add(1);
    }

    /* Did we find LP_DEAD items? */
    *has_lpdead_items = presult.lpdead_items > 0;

    presult.ndeleted
}

/*
 *	lazy_scan_noprune() -- lazy_scan_prune() without pruning or freezing
 *
 * Caller need only hold a pin and share lock on the buffer, unlike
 * lazy_scan_prune, which requires a full cleanup lock.  While pruning isn't
 * performed here, it's quite possible that an earlier opportunistic pruning
 * operation left LP_DEAD items behind.  We'll at least collect any such items
 * in dead_items for removal from indexes.
 *
 * For aggressive VACUUM callers, we may return false to indicate that a full
 * cleanup lock is required for processing by lazy_scan_prune.  This is only
 * necessary when the aggressive VACUUM needs to freeze some tuple XIDs from
 * one or more tuples on the page.  We always return true for non-aggressive
 * callers.
 *
 * If this function returns true, *has_lpdead_items gets set to true or false
 * depending on whether, upon return from this function, any LP_DEAD items are
 * present on the page. If this function returns false, *has_lpdead_items
 * is not updated.
 */
unsafe fn lazy_scan_noprune(
    vacrel: *mut LVRelState,
    buf: Buffer,
    blkno: BlockNumber,
    page: Page,
    has_lpdead_items: *mut bool,
) -> bool {
    pg_func!(lazy_scan_noprune);
    let mut offnum: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut lpdead_items: c_int;
    let mut live_tuples: c_int;
    let mut recently_dead_tuples: c_int;
    let mut missed_dead_tuples: c_int;
    let mut hastup: bool;
    let mut tupleheader: HeapTupleHeader;
    let mut NoFreezePageRelfrozenXid: TransactionId = (*vacrel).NewRelfrozenXid;
    let mut NoFreezePageRelminMxid: MultiXactId = (*vacrel).NewRelminMxid;
    let mut deadoffsets = MaybeUninit::<[OffsetNumber; MaxHeapTuplesPerPage as usize]>::uninit();
    let deadoffsets_p: *mut OffsetNumber = deadoffsets.as_mut_ptr() as *mut OffsetNumber;

    Assert!(BufferGetBlockNumber(buf) == blkno);

    hastup = false; /* for now */

    lpdead_items = 0;
    live_tuples = 0;
    recently_dead_tuples = 0;
    missed_dead_tuples = 0;

    maxoff = PageGetMaxOffsetNumber(page);
    offnum = FirstOffsetNumber;
    while offnum <= maxoff {
        let itemid: ItemId;
        let mut tuple: HeapTupleData = zeroed(); /* uninitialized in the C */

        (*vacrel).offnum = offnum;
        itemid = PageGetItemId(page, offnum);

        if !ItemIdIsUsed(itemid) {
            offnum = OffsetNumberNext(offnum);
            continue;
        }

        if ItemIdIsRedirected(itemid) {
            hastup = true;
            offnum = OffsetNumberNext(offnum);
            continue;
        }

        if ItemIdIsDead(itemid) {
            /*
             * Deliberately don't set hastup=true here.  See same point in
             * lazy_scan_prune for an explanation.
             */
            /*
             * deadoffsets[lpdead_items++] = offnum: at most one entry per
             * line pointer of a heap page, so below MaxHeapTuplesPerPage
             */
            *deadoffsets_p.offset(lpdead_items as isize) = offnum;
            lpdead_items += 1;
            offnum = OffsetNumberNext(offnum);
            continue;
        }

        hastup = true; /* page prevents rel truncation */
        tupleheader = PageGetItem(page, itemid) as HeapTupleHeader;
        if heap_tuple_should_freeze(
            tupleheader,
            &raw const (*vacrel).cutoffs,
            &raw mut NoFreezePageRelfrozenXid,
            &raw mut NoFreezePageRelminMxid,
        ) {
            /* Tuple with XID < FreezeLimit (or MXID < MultiXactCutoff) */
            if (*vacrel).aggressive {
                /*
                 * Aggressive VACUUMs must always be able to advance rel's
                 * relfrozenxid to a value >= FreezeLimit (and be able to
                 * advance rel's relminmxid to a value >= MultiXactCutoff).
                 * The ongoing aggressive VACUUM won't be able to do that
                 * unless it can freeze an XID (or MXID) from this tuple now.
                 *
                 * The only safe option is to have caller perform processing
                 * of this page using lazy_scan_prune.  Caller might have to
                 * wait a while for a cleanup lock, but it can't be helped.
                 */
                (*vacrel).offnum = InvalidOffsetNumber;
                return false;
            }

            /*
             * Non-aggressive VACUUMs are under no obligation to advance
             * relfrozenxid (even by one XID).  We can be much laxer here.
             *
             * Currently we always just accept an older final relfrozenxid
             * and/or relminmxid value.  We never make caller wait or work a
             * little harder, even when it likely makes sense to do so.
             */
        }

        ItemPointerSet(&raw mut tuple.t_self, blkno, offnum);
        tuple.t_data = PageGetItem(page, itemid) as HeapTupleHeader;
        tuple.t_len = ItemIdGetLength(itemid) as uint32;
        tuple.t_tableOid = RelationGetRelid((*vacrel).rel);

        match HeapTupleSatisfiesVacuum(&raw mut tuple, (*vacrel).cutoffs.OldestXmin, buf) {
            HEAPTUPLE_DELETE_IN_PROGRESS | HEAPTUPLE_LIVE => {
                /*
                 * Count both cases as live, just like lazy_scan_prune
                 */
                live_tuples += 1;
            }
            HEAPTUPLE_DEAD => {
                /*
                 * There is some useful work for pruning to do, that won't be
                 * done due to failure to get a cleanup lock.
                 */
                missed_dead_tuples += 1;
            }
            HEAPTUPLE_RECENTLY_DEAD => {
                /*
                 * Count in recently_dead_tuples, just like lazy_scan_prune
                 */
                recently_dead_tuples += 1;
            }
            HEAPTUPLE_INSERT_IN_PROGRESS => {
                /*
                 * Do not count these rows as live, just like lazy_scan_prune
                 */
            }
            _ => {
                elog!(ERROR, "unexpected HeapTupleSatisfiesVacuum result");
            }
        }
        offnum = OffsetNumberNext(offnum);
    }

    (*vacrel).offnum = InvalidOffsetNumber;

    /*
     * By here we know for sure that caller can put off freezing and pruning
     * this particular page until the next VACUUM.  Remember its details now.
     * (lazy_scan_prune expects a clean slate, so we have to do this last.)
     */
    (*vacrel).NewRelfrozenXid = NoFreezePageRelfrozenXid;
    (*vacrel).NewRelminMxid = NoFreezePageRelminMxid;

    /* Save any LP_DEAD items found on the page in dead_items */
    if (*vacrel).nindexes == 0 {
        /* Using one-pass strategy (since table has no indexes) */
        if lpdead_items > 0 {
            /*
             * Perfunctory handling for the corner case where a single pass
             * strategy VACUUM cannot get a cleanup lock, and it turns out
             * that there is one or more LP_DEAD items: just count the LP_DEAD
             * items as missed_dead_tuples instead. (This is a bit dishonest,
             * but it beats having to maintain specialized heap vacuuming code
             * forever, for vanishingly little benefit.)
             */
            hastup = true;
            missed_dead_tuples += lpdead_items;
        }
    } else if lpdead_items > 0 {
        /*
         * Page has LP_DEAD items, and so any references/TIDs that remain in
         * indexes will be deleted during index vacuuming (and then marked
         * LP_UNUSED in the heap)
         */
        (*vacrel).lpdead_item_pages = (*vacrel).lpdead_item_pages.wrapping_add(1);

        dead_items_add(vacrel, blkno, deadoffsets_p, lpdead_items);

        (*vacrel).lpdead_items = (*vacrel).lpdead_items.wrapping_add(lpdead_items as int64);
    }

    /*
     * Finally, add relevant page-local counts to whole-VACUUM counts
     */
    (*vacrel).live_tuples = (*vacrel).live_tuples.wrapping_add(live_tuples as int64);
    (*vacrel).recently_dead_tuples = (*vacrel)
        .recently_dead_tuples
        .wrapping_add(recently_dead_tuples as int64);
    (*vacrel).missed_dead_tuples = (*vacrel)
        .missed_dead_tuples
        .wrapping_add(missed_dead_tuples as int64);
    if missed_dead_tuples > 0 {
        (*vacrel).missed_dead_pages = (*vacrel).missed_dead_pages.wrapping_add(1);
    }

    /* Can't truncate this page */
    if hastup {
        (*vacrel).nonempty_pages = blkno.wrapping_add(1);
    }

    /* Did we find LP_DEAD items? */
    *has_lpdead_items = lpdead_items > 0;

    /* Caller won't need to call lazy_scan_prune with same page */
    true
}

/*
 * Main entry point for index vacuuming and heap vacuuming.
 *
 * Removes items collected in dead_items from table's indexes, then marks the
 * same items LP_UNUSED in the heap.  See the comments above lazy_scan_heap
 * for full details.
 *
 * Also empties dead_items, freeing up space for later TIDs.
 *
 * We may choose to bypass index vacuuming at this point, though only when the
 * ongoing VACUUM operation will definitely only have one index scan/round of
 * index vacuuming.
 */
unsafe fn lazy_vacuum(vacrel: *mut LVRelState) {
    let mut bypass: bool;

    /* Should not end up here with no indexes */
    Assert!((*vacrel).nindexes > 0);
    Assert!((*vacrel).lpdead_item_pages > 0);

    if !(*vacrel).do_index_vacuuming {
        Assert!(!(*vacrel).do_index_cleanup);
        dead_items_reset(vacrel);
        return;
    }

    /*
     * Consider bypassing index vacuuming (and heap vacuuming) entirely.
     *
     * We currently only do this in cases where the number of LP_DEAD items
     * for the entire VACUUM operation is close to zero.  This avoids sharp
     * discontinuities in the duration and overhead of successive VACUUM
     * operations that run against the same table with a fixed workload.
     * Ideally, successive VACUUM operations will behave as if there are
     * exactly zero LP_DEAD items in cases where there are close to zero.
     *
     * This is likely to be helpful with a table that is continually affected
     * by UPDATEs that can mostly apply the HOT optimization, but occasionally
     * have small aberrations that lead to just a few heap pages retaining
     * only one or two LP_DEAD items.  This is pretty common; even when the
     * DBA goes out of their way to make UPDATEs use HOT, it is practically
     * impossible to predict whether HOT will be applied in 100% of cases.
     * It's far easier to ensure that 99%+ of all UPDATEs against a table use
     * HOT through careful tuning.
     */
    bypass = false;
    if (*vacrel).consider_bypass_optimization && (*vacrel).rel_pages > 0 {
        let threshold: BlockNumber;

        Assert!((*vacrel).num_index_scans == 0);
        Assert!((*vacrel).lpdead_items == (*(*vacrel).dead_items_info).num_items);
        Assert!((*vacrel).do_index_vacuuming);
        Assert!((*vacrel).do_index_cleanup);

        /*
         * This crossover point at which we'll start to do index vacuuming is
         * expressed as a percentage of the total number of heap pages in the
         * table that are known to have at least one LP_DEAD item.  This is
         * much more important than the total number of LP_DEAD items, since
         * it's a proxy for the number of heap pages whose visibility map bits
         * cannot be set on account of bypassing index and heap vacuuming.
         *
         * We apply one further precautionary test: the space currently used
         * to store the TIDs (TIDs that now all point to LP_DEAD items) must
         * not exceed 32MB.  This limits the risk that we will bypass index
         * vacuuming again and again until eventually there is a VACUUM whose
         * dead_items space is not CPU cache resident.
         *
         * We don't take any special steps to remember the LP_DEAD items (such
         * as counting them in our final update to the stats system) when the
         * optimization is applied.  Though the accounting used in analyze.c's
         * acquire_sample_rows() will recognize the same LP_DEAD items as dead
         * rows in its own stats report, that's okay. The discrepancy should
         * be negligible.  If this optimization is ever expanded to cover more
         * cases then this may need to be reconsidered.
         */
        /* 0.02 times a uint32: in [0, UINT32_MAX], converts as in C */
        threshold = ((*vacrel).rel_pages as f64 * BYPASS_THRESHOLD_PAGES) as BlockNumber;
        bypass = (*vacrel).lpdead_item_pages < threshold
            && TidStoreMemoryUsage((*vacrel).dead_items) < (32 * 1024 * 1024) as usize;
    }

    if bypass {
        /*
         * There are almost zero TIDs.  Behave as if there were precisely
         * zero: bypass index vacuuming, but do index cleanup.
         *
         * We expect that the ongoing VACUUM operation will finish very
         * quickly, so there is no point in considering speeding up as a
         * failsafe against wraparound failure. (Index cleanup is expected to
         * finish very quickly in cases where there were no ambulkdelete()
         * calls.)
         */
        (*vacrel).do_index_vacuuming = false;
    } else if lazy_vacuum_all_indexes(vacrel) {
        /*
         * We successfully completed a round of index vacuuming.  Do related
         * heap vacuuming now.
         */
        lazy_vacuum_heap_rel(vacrel);
    } else {
        /*
         * Failsafe case.
         *
         * We attempted index vacuuming, but didn't finish a full round/full
         * index scan.  This happens when relfrozenxid or relminmxid is too
         * far in the past.
         *
         * From this point on the VACUUM operation will do no further index
         * vacuuming or heap vacuuming.  This VACUUM operation won't end up
         * back here again.
         */
        Assert!(VacuumFailsafeActive);
    }

    /*
     * Forget the LP_DEAD items that we just vacuumed (or just decided to not
     * vacuum)
     */
    dead_items_reset(vacrel);
}

/*
 *	lazy_vacuum_all_indexes() -- Main entry for index vacuuming
 *
 * Returns true in the common case when all indexes were successfully
 * vacuumed.  Returns false in rare cases where we determined that the ongoing
 * VACUUM operation is at risk of taking too long to finish, leading to
 * wraparound failure.
 */
unsafe fn lazy_vacuum_all_indexes(vacrel: *mut LVRelState) -> bool {
    let mut allindexes: bool = true;
    let old_live_tuples: f64 = (*(*(*vacrel).rel).rd_rel).reltuples as f64;
    let progress_start_index: [c_int; 2] = [PROGRESS_VACUUM_PHASE, PROGRESS_VACUUM_INDEXES_TOTAL];
    let progress_end_index: [c_int; 3] = [
        PROGRESS_VACUUM_INDEXES_TOTAL,
        PROGRESS_VACUUM_INDEXES_PROCESSED,
        PROGRESS_VACUUM_NUM_INDEX_VACUUMS,
    ];
    let mut progress_start_val: [int64; 2] = [0; 2]; /* uninitialized in the C */
    let mut progress_end_val: [int64; 3] = [0; 3]; /* uninitialized in the C */

    Assert!((*vacrel).nindexes > 0);
    Assert!((*vacrel).do_index_vacuuming);
    Assert!((*vacrel).do_index_cleanup);

    /* Precheck for XID wraparound emergencies */
    if lazy_check_wraparound_failsafe(vacrel) {
        /* Wraparound emergency -- don't even start an index scan */
        return false;
    }

    /*
     * Report that we are now vacuuming indexes and the number of indexes to
     * vacuum.
     */
    progress_start_val[0] = PROGRESS_VACUUM_PHASE_VACUUM_INDEX as int64;
    progress_start_val[1] = (*vacrel).nindexes as int64;
    pgstat_progress_update_multi_param(
        2,
        progress_start_index.as_ptr(),
        progress_start_val.as_ptr(),
    );

    if !ParallelVacuumIsActive(vacrel) {
        let mut idx: c_int = 0;
        while idx < (*vacrel).nindexes {
            let indrel: Relation = *(*vacrel).indrels.offset(idx as isize);
            let istat: *mut IndexBulkDeleteResult = *(*vacrel).indstats.offset(idx as isize);

            *(*vacrel).indstats.offset(idx as isize) =
                lazy_vacuum_one_index(indrel, istat, old_live_tuples, vacrel);

            /* Report the number of indexes vacuumed */
            pgstat_progress_update_param(PROGRESS_VACUUM_INDEXES_PROCESSED, (idx + 1) as int64);

            if lazy_check_wraparound_failsafe(vacrel) {
                /* Wraparound emergency -- end current index scan */
                allindexes = false;
                break;
            }
            idx += 1;
        }
    } else {
        /* Outsource everything to parallel variant */
        parallel_vacuum_bulkdel_all_indexes(
            (*vacrel).pvs,
            old_live_tuples,
            (*vacrel).num_index_scans,
            &raw mut (*vacrel).worker_usage.vacuum,
        );

        /*
         * Do a postcheck to consider applying wraparound failsafe now.  Note
         * that parallel VACUUM only gets the precheck and this postcheck.
         */
        if lazy_check_wraparound_failsafe(vacrel) {
            allindexes = false;
        }
    }

    /*
     * We delete all LP_DEAD items from the first heap pass in all indexes on
     * each call here (except calls where we choose to do the failsafe). This
     * makes the next call to lazy_vacuum_heap_rel() safe (except in the event
     * of the failsafe triggering, which prevents the next call from taking
     * place).
     */
    Assert!(
        (*vacrel).num_index_scans > 0
            || (*(*vacrel).dead_items_info).num_items == (*vacrel).lpdead_items
    );
    Assert!(allindexes || VacuumFailsafeActive);

    /*
     * Increase and report the number of index scans.  Also, we reset
     * PROGRESS_VACUUM_INDEXES_TOTAL and PROGRESS_VACUUM_INDEXES_PROCESSED.
     *
     * We deliberately include the case where we started a round of bulk
     * deletes that we weren't able to finish due to the failsafe triggering.
     */
    (*vacrel).num_index_scans = (*vacrel).num_index_scans.wrapping_add(1);
    progress_end_val[0] = 0;
    progress_end_val[1] = 0;
    progress_end_val[2] = (*vacrel).num_index_scans as int64;
    pgstat_progress_update_multi_param(3, progress_end_index.as_ptr(), progress_end_val.as_ptr());

    allindexes
}

/*
 * Read stream callback for vacuum's third phase (second pass over the heap).
 * Gets the next block from the TID store and returns it or InvalidBlockNumber
 * if there are no further blocks to vacuum.
 *
 * NB: Assumed to be safe to use with READ_STREAM_USE_BATCHING.
 */
unsafe extern "C" fn vacuum_reap_lp_read_stream_next(
    stream: *mut ReadStream,
    callback_private_data: *mut c_void,
    per_buffer_data: *mut c_void,
) -> BlockNumber {
    let _ = stream;
    let iter: *mut TidStoreIter = callback_private_data as *mut TidStoreIter;
    let iter_result: *mut TidStoreIterResult;

    iter_result = TidStoreIterateNext(iter);
    if iter_result.is_null() {
        return InvalidBlockNumber;
    }

    /*
     * Save the TidStoreIterResult for later, so we can extract the offsets.
     * It is safe to copy the result, according to TidStoreIterateNext().
     */
    memcpy(
        per_buffer_data,
        iter_result as *const c_void,
        size_of::<TidStoreIterResult>(),
    );

    (*iter_result).blkno
}

/*
 *	lazy_vacuum_heap_rel() -- second pass over the heap for two pass strategy
 *
 * This routine marks LP_DEAD items in vacrel->dead_items as LP_UNUSED. Pages
 * that never had lazy_scan_prune record LP_DEAD items are not visited at all.
 *
 * We may also be able to truncate the line pointer array of the heap pages we
 * visit.  If there is a contiguous group of LP_UNUSED items at the end of the
 * array, it can be reclaimed as free space.  These LP_UNUSED items usually
 * start out as LP_DEAD items recorded by lazy_scan_prune (we set items from
 * each page to LP_UNUSED, and then consider if it's possible to truncate the
 * page's line pointer array).
 *
 * Note: the reason for doing this as a second pass is we cannot remove the
 * tuples until we've removed their index entries, and we want to process
 * index entry removal in batches as large as possible.
 */
unsafe fn lazy_vacuum_heap_rel(vacrel: *mut LVRelState) {
    pg_func!(lazy_vacuum_heap_rel);
    let stream: *mut ReadStream;
    let mut vacuumed_pages: BlockNumber = 0;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut saved_err_info = MaybeUninit::<LVSavedErrInfo>::uninit();
    let iter: *mut TidStoreIter;

    Assert!((*vacrel).do_index_vacuuming);
    Assert!((*vacrel).do_index_cleanup);
    Assert!((*vacrel).num_index_scans > 0);

    /* Report that we are now vacuuming the heap */
    pgstat_progress_update_param(
        PROGRESS_VACUUM_PHASE,
        PROGRESS_VACUUM_PHASE_VACUUM_HEAP as int64,
    );

    /* Update error traceback information */
    update_vacuum_error_info(
        vacrel,
        saved_err_info.as_mut_ptr(),
        VACUUM_ERRCB_PHASE_VACUUM_HEAP as c_int,
        InvalidBlockNumber,
        InvalidOffsetNumber,
    );

    iter = TidStoreBeginIterate((*vacrel).dead_items);

    /*
     * Set up the read stream for vacuum's second pass through the heap.
     *
     * It is safe to use batchmode, as vacuum_reap_lp_read_stream_next() does
     * not need to wait for IO and does not perform locking. Once we support
     * parallelism it should still be fine, as presumably the holder of locks
     * would never be blocked by IO while holding the lock.
     */
    stream = read_stream_begin_relation(
        READ_STREAM_MAINTENANCE | READ_STREAM_USE_BATCHING,
        (*vacrel).bstrategy,
        (*vacrel).rel,
        MAIN_FORKNUM,
        Some(vacuum_reap_lp_read_stream_next),
        iter as *mut c_void,
        size_of::<TidStoreIterResult>(),
    );

    loop {
        let blkno: BlockNumber;
        let buf: Buffer;
        let page: Page;
        let mut iter_result: *mut TidStoreIterResult = null_mut(); /* uninitialized in the C */
        let freespace: Size;
        let mut offsets = MaybeUninit::<[OffsetNumber; MaxOffsetNumber as usize]>::uninit();
        let num_offsets: c_int;

        vacuum_delay_point(false);

        buf = read_stream_next_buffer(
            stream,
            &raw mut iter_result as *mut *mut c_void, /* (void **) &iter_result */
        );

        /* The relation is exhausted */
        if !BufferIsValid(buf) {
            break;
        }

        /* vacrel->blkno = blkno = BufferGetBlockNumber(buf); */
        blkno = BufferGetBlockNumber(buf);
        (*vacrel).blkno = blkno;

        Assert!(!iter_result.is_null());
        /* lengthof(offsets) is a size_t, converted to the int parameter */
        num_offsets = TidStoreGetBlockOffsets(
            iter_result,
            offsets.as_mut_ptr() as *mut OffsetNumber,
            MaxOffsetNumber as usize as c_int,
        );
        Assert!(num_offsets as usize <= MaxOffsetNumber as usize);

        /*
         * Pin the visibility map page in case we need to mark the page
         * all-visible.  In most cases this will be very cheap, because we'll
         * already have the correct page pinned anyway.
         */
        visibilitymap_pin((*vacrel).rel, blkno, &raw mut vmbuffer);

        /* We need a non-cleanup exclusive lock to mark dead_items unused */
        LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);
        lazy_vacuum_heap_page(
            vacrel,
            blkno,
            buf,
            offsets.as_mut_ptr() as *mut OffsetNumber,
            num_offsets,
            vmbuffer,
        );

        /* Now that we've vacuumed the page, record its available space */
        page = BufferGetPage(buf);
        freespace = PageGetHeapFreeSpace(page);

        UnlockReleaseBuffer(buf);
        RecordPageWithFreeSpace((*vacrel).rel, blkno, freespace);
        vacuumed_pages = vacuumed_pages.wrapping_add(1);
    }

    read_stream_end(stream);
    TidStoreEndIterate(iter);

    (*vacrel).blkno = InvalidBlockNumber;
    if BufferIsValid(vmbuffer) {
        ReleaseBuffer(vmbuffer);
    }

    /*
     * We set all LP_DEAD items from the first heap pass to LP_UNUSED during
     * the second heap pass.  No more, no less.
     */
    Assert!(
        (*vacrel).num_index_scans > 1
            || ((*(*vacrel).dead_items_info).num_items == (*vacrel).lpdead_items
                && vacuumed_pages == (*vacrel).lpdead_item_pages)
    );

    ereport!(
        DEBUG2,
        errmsg!(
            "table \"%s\": removed %lld dead item identifiers in %u pages",
            (*vacrel).relname,
            (*(*vacrel).dead_items_info).num_items,
            vacuumed_pages
        )
    );

    /* Revert to the previous phase information for error traceback */
    restore_vacuum_error_info(vacrel, saved_err_info.as_ptr());
}

/*
 *	lazy_vacuum_heap_page() -- free page's LP_DEAD items listed in the
 *						  vacrel->dead_items store.
 *
 * Caller must have an exclusive buffer lock on the buffer (though a full
 * cleanup lock is also acceptable).  vmbuffer must be valid and already have
 * a pin on blkno's visibility map page.
 */
unsafe fn lazy_vacuum_heap_page(
    vacrel: *mut LVRelState,
    blkno: BlockNumber,
    buffer: Buffer,
    deadoffsets: *mut OffsetNumber,
    num_offsets: c_int,
    vmbuffer: Buffer,
) {
    let page: Page = BufferGetPage(buffer);
    let mut unused = MaybeUninit::<[OffsetNumber; MaxHeapTuplesPerPage as usize]>::uninit();
    let unused_p: *mut OffsetNumber = unused.as_mut_ptr() as *mut OffsetNumber;
    let mut nunused: c_int = 0;
    let mut newest_live_xid: TransactionId = InvalidTransactionId; /* uninitialized in the C */
    let mut conflict_xid: TransactionId = InvalidTransactionId;
    let mut all_frozen: bool = false; /* uninitialized in the C */
    let mut saved_err_info = MaybeUninit::<LVSavedErrInfo>::uninit();
    let mut vmflags: uint8 = 0;

    Assert!((*vacrel).do_index_vacuuming);

    pgstat_progress_update_param(PROGRESS_VACUUM_HEAP_BLKS_VACUUMED, blkno as int64);

    /* Update error traceback information */
    update_vacuum_error_info(
        vacrel,
        saved_err_info.as_mut_ptr(),
        VACUUM_ERRCB_PHASE_VACUUM_HEAP as c_int,
        blkno,
        InvalidOffsetNumber,
    );

    /*
     * Before marking dead items unused, check whether the page will become
     * all-visible once that change is applied. This lets us reap the tuples
     * and mark the page all-visible within the same critical section,
     * enabling both changes to be emitted in a single WAL record. Since the
     * visibility checks may perform I/O and allocate memory, they must be
     * done outside the critical section.
     */
    if heap_page_would_be_all_visible(
        (*vacrel).rel,
        buffer,
        (*vacrel).vistest,
        true,
        deadoffsets,
        num_offsets,
        &raw mut all_frozen,
        &raw mut newest_live_xid,
        &raw mut (*vacrel).offnum,
    ) {
        vmflags = (vmflags as c_int | VISIBILITYMAP_ALL_VISIBLE) as uint8;
        if all_frozen {
            vmflags = (vmflags as c_int | VISIBILITYMAP_ALL_FROZEN) as uint8;
            Assert!(!TransactionIdIsValid(newest_live_xid));
        }

        /*
         * Take the lock on the vmbuffer before entering a critical section.
         * The heap page lock must also be held while updating the VM to
         * ensure consistency.
         */
        LockBuffer(vmbuffer, BUFFER_LOCK_EXCLUSIVE);
    }

    START_CRIT_SECTION();

    let mut i: c_int = 0;
    while i < num_offsets {
        let itemid: ItemId;
        let toff: OffsetNumber = *deadoffsets.offset(i as isize);

        itemid = PageGetItemId(page, toff);

        Assert!(ItemIdIsDead(itemid) && !ItemIdHasStorage(itemid));
        ItemIdSetUnused(itemid);
        /*
         * unused[nunused++] = toff: one entry per LP_DEAD item of a heap
         * page, so below MaxHeapTuplesPerPage
         */
        *unused_p.offset(nunused as isize) = toff;
        nunused += 1;
        i += 1;
    }

    Assert!(nunused > 0);

    /* Attempt to truncate line pointer array now */
    PageTruncateLinePointerArray(page);

    if (vmflags as c_int & VISIBILITYMAP_VALID_BITS) != 0 {
        /*
         * The page is guaranteed to have had dead line pointers, so we always
         * set PD_ALL_VISIBLE.
         */
        PageSetAllVisible(page);
        PageClearPrunable(page);
        let _ = visibilitymap_set(blkno, vmbuffer, vmflags, (*(*vacrel).rel).rd_locator);
        conflict_xid = newest_live_xid;
    }

    /*
     * Mark buffer dirty before we write WAL.
     */
    MarkBufferDirty(buffer);

    /* XLOG stuff */
    if RelationNeedsWAL((*vacrel).rel) {
        log_heap_prune_and_freeze(
            (*vacrel).rel,
            buffer,
            if vmflags != 0 {
                vmbuffer
            } else {
                InvalidBuffer
            },
            vmflags,
            conflict_xid,
            false, /* no cleanup lock required */
            PRUNE_VACUUM_CLEANUP,
            null_mut(),
            0, /* frozen */
            null_mut(),
            0, /* redirected */
            null_mut(),
            0, /* dead */
            unused_p,
            nunused,
        );
    }

    END_CRIT_SECTION();

    if (vmflags as c_int & VISIBILITYMAP_ALL_VISIBLE) != 0 {
        /* Count the newly set VM page for logging */
        LockBuffer(vmbuffer, BUFFER_LOCK_UNLOCK);
        (*vacrel).new_all_visible_pages = (*vacrel).new_all_visible_pages.wrapping_add(1);
        if all_frozen {
            (*vacrel).new_all_visible_all_frozen_pages =
                (*vacrel).new_all_visible_all_frozen_pages.wrapping_add(1);
        }
    }

    /* Revert to the previous phase information for error traceback */
    restore_vacuum_error_info(vacrel, saved_err_info.as_ptr());
}

/*
 * Trigger the failsafe to avoid wraparound failure when vacrel table has a
 * relfrozenxid and/or relminmxid that is dangerously far in the past.
 * Triggering the failsafe makes the ongoing VACUUM bypass any further index
 * vacuuming and heap vacuuming.  Truncating the heap is also bypassed.
 *
 * Any remaining work (work that VACUUM cannot just bypass) is typically sped
 * up when the failsafe triggers.  VACUUM stops applying any cost-based delay
 * that it started out with.
 *
 * Returns true when failsafe has been triggered.
 */
unsafe fn lazy_check_wraparound_failsafe(vacrel: *mut LVRelState) -> bool {
    pg_func!(lazy_check_wraparound_failsafe);
    /* Don't warn more than once per VACUUM */
    if VacuumFailsafeActive {
        return true;
    }

    if vacuum_xid_failsafe_check(&raw const (*vacrel).cutoffs) {
        let progress_index: [c_int; 3] = [
            PROGRESS_VACUUM_INDEXES_TOTAL,
            PROGRESS_VACUUM_INDEXES_PROCESSED,
            PROGRESS_VACUUM_MODE,
        ];
        let progress_val: [int64; 3] = [0, 0, PROGRESS_VACUUM_MODE_FAILSAFE as int64];

        VacuumFailsafeActive = true;

        /*
         * We abandon use of the strategy in failsafe mode to allow use of all
         * of shared buffers. vacrel->bstrategy is not the source of truth for
         * an ongoing heap scan, but clear it just for tidiness. Any ongoing
         * phase I heap scan has its own references to the strategy and clears
         * them separately (see lazy_scan_heap()). And none of the other
         * vacuum phases will read from vacrel->bstrategy once failsafe mode
         * is engaged. The phase I read stream clears the strategy references
         * held by the ReadBuffersOperations outside of this function because
         * lazy_check_wraparound_failsafe() may be called from any phase of
         * vacuum, including when the phase I stream is inactive.
         *
         * We assume the caller who allocated the memory for the
         * BufferAccessStrategy will free it.
         */
        (*vacrel).bstrategy = null_mut();

        /* Disable index vacuuming, index cleanup, and heap rel truncation */
        (*vacrel).do_index_vacuuming = false;
        (*vacrel).do_index_cleanup = false;
        (*vacrel).do_rel_truncate = false;

        /* Reset the progress counters and set the failsafe mode */
        pgstat_progress_update_multi_param(3, progress_index.as_ptr(), progress_val.as_ptr());

        ereport!(
            WARNING,
            errmsg!(
                "bypassing nonessential maintenance of table \"%s.%s.%s\" as a failsafe after %d index scans",
                (*vacrel).dbname,
                (*vacrel).relnamespace,
                (*vacrel).relname,
                (*vacrel).num_index_scans
            ),
            errdetail!("The table's relfrozenxid or relminmxid is too far in the past."),
            errhint!(
                "Consider increasing configuration parameter \"maintenance_work_mem\" or \"autovacuum_work_mem\".\nYou might also need to consider other ways for VACUUM to keep up with the allocation of transaction IDs."
            )
        );

        /* Stop applying cost limits from this point on */
        VacuumCostActive = false;
        VacuumCostBalance = 0;

        return true;
    }

    false
}

/*
 *	lazy_cleanup_all_indexes() -- cleanup all indexes of relation.
 */
unsafe fn lazy_cleanup_all_indexes(vacrel: *mut LVRelState) {
    let reltuples: f64 = (*vacrel).new_rel_tuples;
    let estimated_count: bool = (*vacrel).scanned_pages < (*vacrel).rel_pages;
    let progress_start_index: [c_int; 2] = [PROGRESS_VACUUM_PHASE, PROGRESS_VACUUM_INDEXES_TOTAL];
    let progress_end_index: [c_int; 2] = [
        PROGRESS_VACUUM_INDEXES_TOTAL,
        PROGRESS_VACUUM_INDEXES_PROCESSED,
    ];
    let mut progress_start_val: [int64; 2] = [0; 2]; /* uninitialized in the C */
    let progress_end_val: [int64; 2] = [0, 0];

    Assert!((*vacrel).do_index_cleanup);
    Assert!((*vacrel).nindexes > 0);

    /*
     * Report that we are now cleaning up indexes and the number of indexes to
     * cleanup.
     */
    progress_start_val[0] = PROGRESS_VACUUM_PHASE_INDEX_CLEANUP as int64;
    progress_start_val[1] = (*vacrel).nindexes as int64;
    pgstat_progress_update_multi_param(
        2,
        progress_start_index.as_ptr(),
        progress_start_val.as_ptr(),
    );

    if !ParallelVacuumIsActive(vacrel) {
        let mut idx: c_int = 0;
        while idx < (*vacrel).nindexes {
            let indrel: Relation = *(*vacrel).indrels.offset(idx as isize);
            let istat: *mut IndexBulkDeleteResult = *(*vacrel).indstats.offset(idx as isize);

            *(*vacrel).indstats.offset(idx as isize) =
                lazy_cleanup_one_index(indrel, istat, reltuples, estimated_count, vacrel);

            /* Report the number of indexes cleaned up */
            pgstat_progress_update_param(PROGRESS_VACUUM_INDEXES_PROCESSED, (idx + 1) as int64);
            idx += 1;
        }
    } else {
        /* Outsource everything to parallel variant */
        parallel_vacuum_cleanup_all_indexes(
            (*vacrel).pvs,
            reltuples,
            (*vacrel).num_index_scans,
            estimated_count,
            &raw mut (*vacrel).worker_usage.cleanup,
        );
    }

    /* Reset the progress counters */
    pgstat_progress_update_multi_param(2, progress_end_index.as_ptr(), progress_end_val.as_ptr());
}

/*
 *	lazy_vacuum_one_index() -- vacuum index relation.
 *
 *		Delete all the index tuples containing a TID collected in
 *		vacrel->dead_items.  Also update running statistics. Exact
 *		details depend on index AM's ambulkdelete routine.
 *
 *		reltuples is the number of heap tuples to be passed to the
 *		bulkdelete callback.  It's always assumed to be estimated.
 *		See indexam.sgml for more info.
 *
 * Returns bulk delete stats derived from input stats
 */
unsafe fn lazy_vacuum_one_index(
    indrel: Relation,
    mut istat: *mut IndexBulkDeleteResult,
    reltuples: f64,
    vacrel: *mut LVRelState,
) -> *mut IndexBulkDeleteResult {
    let mut ivinfo: IndexVacuumInfo = zeroed(); /* uninitialized in the C */
    let mut saved_err_info = MaybeUninit::<LVSavedErrInfo>::uninit();

    ivinfo.index = indrel;
    ivinfo.heaprel = (*vacrel).rel;
    ivinfo.analyze_only = false;
    ivinfo.is_autovacuum = AmAutoVacuumWorkerProcess();
    ivinfo.report_progress = false;
    ivinfo.estimated_count = true;
    ivinfo.message_level = DEBUG2;
    ivinfo.num_heap_tuples = reltuples;
    ivinfo.strategy = (*vacrel).bstrategy;

    /*
     * Update error traceback information.
     *
     * The index name is saved during this phase and restored immediately
     * after this phase.  See vacuum_error_callback.
     */
    Assert!((*vacrel).indname.is_null());
    (*vacrel).indname = pstrdup(RelationGetRelationName(indrel));
    update_vacuum_error_info(
        vacrel,
        saved_err_info.as_mut_ptr(),
        VACUUM_ERRCB_PHASE_VACUUM_INDEX as c_int,
        InvalidBlockNumber,
        InvalidOffsetNumber,
    );

    /* Do bulk deletion */
    istat = vac_bulkdel_one_index(
        &raw mut ivinfo,
        istat,
        (*vacrel).dead_items,
        (*vacrel).dead_items_info,
    );

    /* Revert to the previous phase information for error traceback */
    restore_vacuum_error_info(vacrel, saved_err_info.as_ptr());
    pfree((*vacrel).indname as *mut c_void);
    (*vacrel).indname = null_mut();

    istat
}

/*
 *	lazy_cleanup_one_index() -- do post-vacuum cleanup for index relation.
 *
 *		Calls index AM's amvacuumcleanup routine.  reltuples is the number
 *		of heap tuples and estimated_count is true if reltuples is an
 *		estimated value.  See indexam.sgml for more info.
 *
 * Returns bulk delete stats derived from input stats
 */
unsafe fn lazy_cleanup_one_index(
    indrel: Relation,
    mut istat: *mut IndexBulkDeleteResult,
    reltuples: f64,
    estimated_count: bool,
    vacrel: *mut LVRelState,
) -> *mut IndexBulkDeleteResult {
    let mut ivinfo: IndexVacuumInfo = zeroed(); /* uninitialized in the C */
    let mut saved_err_info = MaybeUninit::<LVSavedErrInfo>::uninit();

    ivinfo.index = indrel;
    ivinfo.heaprel = (*vacrel).rel;
    ivinfo.analyze_only = false;
    ivinfo.is_autovacuum = AmAutoVacuumWorkerProcess();
    ivinfo.report_progress = false;
    ivinfo.estimated_count = estimated_count;
    ivinfo.message_level = DEBUG2;

    ivinfo.num_heap_tuples = reltuples;
    ivinfo.strategy = (*vacrel).bstrategy;

    /*
     * Update error traceback information.
     *
     * The index name is saved during this phase and restored immediately
     * after this phase.  See vacuum_error_callback.
     */
    Assert!((*vacrel).indname.is_null());
    (*vacrel).indname = pstrdup(RelationGetRelationName(indrel));
    update_vacuum_error_info(
        vacrel,
        saved_err_info.as_mut_ptr(),
        VACUUM_ERRCB_PHASE_INDEX_CLEANUP as c_int,
        InvalidBlockNumber,
        InvalidOffsetNumber,
    );

    istat = vac_cleanup_one_index(&raw mut ivinfo, istat);

    /* Revert to the previous phase information for error traceback */
    restore_vacuum_error_info(vacrel, saved_err_info.as_ptr());
    pfree((*vacrel).indname as *mut c_void);
    (*vacrel).indname = null_mut();

    istat
}

/*
 * should_attempt_truncation - should we attempt to truncate the heap?
 *
 * Don't even think about it unless we have a shot at releasing a goodly
 * number of pages.  Otherwise, the time taken isn't worth it, mainly because
 * an AccessExclusive lock must be replayed on any hot standby, where it can
 * be particularly disruptive.
 *
 * Also don't attempt it if wraparound failsafe is in effect.  The entire
 * system might be refusing to allocate new XIDs at this point.  The system
 * definitely won't return to normal unless and until VACUUM actually advances
 * the oldest relfrozenxid -- which hasn't happened for target rel just yet.
 * If lazy_truncate_heap attempted to acquire an AccessExclusiveLock to
 * truncate the table under these circumstances, an XID exhaustion error might
 * make it impossible for VACUUM to fix the underlying XID exhaustion problem.
 * There is very little chance of truncation working out when the failsafe is
 * in effect in any case.  lazy_scan_prune makes the optimistic assumption
 * that any LP_DEAD items it encounters will always be LP_UNUSED by the time
 * we're called.
 */
#[allow(clippy::needless_bool)]
unsafe fn should_attempt_truncation(vacrel: *mut LVRelState) -> bool {
    let possibly_freeable: BlockNumber;

    if !(*vacrel).do_rel_truncate || VacuumFailsafeActive {
        return false;
    }

    possibly_freeable = (*vacrel).rel_pages.wrapping_sub((*vacrel).nonempty_pages);
    if possibly_freeable > 0
        && (possibly_freeable >= REL_TRUNCATE_MINIMUM as BlockNumber
            || possibly_freeable >= (*vacrel).rel_pages / REL_TRUNCATE_FRACTION as BlockNumber)
    {
        return true;
    }

    false
}

/*
 * lazy_truncate_heap - try to truncate off any empty pages at the end
 */
unsafe fn lazy_truncate_heap(vacrel: *mut LVRelState) {
    pg_func!(lazy_truncate_heap);
    let mut orig_rel_pages: BlockNumber = (*vacrel).rel_pages;
    let mut new_rel_pages: BlockNumber;
    let mut lock_waiter_detected: bool;
    let mut lock_retry: c_int;

    /* Report that we are now truncating */
    pgstat_progress_update_param(
        PROGRESS_VACUUM_PHASE,
        PROGRESS_VACUUM_PHASE_TRUNCATE as int64,
    );

    /* Update error traceback information one last time */
    update_vacuum_error_info(
        vacrel,
        null_mut(),
        VACUUM_ERRCB_PHASE_TRUNCATE as c_int,
        (*vacrel).nonempty_pages,
        InvalidOffsetNumber,
    );

    /*
     * Loop until no more truncating can be done.
     */
    /* do { ... } while (new_rel_pages > vacrel->nonempty_pages && lock_waiter_detected); */
    loop {
        /*
         * We need full exclusive lock on the relation in order to do
         * truncation. If we can't get it, give up rather than waiting --- we
         * don't want to block other backends, and we don't want to deadlock
         * (which is quite possible considering we already hold a lower-grade
         * lock).
         */
        lock_waiter_detected = false;
        lock_retry = 0;
        loop {
            if ConditionalLockRelation((*vacrel).rel, AccessExclusiveLock as LOCKMODE) {
                break;
            }

            /*
             * Check for interrupts while trying to (re-)acquire the exclusive
             * lock.
             */
            CHECK_FOR_INTERRUPTS();

            /* ++lock_retry: a loop counter, at most 101 */
            lock_retry += 1;
            if lock_retry > (VACUUM_TRUNCATE_LOCK_TIMEOUT / VACUUM_TRUNCATE_LOCK_WAIT_INTERVAL) {
                /*
                 * We failed to establish the lock in the specified number of
                 * retries. This means we give up truncating.
                 */
                ereport!(
                    if (*vacrel).verbose { INFO } else { DEBUG2 },
                    errmsg!(
                        "\"%s\": stopping truncate due to conflicting lock request",
                        (*vacrel).relname
                    )
                );
                return;
            }

            let _ = WaitLatch(
                MyLatch,
                WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
                VACUUM_TRUNCATE_LOCK_WAIT_INTERVAL as c_long,
                WAIT_EVENT_VACUUM_TRUNCATE as uint32,
            );
            ResetLatch(MyLatch);
        }

        /*
         * Now that we have exclusive lock, look to see if the rel has grown
         * whilst we were vacuuming with non-exclusive lock.  If so, give up;
         * the newly added pages presumably contain non-deletable tuples.
         */
        new_rel_pages = RelationGetNumberOfBlocks((*vacrel).rel);
        if new_rel_pages != orig_rel_pages {
            /*
             * Note: we intentionally don't update vacrel->rel_pages with the
             * new rel size here.  If we did, it would amount to assuming that
             * the new pages are empty, which is unlikely. Leaving the numbers
             * alone amounts to assuming that the new pages have the same
             * tuple density as existing ones, which is less unlikely.
             */
            UnlockRelation((*vacrel).rel, AccessExclusiveLock as LOCKMODE);
            return;
        }

        /*
         * Scan backwards from the end to verify that the end pages actually
         * contain no tuples.  This is *necessary*, not optional, because
         * other backends could have added tuples to these pages whilst we
         * were vacuuming.
         */
        new_rel_pages = count_nondeletable_pages(vacrel, &raw mut lock_waiter_detected);
        (*vacrel).blkno = new_rel_pages;

        if new_rel_pages >= orig_rel_pages {
            /* can't do anything after all */
            UnlockRelation((*vacrel).rel, AccessExclusiveLock as LOCKMODE);
            return;
        }

        /*
         * Okay to truncate.
         */
        RelationTruncate((*vacrel).rel, new_rel_pages);

        /*
         * We can release the exclusive lock as soon as we have truncated.
         * Other backends can't safely access the relation until they have
         * processed the smgr invalidation that smgrtruncate sent out ... but
         * that should happen as part of standard invalidation processing once
         * they acquire lock on the relation.
         */
        UnlockRelation((*vacrel).rel, AccessExclusiveLock as LOCKMODE);

        /*
         * Update statistics.  Here, it *is* correct to adjust rel_pages
         * without also touching reltuples, since the tuple count wasn't
         * changed by the truncation.
         */
        (*vacrel).removed_pages = (*vacrel)
            .removed_pages
            .wrapping_add(orig_rel_pages.wrapping_sub(new_rel_pages));
        (*vacrel).rel_pages = new_rel_pages;

        ereport!(
            if (*vacrel).verbose { INFO } else { DEBUG2 },
            errmsg!(
                "table \"%s\": truncated %u to %u pages",
                (*vacrel).relname,
                orig_rel_pages,
                new_rel_pages
            )
        );
        orig_rel_pages = new_rel_pages;

        if !(new_rel_pages > (*vacrel).nonempty_pages && lock_waiter_detected) {
            break;
        }
    }
}

/*
 * Rescan end pages to verify that they are (still) empty of tuples.
 *
 * Returns number of nondeletable pages (last nonempty page + 1).
 */
unsafe fn count_nondeletable_pages(
    vacrel: *mut LVRelState,
    lock_waiter_detected: *mut bool,
) -> BlockNumber {
    pg_func!(count_nondeletable_pages);
    const _: () = assert!(
        (PREFETCH_SIZE & (PREFETCH_SIZE - 1)) == 0,
        "prefetch size must be power of 2"
    );

    let mut blkno: BlockNumber;
    let mut prefetchedUntil: BlockNumber;
    let mut starttime: instr_time = zeroed(); /* uninitialized in the C */

    /* Initialize the starttime if we check for conflicting lock requests */
    INSTR_TIME_SET_CURRENT(&raw mut starttime);

    /*
     * Start checking blocks at what we believe relation end to be and move
     * backwards.  (Strange coding of loop control is needed because blkno is
     * unsigned.)  To make the scan faster, we prefetch a few blocks at a time
     * in forward direction, so that OS-level readahead can kick in.
     */
    blkno = (*vacrel).rel_pages;
    prefetchedUntil = InvalidBlockNumber;
    while blkno > (*vacrel).nonempty_pages {
        let buf: Buffer;
        let page: Page;
        let mut offnum: OffsetNumber;
        let maxoff: OffsetNumber;
        let mut hastup: bool;

        /*
         * Check if another process requests a lock on our relation. We are
         * holding an AccessExclusiveLock here, so they will be waiting. We
         * only do this once per VACUUM_TRUNCATE_LOCK_CHECK_INTERVAL, and we
         * only check if that interval has elapsed once every 32 blocks to
         * keep the number of system calls and actual shared lock table
         * lookups to a minimum.
         */
        /* (blkno % 32) == 0 */
        if blkno.is_multiple_of(32) {
            let mut currenttime: instr_time = zeroed(); /* uninitialized in the C */
            let mut elapsed: instr_time;

            INSTR_TIME_SET_CURRENT(&raw mut currenttime);
            elapsed = currenttime;
            INSTR_TIME_SUBTRACT(&raw mut elapsed, starttime);
            if (INSTR_TIME_GET_MICROSEC(elapsed) / 1000)
                >= VACUUM_TRUNCATE_LOCK_CHECK_INTERVAL as int64
            {
                if LockHasWaitersRelation((*vacrel).rel, AccessExclusiveLock as LOCKMODE) {
                    ereport!(
                        if (*vacrel).verbose { INFO } else { DEBUG2 },
                        errmsg!(
                            "table \"%s\": suspending truncate due to conflicting lock request",
                            (*vacrel).relname
                        )
                    );

                    *lock_waiter_detected = true;
                    return blkno;
                }
                starttime = currenttime;
            }
        }

        /*
         * We don't insert a vacuum delay point here, because we have an
         * exclusive lock on the table which we want to hold for as short a
         * time as possible.  We still need to check for interrupts however.
         */
        CHECK_FOR_INTERRUPTS();

        /* the loop condition keeps blkno above nonempty_pages, so above 0 */
        blkno -= 1;

        /* If we haven't prefetched this lot yet, do so now. */
        if prefetchedUntil > blkno {
            let prefetchStart: BlockNumber;
            let mut pblkno: BlockNumber;

            prefetchStart = blkno & !(PREFETCH_SIZE - 1);
            pblkno = prefetchStart;
            /* pblkno stays at most blkno, below InvalidBlockNumber */
            while pblkno <= blkno {
                let _ = PrefetchBuffer((*vacrel).rel, MAIN_FORKNUM, pblkno);
                CHECK_FOR_INTERRUPTS();
                pblkno += 1;
            }
            prefetchedUntil = prefetchStart;
        }

        buf = ReadBufferExtended(
            (*vacrel).rel,
            MAIN_FORKNUM,
            blkno,
            RBM_NORMAL,
            (*vacrel).bstrategy,
        );

        /* In this phase we only need shared access to the buffer */
        LockBuffer(buf, BUFFER_LOCK_SHARE);

        page = BufferGetPage(buf);

        if PageIsNew(page) || PageIsEmpty(page) {
            UnlockReleaseBuffer(buf);
            continue;
        }

        hastup = false;
        maxoff = PageGetMaxOffsetNumber(page);
        offnum = FirstOffsetNumber;
        while offnum <= maxoff {
            let itemid: ItemId;

            itemid = PageGetItemId(page, offnum);

            /*
             * Note: any non-unused item should be taken as a reason to keep
             * this page.  Even an LP_DEAD item makes truncation unsafe, since
             * we must not have cleaned out its index entries.
             */
            if ItemIdIsUsed(itemid) {
                hastup = true;
                break; /* can stop scanning */
            }
            offnum = OffsetNumberNext(offnum);
        } /* scan along page */

        UnlockReleaseBuffer(buf);

        /* Done scanning if we found a tuple here */
        if hastup {
            return blkno.wrapping_add(1);
        }
    }

    /*
     * If we fall out of the loop, all the previously-thought-to-be-empty
     * pages still are; we need not bother to look at the last known-nonempty
     * page.
     */
    (*vacrel).nonempty_pages
}

/*
 * Allocate dead_items and dead_items_info (either using palloc, or in dynamic
 * shared memory). Sets both in vacrel for caller.
 *
 * Also handles parallel initialization as part of allocating dead_items in
 * DSM when required.
 */
unsafe fn dead_items_alloc(vacrel: *mut LVRelState, nworkers: c_int) {
    pg_func!(dead_items_alloc);
    let dead_items_info: *mut VacDeadItemsInfo;
    let vac_work_mem: c_int = if AmAutoVacuumWorkerProcess() && autovacuum_work_mem != -1 {
        autovacuum_work_mem
    } else {
        maintenance_work_mem
    };

    /*
     * Initialize state for a parallel vacuum.  As of now, only one worker can
     * be used for an index, so we invoke parallelism only if there are at
     * least two indexes on a table.
     */
    if nworkers >= 0 && (*vacrel).nindexes > 1 && (*vacrel).do_index_vacuuming {
        /*
         * Since parallel workers cannot access data in temporary tables, we
         * can't perform parallel vacuum on them.
         */
        if RelationUsesLocalBuffers((*vacrel).rel) {
            /*
             * Give warning only if the user explicitly tries to perform a
             * parallel vacuum on the temporary table.
             */
            if nworkers > 0 {
                ereport!(
                    WARNING,
                    errmsg!(
                        "disabling parallel option of vacuum on \"%s\" --- cannot vacuum temporary tables in parallel",
                        (*vacrel).relname
                    )
                );
            }
        } else {
            (*vacrel).pvs = parallel_vacuum_init(
                (*vacrel).rel,
                (*vacrel).indrels,
                (*vacrel).nindexes,
                nworkers,
                vac_work_mem,
                if (*vacrel).verbose { INFO } else { DEBUG2 },
                (*vacrel).bstrategy,
            );
        }

        /*
         * If parallel mode started, dead_items and dead_items_info spaces are
         * allocated in DSM.
         */
        if ParallelVacuumIsActive(vacrel) {
            (*vacrel).dead_items =
                parallel_vacuum_get_dead_items((*vacrel).pvs, &raw mut (*vacrel).dead_items_info);
            return;
        }
    }

    /*
     * Serial VACUUM case. Allocate both dead_items and dead_items_info
     * locally.
     */

    dead_items_info = palloc_object::<VacDeadItemsInfo>();
    (*dead_items_info).max_bytes = (vac_work_mem as Size).wrapping_mul(1024 as Size);
    (*dead_items_info).num_items = 0;
    (*vacrel).dead_items_info = dead_items_info;

    (*vacrel).dead_items = TidStoreCreateLocal((*dead_items_info).max_bytes, true);
}

/*
 * Add the given block number and offset numbers to dead_items.
 */
unsafe fn dead_items_add(
    vacrel: *mut LVRelState,
    blkno: BlockNumber,
    offsets: *mut OffsetNumber,
    num_offsets: c_int,
) {
    let prog_index: [c_int; 2] = [
        PROGRESS_VACUUM_NUM_DEAD_ITEM_IDS,
        PROGRESS_VACUUM_DEAD_TUPLE_BYTES,
    ];
    let mut prog_val: [int64; 2] = [0; 2]; /* uninitialized in the C */

    TidStoreSetBlockOffsets((*vacrel).dead_items, blkno, offsets, num_offsets);
    (*(*vacrel).dead_items_info).num_items = (*(*vacrel).dead_items_info)
        .num_items
        .wrapping_add(num_offsets as int64);

    /* update the progress information */
    prog_val[0] = (*(*vacrel).dead_items_info).num_items;
    prog_val[1] = TidStoreMemoryUsage((*vacrel).dead_items) as int64;
    pgstat_progress_update_multi_param(2, prog_index.as_ptr(), prog_val.as_ptr());
}

/*
 * Forget all collected dead items.
 */
unsafe fn dead_items_reset(vacrel: *mut LVRelState) {
    /* Update statistics for dead items */
    (*vacrel).num_dead_items_resets = (*vacrel).num_dead_items_resets.wrapping_add(1);
    (*vacrel).total_dead_items_bytes = (*vacrel)
        .total_dead_items_bytes
        .wrapping_add(TidStoreMemoryUsage((*vacrel).dead_items));

    if ParallelVacuumIsActive(vacrel) {
        parallel_vacuum_reset_dead_items((*vacrel).pvs);
        (*vacrel).dead_items =
            parallel_vacuum_get_dead_items((*vacrel).pvs, &raw mut (*vacrel).dead_items_info);
        return;
    }

    /* Recreate the tidstore with the same max_bytes limitation */
    TidStoreDestroy((*vacrel).dead_items);
    (*vacrel).dead_items = TidStoreCreateLocal((*(*vacrel).dead_items_info).max_bytes, true);

    /* Reset the counter */
    (*(*vacrel).dead_items_info).num_items = 0;
}

/*
 * Perform cleanup for resources allocated in dead_items_alloc
 */
unsafe fn dead_items_cleanup(vacrel: *mut LVRelState) {
    if !ParallelVacuumIsActive(vacrel) {
        /* Don't bother with pfree here */
        return;
    }

    /* End parallel mode */
    parallel_vacuum_end((*vacrel).pvs, (*vacrel).indstats);
    (*vacrel).pvs = null_mut();
}

/*
 * Wrapper for heap_page_would_be_all_visible() which can be used for callers
 * that expect no LP_DEAD on the page. Currently assert-only, but there is no
 * reason not to use it outside of asserts.
 */
#[cfg(USE_ASSERT_CHECKING)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn heap_page_is_all_visible(
    rel: Relation,
    buf: Buffer,
    vistest: *mut GlobalVisState,
    all_frozen: *mut bool,
    newest_live_xid: *mut TransactionId,
    logging_offnum: *mut OffsetNumber,
) -> bool {
    /*
     * Pass allow_update_vistest as false so that the GlobalVisState
     * boundaries used here match those used by the pruning code we are
     * cross-checking. Allowing an update could move the boundaries between
     * the two calls, causing a spurious assertion failure.
     */
    heap_page_would_be_all_visible(
        rel,
        buf,
        vistest,
        false,
        null_mut(),
        0,
        all_frozen,
        newest_live_xid,
        logging_offnum,
    )
}

/*
 * Check whether the heap page in buf is all-visible except for the dead
 * tuples referenced in the deadoffsets array.
 *
 * Vacuum uses this to check if a page would become all-visible after reaping
 * known dead tuples. This function does not remove the dead items.
 *
 * This cannot be called in a critical section, as the visibility checks may
 * perform IO and allocate memory.
 *
 * Returns true if the page is all-visible other than the provided
 * deadoffsets and false otherwise.
 *
 * vistest is used to determine visibility. If allow_update_vistest is true,
 * the boundaries of the GlobalVisState may be updated when checking the
 * visibility of the newest live XID on the page.
 *
 * Output parameters:
 *
 *  - *all_frozen: true if every tuple on the page is frozen
 *  - *newest_live_xid: newest xmin of live tuples on the page
 *  - *logging_offnum: OffsetNumber of current tuple being processed;
 *     used by vacuum's error callback system.
 *
 * Callers looking to verify that the page is already all-visible can call
 * heap_page_is_all_visible().
 *
 * This logic is closely related to heap_prune_record_unchanged_lp_normal().
 * If you modify this function, ensure consistency with that code. An
 * assertion cross-checks that both remain in agreement. Do not introduce new
 * side-effects.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn heap_page_would_be_all_visible(
    rel: Relation,
    buf: Buffer,
    vistest: *mut GlobalVisState,
    allow_update_vistest: bool,
    deadoffsets: *mut OffsetNumber,
    ndeadoffsets: c_int,
    all_frozen: *mut bool,
    newest_live_xid: *mut TransactionId,
    logging_offnum: *mut OffsetNumber,
) -> bool {
    pg_func!(heap_page_would_be_all_visible);
    let page: Page = BufferGetPage(buf);
    let blockno: BlockNumber = BufferGetBlockNumber(buf);
    let mut offnum: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut all_visible: bool = true;
    let mut matched_dead_count: c_int = 0;

    *newest_live_xid = InvalidTransactionId;
    *all_frozen = true;

    Assert!(ndeadoffsets == 0 || !deadoffsets.is_null());

    if ASSERT_CHECKING {
        /* Confirm input deadoffsets[] is strictly sorted */
        if ndeadoffsets > 1 {
            let mut i: c_int = 1;
            while i < ndeadoffsets {
                Assert!(*deadoffsets.offset((i - 1) as isize) < *deadoffsets.offset(i as isize));
                i += 1;
            }
        }
    }

    maxoff = PageGetMaxOffsetNumber(page);
    offnum = FirstOffsetNumber;
    while offnum <= maxoff && all_visible {
        let itemid: ItemId;
        let mut tuple: HeapTupleData = zeroed(); /* uninitialized in the C */
        let mut dead_after: TransactionId = InvalidTransactionId; /* uninitialized in the C */

        /*
         * Set the offset number so that we can display it along with any
         * error that occurred while processing this tuple.
         */
        *logging_offnum = offnum;
        itemid = PageGetItemId(page, offnum);

        /* Unused or redirect line pointers are of no interest */
        if !ItemIdIsUsed(itemid) || ItemIdIsRedirected(itemid) {
            offnum = OffsetNumberNext(offnum);
            continue;
        }

        ItemPointerSet(&raw mut tuple.t_self, blockno, offnum);

        /*
         * Dead line pointers can have index pointers pointing to them. So
         * they can't be treated as visible
         */
        if ItemIdIsDead(itemid) {
            if deadoffsets.is_null()
                || matched_dead_count >= ndeadoffsets
                || *deadoffsets.offset(matched_dead_count as isize) != offnum
            {
                /* *all_frozen = all_visible = false; */
                all_visible = false;
                *all_frozen = all_visible;
                break;
            }
            matched_dead_count += 1;
            offnum = OffsetNumberNext(offnum);
            continue;
        }

        Assert!(ItemIdIsNormal(itemid));

        tuple.t_data = PageGetItem(page, itemid) as HeapTupleHeader;
        tuple.t_len = ItemIdGetLength(itemid) as uint32;
        tuple.t_tableOid = RelationGetRelid(rel);

        /* Visibility checks may do IO or allocate memory */
        Assert!(CritSectionCount == 0);
        match HeapTupleSatisfiesVacuumHorizon(&raw mut tuple, buf, &raw mut dead_after) {
            HEAPTUPLE_LIVE => {
                /* the C's "break" out of the switch leaves this block */
                'live: {
                    let xmin: TransactionId;

                    /* Check heap_prune_record_unchanged_lp_normal comments */
                    if !HeapTupleHeaderXminCommitted(tuple.t_data) {
                        all_visible = false;
                        *all_frozen = false;
                        break 'live;
                    }

                    /*
                     * The inserter definitely committed. But we don't know if
                     * it is old enough that everyone sees it as committed.
                     * Don't check that now.
                     *
                     * If we scan all tuples without finding one that prevents
                     * the page from being all-visible, we then check whether
                     * any snapshot still considers the newest XID on the page
                     * to be running. In that case, the page is not considered
                     * all-visible.
                     */
                    xmin = HeapTupleHeaderGetXmin(tuple.t_data);

                    /* Track newest xmin on page. */
                    if TransactionIdFollows(xmin, *newest_live_xid) && TransactionIdIsNormal(xmin) {
                        *newest_live_xid = xmin;
                    }

                    /* Check whether this tuple is already frozen or not */
                    if all_visible && *all_frozen && heap_tuple_needs_eventual_freeze(tuple.t_data)
                    {
                        *all_frozen = false;
                    }
                }
            }

            HEAPTUPLE_DEAD
            | HEAPTUPLE_RECENTLY_DEAD
            | HEAPTUPLE_INSERT_IN_PROGRESS
            | HEAPTUPLE_DELETE_IN_PROGRESS => {
                all_visible = false;
                *all_frozen = false;
            }
            _ => {
                elog!(ERROR, "unexpected HeapTupleSatisfiesVacuum result");
            }
        }
        offnum = OffsetNumberNext(offnum);
    } /* scan along page */

    /*
     * After processing all the live tuples on the page, if the newest xmin
     * among them may still be considered running by any snapshot, the page
     * cannot be all-visible.
     */
    if all_visible
        && TransactionIdIsNormal(*newest_live_xid)
        && GlobalVisTestXidConsideredRunning(vistest, *newest_live_xid, allow_update_vistest)
    {
        all_visible = false;
        *all_frozen = false;
    }

    /* Clear the offset information once we have processed the given page. */
    *logging_offnum = InvalidOffsetNumber;

    all_visible
}

/*
 * Update index statistics in pg_class if the statistics are accurate.
 */
unsafe fn update_relstats_all_indexes(vacrel: *mut LVRelState) {
    let indrels: *mut Relation = (*vacrel).indrels;
    let nindexes: c_int = (*vacrel).nindexes;
    let indstats: *mut *mut IndexBulkDeleteResult = (*vacrel).indstats;

    Assert!((*vacrel).do_index_cleanup);

    let mut idx: c_int = 0;
    while idx < nindexes {
        let indrel: Relation = *indrels.offset(idx as isize);
        let istat: *mut IndexBulkDeleteResult = *indstats.offset(idx as isize);

        if istat.is_null() || (*istat).estimated_count {
            idx += 1;
            continue;
        }

        /* Update index statistics */
        vac_update_relstats(
            indrel,
            (*istat).num_pages,
            (*istat).num_index_tuples,
            0,
            0,
            false,
            InvalidTransactionId,
            InvalidMultiXactId,
            null_mut(),
            null_mut(),
            false,
        );
        idx += 1;
    }
}

/*
 * Error context callback for errors occurring during vacuum.  The error
 * context messages for index phases should match the messages set in parallel
 * vacuum.  If you change this function for those phases, change
 * parallel_vacuum_error_callback() as well.
 */
unsafe extern "C" fn vacuum_error_callback(arg: *mut c_void) {
    pg_func!(vacuum_error_callback);
    let errinfo: *mut LVRelState = arg as *mut LVRelState;

    match (*errinfo).phase {
        VACUUM_ERRCB_PHASE_SCAN_HEAP => {
            if BlockNumberIsValid((*errinfo).blkno) {
                if OffsetNumberIsValid((*errinfo).offnum) {
                    errcontext!(
                        "while scanning block %u offset %u of relation \"%s.%s\"",
                        (*errinfo).blkno,
                        (*errinfo).offnum as c_uint,
                        (*errinfo).relnamespace,
                        (*errinfo).relname
                    );
                } else {
                    errcontext!(
                        "while scanning block %u of relation \"%s.%s\"",
                        (*errinfo).blkno,
                        (*errinfo).relnamespace,
                        (*errinfo).relname
                    );
                }
            } else {
                errcontext!(
                    "while scanning relation \"%s.%s\"",
                    (*errinfo).relnamespace,
                    (*errinfo).relname
                );
            }
        }

        VACUUM_ERRCB_PHASE_VACUUM_HEAP => {
            if BlockNumberIsValid((*errinfo).blkno) {
                if OffsetNumberIsValid((*errinfo).offnum) {
                    errcontext!(
                        "while vacuuming block %u offset %u of relation \"%s.%s\"",
                        (*errinfo).blkno,
                        (*errinfo).offnum as c_uint,
                        (*errinfo).relnamespace,
                        (*errinfo).relname
                    );
                } else {
                    errcontext!(
                        "while vacuuming block %u of relation \"%s.%s\"",
                        (*errinfo).blkno,
                        (*errinfo).relnamespace,
                        (*errinfo).relname
                    );
                }
            } else {
                errcontext!(
                    "while vacuuming relation \"%s.%s\"",
                    (*errinfo).relnamespace,
                    (*errinfo).relname
                );
            }
        }

        VACUUM_ERRCB_PHASE_VACUUM_INDEX => {
            errcontext!(
                "while vacuuming index \"%s\" of relation \"%s.%s\"",
                (*errinfo).indname,
                (*errinfo).relnamespace,
                (*errinfo).relname
            );
        }

        VACUUM_ERRCB_PHASE_INDEX_CLEANUP => {
            errcontext!(
                "while cleaning up index \"%s\" of relation \"%s.%s\"",
                (*errinfo).indname,
                (*errinfo).relnamespace,
                (*errinfo).relname
            );
        }

        VACUUM_ERRCB_PHASE_TRUNCATE => {
            if BlockNumberIsValid((*errinfo).blkno) {
                errcontext!(
                    "while truncating relation \"%s.%s\" to %u blocks",
                    (*errinfo).relnamespace,
                    (*errinfo).relname,
                    (*errinfo).blkno
                );
            }
        }

        /* case VACUUM_ERRCB_PHASE_UNKNOWN: default: */
        _ => { /* do nothing; the errinfo may not be initialized */ }
    }
}

/*
 * Updates the information required for vacuum error callback.  This also saves
 * the current information which can be later restored via restore_vacuum_error_info.
 */
unsafe fn update_vacuum_error_info(
    vacrel: *mut LVRelState,
    saved_vacrel: *mut LVSavedErrInfo,
    phase: c_int,
    blkno: BlockNumber,
    offnum: OffsetNumber,
) {
    if !saved_vacrel.is_null() {
        (*saved_vacrel).offnum = (*vacrel).offnum;
        (*saved_vacrel).blkno = (*vacrel).blkno;
        (*saved_vacrel).phase = (*vacrel).phase;
    }

    (*vacrel).blkno = blkno;
    (*vacrel).offnum = offnum;
    (*vacrel).phase = phase as VacErrPhase;
}

/*
 * Restores the vacuum information saved via a prior call to update_vacuum_error_info.
 */
unsafe fn restore_vacuum_error_info(vacrel: *mut LVRelState, saved_vacrel: *const LVSavedErrInfo) {
    (*vacrel).blkno = (*saved_vacrel).blkno;
    (*vacrel).offnum = (*saved_vacrel).offnum;
    (*vacrel).phase = (*saved_vacrel).phase;
}
