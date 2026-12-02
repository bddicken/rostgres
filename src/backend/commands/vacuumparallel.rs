/*-------------------------------------------------------------------------
 *
 * vacuumparallel.rs
 *	  Support routines for parallel vacuum and autovacuum execution. In the
 *	  comments below, the word "vacuum" will refer to both vacuum and
 *	  autovacuum.
 *
 * This file contains routines that are intended to support setting up, using,
 * and tearing down a ParallelVacuumState.
 *
 * In a parallel vacuum, we perform both index bulk deletion and index cleanup
 * with parallel worker processes.  Individual indexes are processed by one
 * vacuum process.  ParallelVacuumState contains shared information as well as
 * the memory space for storing dead items allocated in the DSA area.  We
 * launch parallel worker processes at the start of parallel index
 * bulk-deletion and index cleanup and once all indexes are processed, the
 * parallel worker processes exit.  Each time we process indexes in parallel,
 * the parallel context is re-initialized so that the same DSM can be used for
 * multiple passes of index bulk-deletion and index cleanup.
 *
 * For parallel autovacuum, we need to propagate cost-based vacuum delay
 * parameters from the leader to its workers, as the leader's parameters can
 * change even while processing a table (e.g., due to a config reload).
 * The PVSharedCostParams struct manages these parameters using a
 * generation counter. Each parallel worker polls this shared state and
 * refreshes its local delay parameters whenever a change is detected.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/vacuumparallel.rs
 *
 * Ported from vacuumparallel.c.
 *
 * Port notes.
 *
 * ParallelVacuumState is opaque in commands/vacuum.h; this file defines it,
 * #[repr(C)], under the same name, and the exported functions take and
 * return pg_sys::ParallelVacuumState and convert the pointer on entry.
 * PVSharedCostParams, PVShared, PVIndStats and ParallelVacuumState carry
 * compile-time size and offset assertions with the numbers of a C program
 * compiled against the oracle's headers.  PVIndVacStatus is a C enum with
 * no negative value, an unsigned int.
 *
 * The PARALLEL_VACUUM_KEY_* macros are plain ints, converted to the uint64
 * key where the C passes them.
 *
 * parallel_vacuum_dsm_detach and parallel_vacuum_error_callback are stored
 * as function pointers, so they are private extern "C" functions.
 *
 * The "launched %d parallel vacuum worker(s) ..." messages are
 * errmsg(ngettext(...)) in the C: a computed format, so errmsg() is called
 * directly.  Both formats each ngettext() can return take two %d, the
 * launched and planned worker counts, which are passed.
 *
 * ConfigReloadPending is a volatile sig_atomic_t, read and written with
 * volatile accesses.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]

use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

pg_check_decl!(parallel_vacuum_init(_, _, _, _, _, _, _));
pg_check_decl!(parallel_vacuum_end(_, _));
pg_check_decl!(parallel_vacuum_get_dead_items(_, _));
pg_check_decl!(parallel_vacuum_reset_dead_items(_));
pg_check_decl!(parallel_vacuum_bulkdel_all_indexes(_, _, _, _));
pg_check_decl!(parallel_vacuum_cleanup_all_indexes(_, _, _, _, _));
pg_check_decl!(parallel_vacuum_update_shared_delay_params());
pg_check_decl!(parallel_vacuum_propagate_shared_delay_params());
pg_check_decl!(parallel_vacuum_refresh_cost_params());
pg_check_decl!(parallel_vacuum_main(_, _));

/*
 * DSM keys for parallel vacuum.  Unlike other parallel execution code, since
 * we don't need to worry about DSM keys conflicting with plan_node_id we can
 * use small integers.
 */
const PARALLEL_VACUUM_KEY_SHARED: c_int = 1;
const PARALLEL_VACUUM_KEY_QUERY_TEXT: c_int = 2;
const PARALLEL_VACUUM_KEY_BUFFER_USAGE: c_int = 3;
const PARALLEL_VACUUM_KEY_WAL_USAGE: c_int = 4;
const PARALLEL_VACUUM_KEY_INDEX_STATS: c_int = 5;

/*
 * Struct for cost-based vacuum delay related parameters to share among an
 * autovacuum worker and its parallel vacuum workers.
 */
#[repr(C)]
struct PVSharedCostParams {
    /*
     * The generation counter is incremented by the leader process each time
     * it updates the shared cost-based vacuum delay parameters. Parallel
     * vacuum workers compare it with their local generation,
     * shared_params_generation_local, to detect whether they need to refresh
     * their local parameters. The generation starts from 1 so that a freshly
     * started worker (whose local copy is 0) will always load the initial
     * parameters on its first check.
     */
    generation: pg_atomic_uint32,

    mutex: slock_t, /* protects all fields below */

    /* Parameters to share with parallel workers */
    cost_delay: f64,
    cost_limit: c_int,
    cost_page_dirty: c_int,
    cost_page_hit: c_int,
    cost_page_miss: c_int,
    track_cost_delay_timing: bool,
}

/*
 * Shared information among parallel workers.  So this is allocated in the DSM
 * segment.
 */
#[repr(C)]
struct PVShared {
    /*
     * Target table relid, log level (for messages about parallel workers
     * launched during VACUUM VERBOSE) and query ID.  These fields are not
     * modified during the parallel vacuum.
     */
    relid: Oid,
    elevel: c_int,
    queryid: int64,

    /*
     * Fields for both index vacuum and cleanup.
     *
     * reltuples is the total number of input heap tuples.  We set either old
     * live tuples in the index vacuum case or the new live tuples in the
     * index cleanup case.
     *
     * estimated_count is true if reltuples is an estimated value.  (Note that
     * reltuples could be -1 in this case, indicating we have no idea.)
     */
    reltuples: f64,
    estimated_count: bool,

    /*
     * In single process vacuum we could consume more memory during index
     * vacuuming or cleanup apart from the memory for heap scanning.  In
     * parallel vacuum, since individual vacuum workers can consume memory
     * equal to maintenance_work_mem, the new maintenance_work_mem for each
     * worker is set such that the parallel operation doesn't consume more
     * memory than single process vacuum.
     */
    maintenance_work_mem_worker: c_int,

    /*
     * The number of buffers each worker's Buffer Access Strategy ring should
     * contain.
     */
    ring_nbuffers: c_int,

    /*
     * Shared vacuum cost balance.  During parallel vacuum,
     * VacuumSharedCostBalance points to this value and it accumulates the
     * balance of each parallel vacuum worker.
     */
    cost_balance: pg_atomic_uint32,

    /*
     * Number of active parallel workers.  This is used for computing the
     * minimum threshold of the vacuum cost balance before a worker sleeps for
     * cost-based delay.
     */
    active_nworkers: pg_atomic_uint32,

    /* Counter for vacuuming and cleanup */
    idx: pg_atomic_uint32,

    /* DSA handle where the TidStore lives */
    dead_items_dsa_handle: dsa_handle,

    /* DSA pointer to the shared TidStore */
    dead_items_handle: dsa_pointer,

    /* Statistics of shared dead items */
    dead_items_info: VacDeadItemsInfo,

    /*
     * If 'true' then we are running parallel autovacuum. Otherwise, we are
     * running parallel maintenance VACUUM.
     */
    is_autovacuum: bool,

    /*
     * Cost-based vacuum delay parameters shared between the autovacuum leader
     * and its parallel workers.
     */
    cost_params: PVSharedCostParams,
}

/* Status used during parallel index vacuum or cleanup */
type PVIndVacStatus = c_uint;
const PARALLEL_INDVAC_STATUS_INITIAL: PVIndVacStatus = 0;
const PARALLEL_INDVAC_STATUS_NEED_BULKDELETE: PVIndVacStatus = 1;
const PARALLEL_INDVAC_STATUS_NEED_CLEANUP: PVIndVacStatus = 2;
const PARALLEL_INDVAC_STATUS_COMPLETED: PVIndVacStatus = 3;

/*
 * Struct for index vacuum statistics of an index that is used for parallel vacuum.
 * This includes the status of parallel index vacuum as well as index statistics.
 */
#[repr(C)]
struct PVIndStats {
    /*
     * The following two fields are set by leader process before executing
     * parallel index vacuum or parallel index cleanup.  These fields are not
     * fixed for the entire VACUUM operation.  They are only fixed for an
     * individual parallel index vacuum and cleanup.
     *
     * parallel_workers_can_process is true if both leader and worker can
     * process the index, otherwise only leader can process it.
     */
    status: PVIndVacStatus,
    parallel_workers_can_process: bool,

    /*
     * Individual worker or leader stores the result of index vacuum or
     * cleanup.
     */
    istat_updated: bool, /* are the stats updated? */
    istat: IndexBulkDeleteResult,
}

/*
 * Struct for maintaining a parallel vacuum state. typedef appears in vacuum.h.
 */
#[repr(C)]
struct ParallelVacuumState {
    /* NULL for worker processes */
    pcxt: *mut ParallelContext,

    /* Parent Heap Relation */
    heaprel: Relation,

    /* Target indexes */
    indrels: *mut Relation,
    nindexes: c_int,

    /* Shared information among parallel vacuum workers */
    shared: *mut PVShared,

    /*
     * Shared index statistics among parallel vacuum workers. The array
     * element is allocated for every index, even those indexes where parallel
     * index vacuuming is unsafe or not worthwhile (e.g.,
     * will_parallel_vacuum[] is false).  During parallel vacuum,
     * IndexBulkDeleteResult of each index is kept in DSM and is copied into
     * local memory at the end of parallel vacuum.
     */
    indstats: *mut PVIndStats,

    /* Shared dead items space among parallel vacuum workers */
    dead_items: *mut TidStore,

    /* Points to buffer usage area in DSM */
    buffer_usage: *mut BufferUsage,

    /* Points to WAL usage area in DSM */
    wal_usage: *mut WalUsage,

    /*
     * False if the index is totally unsuitable target for all parallel
     * processing. For example, the index could be <
     * min_parallel_index_scan_size cutoff.
     */
    will_parallel_vacuum: *mut bool,

    /*
     * The number of indexes that support parallel index bulk-deletion and
     * parallel index cleanup respectively.
     */
    nindexes_parallel_bulkdel: c_int,
    nindexes_parallel_cleanup: c_int,
    nindexes_parallel_condcleanup: c_int,

    /* Buffer access strategy used by leader process */
    bstrategy: BufferAccessStrategy,

    /*
     * Error reporting state.  The error callback is set only for workers
     * processes during parallel index vacuum.
     */
    relnamespace: *mut c_char,
    relname: *mut c_char,
    indname: *mut c_char,
    status: PVIndVacStatus,
}

/* sizeof and offsetof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<PVSharedCostParams>() == 40);
    assert!(offset_of!(PVSharedCostParams, generation) == 0);
    assert!(offset_of!(PVSharedCostParams, mutex) == 4);
    assert!(offset_of!(PVSharedCostParams, cost_delay) == 8);
    assert!(offset_of!(PVSharedCostParams, cost_limit) == 16);
    assert!(offset_of!(PVSharedCostParams, cost_page_dirty) == 20);
    assert!(offset_of!(PVSharedCostParams, cost_page_hit) == 24);
    assert!(offset_of!(PVSharedCostParams, cost_page_miss) == 28);
    assert!(offset_of!(PVSharedCostParams, track_cost_delay_timing) == 32);

    assert!(size_of::<PVShared>() == 128);
    assert!(offset_of!(PVShared, relid) == 0);
    assert!(offset_of!(PVShared, elevel) == 4);
    assert!(offset_of!(PVShared, queryid) == 8);
    assert!(offset_of!(PVShared, reltuples) == 16);
    assert!(offset_of!(PVShared, estimated_count) == 24);
    assert!(offset_of!(PVShared, maintenance_work_mem_worker) == 28);
    assert!(offset_of!(PVShared, ring_nbuffers) == 32);
    assert!(offset_of!(PVShared, cost_balance) == 36);
    assert!(offset_of!(PVShared, active_nworkers) == 40);
    assert!(offset_of!(PVShared, idx) == 44);
    assert!(offset_of!(PVShared, dead_items_dsa_handle) == 48);
    assert!(offset_of!(PVShared, dead_items_handle) == 56);
    assert!(offset_of!(PVShared, dead_items_info) == 64);
    assert!(offset_of!(PVShared, is_autovacuum) == 80);
    assert!(offset_of!(PVShared, cost_params) == 88);

    assert!(size_of::<PVIndVacStatus>() == 4);

    assert!(size_of::<PVIndStats>() == 48);
    assert!(offset_of!(PVIndStats, status) == 0);
    assert!(offset_of!(PVIndStats, parallel_workers_can_process) == 4);
    assert!(offset_of!(PVIndStats, istat_updated) == 5);
    assert!(offset_of!(PVIndStats, istat) == 8);

    assert!(size_of::<ParallelVacuumState>() == 136);
    assert!(offset_of!(ParallelVacuumState, pcxt) == 0);
    assert!(offset_of!(ParallelVacuumState, heaprel) == 8);
    assert!(offset_of!(ParallelVacuumState, indrels) == 16);
    assert!(offset_of!(ParallelVacuumState, nindexes) == 24);
    assert!(offset_of!(ParallelVacuumState, shared) == 32);
    assert!(offset_of!(ParallelVacuumState, indstats) == 40);
    assert!(offset_of!(ParallelVacuumState, dead_items) == 48);
    assert!(offset_of!(ParallelVacuumState, buffer_usage) == 56);
    assert!(offset_of!(ParallelVacuumState, wal_usage) == 64);
    assert!(offset_of!(ParallelVacuumState, will_parallel_vacuum) == 72);
    assert!(offset_of!(ParallelVacuumState, nindexes_parallel_bulkdel) == 80);
    assert!(offset_of!(ParallelVacuumState, nindexes_parallel_cleanup) == 84);
    assert!(offset_of!(ParallelVacuumState, nindexes_parallel_condcleanup) == 88);
    assert!(offset_of!(ParallelVacuumState, bstrategy) == 96);
    assert!(offset_of!(ParallelVacuumState, relnamespace) == 104);
    assert!(offset_of!(ParallelVacuumState, relname) == 112);
    assert!(offset_of!(ParallelVacuumState, indname) == 120);
    assert!(offset_of!(ParallelVacuumState, status) == 128);
};

static mut pv_shared_cost_params: *mut PVSharedCostParams = null_mut();

/*
 * Worker-local copy of the last cost-parameter generation this worker has
 * applied.  Initialized to 0; since the leader initializes the shared
 * generation counter to 1, the first call to
 * parallel_vacuum_update_shared_delay_params() will always detect a
 * mismatch and read the initial parameters from shared memory.
 */
static mut shared_params_generation_local: uint32 = 0;

/*
 * Try to enter parallel mode and create a parallel context.  Then initialize
 * shared memory state.
 *
 * On success, return parallel vacuum state.  Otherwise return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_init(
    rel: Relation,
    indrels: *mut Relation,
    nindexes: c_int,
    nrequested_workers: c_int,
    vac_work_mem: c_int,
    elevel: c_int,
    bstrategy: BufferAccessStrategy,
) -> *mut pg_sys::ParallelVacuumState {
    let pvs: *mut ParallelVacuumState;
    let pcxt: *mut ParallelContext;
    let shared: *mut PVShared;
    let dead_items: *mut TidStore;
    let indstats: *mut PVIndStats;
    let buffer_usage: *mut BufferUsage;
    let wal_usage: *mut WalUsage;
    let will_parallel_vacuum: *mut bool;
    let est_indstats_len: Size;
    let est_shared_len: Size;
    let mut nindexes_mwm: c_int = 0;
    let parallel_workers: c_int;
    let querylen: c_int;

    /*
     * A parallel vacuum must be requested and there must be indexes on the
     * relation
     */
    Assert!(nrequested_workers >= 0);
    Assert!(nindexes > 0);

    /*
     * Compute the number of parallel vacuum workers to launch
     */
    will_parallel_vacuum = palloc0_array::<bool>(nindexes as Size);
    parallel_workers = parallel_vacuum_compute_workers(
        indrels,
        nindexes,
        nrequested_workers,
        will_parallel_vacuum,
    );
    if parallel_workers <= 0 {
        /* Can't perform vacuum in parallel -- return NULL */
        pfree(will_parallel_vacuum as *mut c_void);
        return null_mut();
    }

    pvs = palloc0_object::<ParallelVacuumState>();
    (*pvs).indrels = indrels;
    (*pvs).nindexes = nindexes;
    (*pvs).will_parallel_vacuum = will_parallel_vacuum;
    (*pvs).bstrategy = bstrategy;
    (*pvs).heaprel = rel;

    EnterParallelMode();
    pcxt = CreateParallelContext(
        c"postgres".as_ptr(),
        c"parallel_vacuum_main".as_ptr(),
        parallel_workers,
    );
    Assert!((*pcxt).nworkers > 0);
    (*pvs).pcxt = pcxt;

    /* Estimate size for index vacuum stats -- PARALLEL_VACUUM_KEY_INDEX_STATS */
    est_indstats_len = mul_size(size_of::<PVIndStats>(), nindexes as Size);
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, est_indstats_len);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /* Estimate size for shared information -- PARALLEL_VACUUM_KEY_SHARED */
    est_shared_len = size_of::<PVShared>();
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, est_shared_len);
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /*
     * Estimate space for BufferUsage and WalUsage --
     * PARALLEL_VACUUM_KEY_BUFFER_USAGE and PARALLEL_VACUUM_KEY_WAL_USAGE.
     *
     * If there are no extensions loaded that care, we could skip this.  We
     * have no way of knowing whether anyone's looking at pgBufferUsage or
     * pgWalUsage, so do it unconditionally.
     */
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        mul_size(size_of::<BufferUsage>(), (*pcxt).nworkers as Size),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
    shm_toc_estimate_chunk(
        &raw mut (*pcxt).estimator,
        mul_size(size_of::<WalUsage>(), (*pcxt).nworkers as Size),
    );
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /* Finally, estimate PARALLEL_VACUUM_KEY_QUERY_TEXT space */
    if !debug_query_string.is_null() {
        querylen = strlen(debug_query_string) as c_int;
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, querylen.wrapping_add(1) as Size);
        shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
    } else {
        querylen = 0; /* keep compiler quiet */
    }

    InitializeParallelDSM(pcxt);

    /* Prepare index vacuum stats */
    indstats = shm_toc_allocate((*pcxt).toc, est_indstats_len) as *mut PVIndStats;
    MemSet(indstats, 0, est_indstats_len);
    let mut i: c_int = 0;
    while i < nindexes {
        let indrel: Relation = *indrels.add(i as usize);
        let vacoptions: uint8 = (*(*indrel).rd_indam).amparallelvacuumoptions;

        /*
         * Cleanup option should be either disabled, always performing in
         * parallel or conditionally performing in parallel.
         */
        Assert!(
            ((vacoptions as c_int & VACUUM_OPTION_PARALLEL_CLEANUP) == 0)
                || ((vacoptions as c_int & VACUUM_OPTION_PARALLEL_COND_CLEANUP) == 0)
        );
        Assert!(vacoptions as c_int <= VACUUM_OPTION_MAX_VALID_VALUE);

        if !*will_parallel_vacuum.add(i as usize) {
            i += 1;
            continue;
        }

        if (*(*indrel).rd_indam).amusemaintenanceworkmem {
            nindexes_mwm += 1;
        }

        /*
         * Remember the number of indexes that support parallel operation for
         * each phase.
         */
        if (vacoptions as c_int & VACUUM_OPTION_PARALLEL_BULKDEL) != 0 {
            (*pvs).nindexes_parallel_bulkdel += 1;
        }
        if (vacoptions as c_int & VACUUM_OPTION_PARALLEL_CLEANUP) != 0 {
            (*pvs).nindexes_parallel_cleanup += 1;
        }
        if (vacoptions as c_int & VACUUM_OPTION_PARALLEL_COND_CLEANUP) != 0 {
            (*pvs).nindexes_parallel_condcleanup += 1;
        }
        i += 1;
    }
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_VACUUM_KEY_INDEX_STATS as uint64,
        indstats as *mut c_void,
    );
    (*pvs).indstats = indstats;

    /* Prepare shared information */
    shared = shm_toc_allocate((*pcxt).toc, est_shared_len) as *mut PVShared;
    MemSet(shared, 0, est_shared_len);
    (*shared).relid = RelationGetRelid(rel);
    (*shared).elevel = elevel;
    (*shared).queryid = pgstat_get_my_query_id();
    /* the divisor is positive: both operands of Min are */
    (*shared).maintenance_work_mem_worker = if nindexes_mwm > 0 {
        vac_work_mem / Min(parallel_workers, nindexes_mwm)
    } else {
        vac_work_mem
    };

    (*shared).dead_items_info.max_bytes = (vac_work_mem as usize).wrapping_mul(1024);

    /* Prepare DSA space for dead items */
    dead_items = TidStoreCreateShared(
        (*shared).dead_items_info.max_bytes,
        LWTRANCHE_PARALLEL_VACUUM_DSA as c_int,
    );
    (*pvs).dead_items = dead_items;
    (*shared).dead_items_handle = TidStoreGetHandle(dead_items);
    (*shared).dead_items_dsa_handle = dsa_get_handle(TidStoreGetDSA(dead_items));

    /* Use the same buffer size for all workers */
    (*shared).ring_nbuffers = GetAccessStrategyBufferCount(bstrategy);

    pg_atomic_init_u32(&raw mut (*shared).cost_balance, 0);
    pg_atomic_init_u32(&raw mut (*shared).active_nworkers, 0);
    pg_atomic_init_u32(&raw mut (*shared).idx, 0);

    (*shared).is_autovacuum = AmAutoVacuumWorkerProcess();

    /*
     * Initialize shared cost-based vacuum delay parameters if it's for
     * autovacuum and the parallel context has workers. Note that the parallel
     * context falls back to the leader's private memory with no workers and
     * no segment when the maximum number of DSM segments has been reached.
     * There are then no workers to propagate the parameters to, and no
     * segment to register the detach callback on.
     */
    if (*shared).is_autovacuum && (*pcxt).nworkers > 0 {
        parallel_vacuum_set_cost_parameters(&raw mut (*shared).cost_params);
        pg_atomic_init_u32(&raw mut (*shared).cost_params.generation, 1);
        SpinLockInit(&raw mut (*shared).cost_params.mutex);

        pv_shared_cost_params = &raw mut (*shared).cost_params;
        on_dsm_detach((*pcxt).seg, Some(parallel_vacuum_dsm_detach), 0 as Datum);
    }

    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_VACUUM_KEY_SHARED as uint64,
        shared as *mut c_void,
    );
    (*pvs).shared = shared;

    /*
     * Allocate space for each worker's BufferUsage and WalUsage; no need to
     * initialize
     */
    buffer_usage = shm_toc_allocate(
        (*pcxt).toc,
        mul_size(size_of::<BufferUsage>(), (*pcxt).nworkers as Size),
    ) as *mut BufferUsage;
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_VACUUM_KEY_BUFFER_USAGE as uint64,
        buffer_usage as *mut c_void,
    );
    (*pvs).buffer_usage = buffer_usage;
    wal_usage = shm_toc_allocate(
        (*pcxt).toc,
        mul_size(size_of::<WalUsage>(), (*pcxt).nworkers as Size),
    ) as *mut WalUsage;
    shm_toc_insert(
        (*pcxt).toc,
        PARALLEL_VACUUM_KEY_WAL_USAGE as uint64,
        wal_usage as *mut c_void,
    );
    (*pvs).wal_usage = wal_usage;

    /* Store query string for workers */
    if !debug_query_string.is_null() {
        let sharedquery: *mut c_char;

        sharedquery =
            shm_toc_allocate((*pcxt).toc, querylen.wrapping_add(1) as Size) as *mut c_char;
        memcpy(
            sharedquery as *mut c_void,
            debug_query_string as *const c_void,
            querylen.wrapping_add(1) as usize,
        );
        *sharedquery.offset(querylen as isize) = 0;
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_VACUUM_KEY_QUERY_TEXT as uint64,
            sharedquery as *mut c_void,
        );
    }

    /* Success -- return parallel vacuum state */
    pvs as *mut pg_sys::ParallelVacuumState
}

/*
 * Destroy the parallel context, and end parallel mode.
 *
 * Since writes are not allowed during parallel mode, copy the
 * updated index statistics from DSM into local memory and then later use that
 * to update the index statistics.  One might think that we can exit from
 * parallel mode, update the index statistics and then destroy parallel
 * context, but that won't be safe (see ExitParallelMode).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_end(
    pvs: *mut pg_sys::ParallelVacuumState,
    istats: *mut *mut IndexBulkDeleteResult,
) {
    let pvs = pvs as *mut ParallelVacuumState;

    Assert!(!IsParallelWorker());

    /* Copy the updated statistics */
    let mut i: c_int = 0;
    while i < (*pvs).nindexes {
        let indstats: *mut PVIndStats = (*pvs).indstats.add(i as usize);

        if (*indstats).istat_updated {
            *istats.add(i as usize) = palloc0_object::<IndexBulkDeleteResult>();
            memcpy(
                *istats.add(i as usize) as *mut c_void,
                &raw const (*indstats).istat as *const c_void,
                size_of::<IndexBulkDeleteResult>(),
            );
        } else {
            *istats.add(i as usize) = null_mut();
        }
        i += 1;
    }

    TidStoreDestroy((*pvs).dead_items);

    DestroyParallelContext((*pvs).pcxt);
    ExitParallelMode();

    if AmAutoVacuumWorkerProcess() {
        pv_shared_cost_params = null_mut();
    }

    pfree((*pvs).will_parallel_vacuum as *mut c_void);
    pfree(pvs as *mut c_void);
}

/*
 * DSM detach callback. This is invoked when an autovacuum worker detaches
 * from the DSM segment holding PVShared. It ensures to reset the local pointer
 * to the shared state even if parallel vacuum raises an error and doesn't
 * call parallel_vacuum_end().
 */
#[allow(unused_variables)]
unsafe extern "C" fn parallel_vacuum_dsm_detach(seg: *mut dsm_segment, arg: Datum) {
    Assert!(AmAutoVacuumWorkerProcess());
    pv_shared_cost_params = null_mut();
}

/*
 * Returns the dead items space and dead items information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_get_dead_items(
    pvs: *mut pg_sys::ParallelVacuumState,
    dead_items_info_p: *mut *mut VacDeadItemsInfo,
) -> *mut TidStore {
    let pvs = pvs as *mut ParallelVacuumState;

    *dead_items_info_p = &raw mut (*(*pvs).shared).dead_items_info;
    (*pvs).dead_items
}

/* Forget all items in dead_items */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_reset_dead_items(pvs: *mut pg_sys::ParallelVacuumState) {
    let pvs = pvs as *mut ParallelVacuumState;
    let dead_items_info: *mut VacDeadItemsInfo = &raw mut (*(*pvs).shared).dead_items_info;

    /*
     * Free the current tidstore and return allocated DSA segments to the
     * operating system. Then we recreate the tidstore with the same max_bytes
     * limitation we just used.
     */
    TidStoreDestroy((*pvs).dead_items);
    (*pvs).dead_items = TidStoreCreateShared(
        (*dead_items_info).max_bytes,
        LWTRANCHE_PARALLEL_VACUUM_DSA as c_int,
    );

    /* Update the DSA pointer for dead_items to the new one */
    (*(*pvs).shared).dead_items_dsa_handle = dsa_get_handle(TidStoreGetDSA((*pvs).dead_items));
    (*(*pvs).shared).dead_items_handle = TidStoreGetHandle((*pvs).dead_items);

    /* Reset the counter */
    (*dead_items_info).num_items = 0;
}

/*
 * Do parallel index bulk-deletion with parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_bulkdel_all_indexes(
    pvs: *mut pg_sys::ParallelVacuumState,
    num_table_tuples: f64,
    num_index_scans: c_int,
    wstats: *mut PVWorkerStats,
) {
    let pvs = pvs as *mut ParallelVacuumState;

    Assert!(!IsParallelWorker());

    /*
     * We can only provide an approximate value of num_heap_tuples, at least
     * for now.
     */
    (*(*pvs).shared).reltuples = num_table_tuples;
    (*(*pvs).shared).estimated_count = true;

    parallel_vacuum_process_all_indexes(pvs, num_index_scans, true, wstats);
}

/*
 * Do parallel index cleanup with parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_cleanup_all_indexes(
    pvs: *mut pg_sys::ParallelVacuumState,
    num_table_tuples: f64,
    num_index_scans: c_int,
    estimated_count: bool,
    wstats: *mut PVWorkerStats,
) {
    let pvs = pvs as *mut ParallelVacuumState;

    Assert!(!IsParallelWorker());

    /*
     * We can provide a better estimate of total number of surviving tuples
     * (we assume indexes are more interested in that than in the number of
     * nominally live tuples).
     */
    (*(*pvs).shared).reltuples = num_table_tuples;
    (*(*pvs).shared).estimated_count = estimated_count;

    parallel_vacuum_process_all_indexes(pvs, num_index_scans, false, wstats);
}

/*
 * Fill in the given structure with cost-based vacuum delay parameter values.
 */
#[inline]
unsafe fn parallel_vacuum_set_cost_parameters(params: *mut PVSharedCostParams) {
    (*params).cost_delay = vacuum_cost_delay;
    (*params).cost_limit = vacuum_cost_limit;
    (*params).cost_page_dirty = VacuumCostPageDirty;
    (*params).cost_page_hit = VacuumCostPageHit;
    (*params).cost_page_miss = VacuumCostPageMiss;
    (*params).track_cost_delay_timing = track_cost_delay_timing;
}

/*
 * Updates the cost-based vacuum delay parameters for parallel autovacuum
 * workers.
 *
 * For non-autovacuum parallel workers, this function will have no effect.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_update_shared_delay_params() {
    pg_func!(parallel_vacuum_update_shared_delay_params);
    let params_generation: uint32;

    Assert!(IsParallelWorker());

    /* Quick return if the worker is not running for the autovacuum */
    if pv_shared_cost_params.is_null() {
        return;
    }

    params_generation = pg_atomic_read_u32(&raw mut (*pv_shared_cost_params).generation);
    Assert!(shared_params_generation_local <= params_generation);

    /* Return if parameters had not changed in the leader */
    if params_generation == shared_params_generation_local {
        return;
    }

    SpinLockAcquire(&raw mut (*pv_shared_cost_params).mutex);
    VacuumCostDelay = (*pv_shared_cost_params).cost_delay;
    VacuumCostLimit = (*pv_shared_cost_params).cost_limit;
    VacuumCostPageDirty = (*pv_shared_cost_params).cost_page_dirty;
    VacuumCostPageHit = (*pv_shared_cost_params).cost_page_hit;
    VacuumCostPageMiss = (*pv_shared_cost_params).cost_page_miss;
    track_cost_delay_timing = (*pv_shared_cost_params).track_cost_delay_timing;
    SpinLockRelease(&raw mut (*pv_shared_cost_params).mutex);

    VacuumUpdateCosts();

    shared_params_generation_local = params_generation;

    elog!(
        DEBUG2,
        "parallel autovacuum worker updated cost params: cost_limit=%d, cost_delay=%g, cost_page_miss=%d, cost_page_dirty=%d, cost_page_hit=%d, track_cost_delay_timing=%s",
        vacuum_cost_limit,
        vacuum_cost_delay,
        VacuumCostPageMiss,
        VacuumCostPageDirty,
        VacuumCostPageHit,
        if track_cost_delay_timing {
            c"yes".as_ptr()
        } else {
            c"no".as_ptr()
        }
    );
}

/*
 * Store the cost-based vacuum delay parameters in the shared memory so that
 * parallel vacuum workers can consume them (see
 * parallel_vacuum_update_shared_delay_params()).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_propagate_shared_delay_params() {
    Assert!(AmAutoVacuumWorkerProcess());

    /*
     * Quick return if the leader process is not sharing the delay parameters.
     */
    if pv_shared_cost_params.is_null() {
        return;
    }

    /*
     * Check if any delay parameters have changed. We can read them without
     * locks as only the leader can modify them.
     */
    if vacuum_cost_delay == (*pv_shared_cost_params).cost_delay
        && vacuum_cost_limit == (*pv_shared_cost_params).cost_limit
        && VacuumCostPageDirty == (*pv_shared_cost_params).cost_page_dirty
        && VacuumCostPageHit == (*pv_shared_cost_params).cost_page_hit
        && VacuumCostPageMiss == (*pv_shared_cost_params).cost_page_miss
        && track_cost_delay_timing == (*pv_shared_cost_params).track_cost_delay_timing
    {
        return;
    }

    /* Update the shared delay parameters */
    SpinLockAcquire(&raw mut (*pv_shared_cost_params).mutex);
    parallel_vacuum_set_cost_parameters(pv_shared_cost_params);
    SpinLockRelease(&raw mut (*pv_shared_cost_params).mutex);

    /*
     * Increment the generation of the parameters, i.e. let parallel workers
     * know that they should re-read shared cost params.
     */
    pg_atomic_fetch_add_u32(&raw mut (*pv_shared_cost_params).generation, 1);
}

/*
 * Reload the configuration file if requested, and refresh the cost-based
 * delay parameters of an autovacuum worker running a parallel vacuum
 * (leader), propagating any change to its parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parallel_vacuum_refresh_cost_params() {
    Assert!(AmAutoVacuumWorkerProcess());

    /*
     * Quick return if the leader is not sharing the delay parameters with
     * parallel workers.
     */
    if pv_shared_cost_params.is_null() {
        return;
    }

    if read_volatile(&raw const ConfigReloadPending) != 0 {
        write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
        ProcessConfigFile(PGC_SIGHUP);

        /* This re-divides the cost limit too */
        VacuumUpdateCosts();
    } else {
        /* The number of workers sharing the cost limit may have changed */
        AutoVacuumUpdateCostLimit();
    }

    parallel_vacuum_propagate_shared_delay_params();
}

/*
 * Compute the number of parallel worker processes to request.  Both index
 * vacuum and index cleanup can be executed with parallel workers.
 * The index is eligible for parallel vacuum iff its size is greater than
 * min_parallel_index_scan_size as invoking workers for very small indexes
 * can hurt performance.
 *
 * nrequested is the number of parallel workers that user requested.  If
 * nrequested is 0, we compute the parallel degree based on nindexes, that is
 * the number of indexes that support parallel vacuum.  This function also
 * sets will_parallel_vacuum to remember indexes that participate in parallel
 * vacuum.
 */
unsafe fn parallel_vacuum_compute_workers(
    indrels: *mut Relation,
    nindexes: c_int,
    nrequested: c_int,
    will_parallel_vacuum: *mut bool,
) -> c_int {
    let mut nindexes_parallel: c_int;
    let mut nindexes_parallel_bulkdel: c_int = 0;
    let mut nindexes_parallel_cleanup: c_int = 0;
    let mut parallel_workers: c_int;
    let max_workers: c_int;

    max_workers = if AmAutoVacuumWorkerProcess() {
        autovacuum_max_parallel_workers
    } else {
        max_parallel_maintenance_workers
    };

    /*
     * We don't allow performing parallel operation in standalone backend or
     * when parallelism is disabled.
     */
    if !IsUnderPostmaster || max_workers == 0 {
        return 0;
    }

    /*
     * Compute the number of indexes that can participate in parallel vacuum.
     */
    let mut i: c_int = 0;
    while i < nindexes {
        let indrel: Relation = *indrels.add(i as usize);
        let vacoptions: uint8 = (*(*indrel).rd_indam).amparallelvacuumoptions;

        /* Skip index that is not a suitable target for parallel index vacuum */
        if vacoptions as c_int == VACUUM_OPTION_NO_PARALLEL
            || RelationGetNumberOfBlocks(indrel) < min_parallel_index_scan_size as BlockNumber
        {
            i += 1;
            continue;
        }

        *will_parallel_vacuum.add(i as usize) = true;

        if (vacoptions as c_int & VACUUM_OPTION_PARALLEL_BULKDEL) != 0 {
            nindexes_parallel_bulkdel += 1;
        }
        if ((vacoptions as c_int & VACUUM_OPTION_PARALLEL_CLEANUP) != 0)
            || ((vacoptions as c_int & VACUUM_OPTION_PARALLEL_COND_CLEANUP) != 0)
        {
            nindexes_parallel_cleanup += 1;
        }
        i += 1;
    }

    nindexes_parallel = Max(nindexes_parallel_bulkdel, nindexes_parallel_cleanup);

    /* The leader process takes one index */
    nindexes_parallel -= 1;

    /* No index supports parallel vacuum */
    if nindexes_parallel <= 0 {
        return 0;
    }

    /* Compute the parallel degree */
    parallel_workers = if nrequested > 0 {
        Min(nrequested, nindexes_parallel)
    } else {
        nindexes_parallel
    };

    /* Cap by GUC variable */
    parallel_workers = Min(parallel_workers, max_workers);

    parallel_workers
}

/*
 * Perform index vacuum or index cleanup with parallel workers.  This function
 * must be used by the parallel vacuum leader process.
 *
 * If wstats is not NULL, the parallel worker statistics are updated.
 */
unsafe fn parallel_vacuum_process_all_indexes(
    pvs: *mut ParallelVacuumState,
    num_index_scans: c_int,
    vacuum: bool,
    wstats: *mut PVWorkerStats,
) {
    pg_func!(parallel_vacuum_process_all_indexes);
    let mut nworkers: c_int;
    let new_status: PVIndVacStatus;

    Assert!(!IsParallelWorker());

    if vacuum {
        new_status = PARALLEL_INDVAC_STATUS_NEED_BULKDELETE;

        /* Determine the number of parallel workers to launch */
        nworkers = (*pvs).nindexes_parallel_bulkdel;
    } else {
        new_status = PARALLEL_INDVAC_STATUS_NEED_CLEANUP;

        /* Determine the number of parallel workers to launch */
        nworkers = (*pvs).nindexes_parallel_cleanup;

        /* Add conditionally parallel-aware indexes if in the first time call */
        if num_index_scans == 0 {
            nworkers += (*pvs).nindexes_parallel_condcleanup;
        }
    }

    /* The leader process will participate */
    nworkers -= 1;

    /*
     * It is possible that parallel context is initialized with fewer workers
     * than the number of indexes that need a separate worker in the current
     * phase, so we need to consider it.  See
     * parallel_vacuum_compute_workers().
     */
    nworkers = Min(nworkers, (*(*pvs).pcxt).nworkers);

    /* Update the statistics, if we asked to */
    if !wstats.is_null() && nworkers > 0 {
        (*wstats).nplanned = (*wstats).nplanned.wrapping_add(nworkers);
    }

    /*
     * Set index vacuum status and mark whether parallel vacuum worker can
     * process it.
     */
    let mut i: c_int = 0;
    while i < (*pvs).nindexes {
        let indstats: *mut PVIndStats = (*pvs).indstats.add(i as usize);

        Assert!((*indstats).status == PARALLEL_INDVAC_STATUS_INITIAL);
        (*indstats).status = new_status;
        (*indstats).parallel_workers_can_process = *(*pvs).will_parallel_vacuum.add(i as usize)
            && parallel_vacuum_index_is_parallel_safe(
                *(*pvs).indrels.add(i as usize),
                num_index_scans,
                vacuum,
            );
        i += 1;
    }

    /* Reset the parallel index processing and progress counters */
    pg_atomic_write_u32(&raw mut (*(*pvs).shared).idx, 0);

    /* Setup the shared cost-based vacuum delay and launch workers */
    if nworkers > 0 {
        /* Reinitialize parallel context to relaunch parallel workers */
        if num_index_scans > 0 {
            ReinitializeParallelDSM((*pvs).pcxt);
        }

        /*
         * Set up shared cost balance and the number of active workers for
         * vacuum delay.  We need to do this before launching workers as
         * otherwise, they might not see the updated values for these
         * parameters.
         */
        pg_atomic_write_u32(
            &raw mut (*(*pvs).shared).cost_balance,
            VacuumCostBalance as uint32,
        );
        pg_atomic_write_u32(&raw mut (*(*pvs).shared).active_nworkers, 0);

        /*
         * The number of workers can vary between bulkdelete and cleanup
         * phase.
         */
        ReinitializeParallelWorkers((*pvs).pcxt, nworkers);

        LaunchParallelWorkers((*pvs).pcxt);

        if (*(*pvs).pcxt).nworkers_launched > 0 {
            /*
             * Reset the local cost values for leader backend as we have
             * already accumulated the remaining balance of heap.
             */
            VacuumCostBalance = 0;
            VacuumCostBalanceLocal = 0;

            /* Enable shared cost balance for leader backend */
            VacuumSharedCostBalance = &raw mut (*(*pvs).shared).cost_balance;
            VacuumActiveNWorkers = &raw mut (*(*pvs).shared).active_nworkers;

            /* Update the statistics, if we asked to */
            if !wstats.is_null() {
                (*wstats).nlaunched = (*wstats)
                    .nlaunched
                    .wrapping_add((*(*pvs).pcxt).nworkers_launched);
            }
        }

        /*
         * errmsg(ngettext(...)): a computed format, so errmsg() is called
         * directly.  Both formats take two %d: the launched and planned
         * worker counts.
         */
        if vacuum {
            ereport!(
                (*(*pvs).shared).elevel,
                errmsg(
                    ngettext(
                        c"launched %d parallel vacuum worker for index vacuuming (planned: %d)"
                            .as_ptr(),
                        c"launched %d parallel vacuum workers for index vacuuming (planned: %d)"
                            .as_ptr(),
                        (*(*pvs).pcxt).nworkers_launched as c_ulong,
                    ),
                    (*(*pvs).pcxt).nworkers_launched,
                    nworkers,
                )
            );
        } else {
            ereport!(
                (*(*pvs).shared).elevel,
                errmsg(
                    ngettext(
                        c"launched %d parallel vacuum worker for index cleanup (planned: %d)"
                            .as_ptr(),
                        c"launched %d parallel vacuum workers for index cleanup (planned: %d)"
                            .as_ptr(),
                        (*(*pvs).pcxt).nworkers_launched as c_ulong,
                    ),
                    (*(*pvs).pcxt).nworkers_launched,
                    nworkers,
                )
            );
        }
    }

    /* Vacuum the indexes that can be processed by only leader process */
    parallel_vacuum_process_unsafe_indexes(pvs);

    /*
     * Join as a parallel worker.  The leader vacuums alone processes all
     * parallel-safe indexes in the case where no workers are launched.
     */
    parallel_vacuum_process_safe_indexes(pvs);

    /*
     * Next, accumulate buffer and WAL usage.  (This must wait for the workers
     * to finish, or we might get incomplete data.)
     */
    if nworkers > 0 {
        /* Wait for all vacuum workers to finish */
        WaitForParallelWorkersToFinish((*pvs).pcxt);

        let mut i: c_int = 0;
        while i < (*(*pvs).pcxt).nworkers_launched {
            InstrAccumParallelQuery(
                (*pvs).buffer_usage.add(i as usize),
                (*pvs).wal_usage.add(i as usize),
            );
            i += 1;
        }
    }

    /*
     * Reset all index status back to initial (while checking that we have
     * vacuumed all indexes).
     */
    let mut i: c_int = 0;
    while i < (*pvs).nindexes {
        let indstats: *mut PVIndStats = (*pvs).indstats.add(i as usize);

        if (*indstats).status != PARALLEL_INDVAC_STATUS_COMPLETED {
            elog!(
                ERROR,
                "parallel index vacuum on index \"%s\" is not completed",
                RelationGetRelationName(*(*pvs).indrels.add(i as usize))
            );
        }

        (*indstats).status = PARALLEL_INDVAC_STATUS_INITIAL;
        i += 1;
    }

    /*
     * Carry the shared balance value to heap scan and disable shared costing
     */
    if !VacuumSharedCostBalance.is_null() {
        VacuumCostBalance = pg_atomic_read_u32(VacuumSharedCostBalance) as c_int;
        VacuumSharedCostBalance = null_mut();
        VacuumActiveNWorkers = null_mut();
    }
}

/*
 * Index vacuum/cleanup routine used by the leader process and parallel
 * vacuum worker processes to vacuum the indexes in parallel.
 */
unsafe fn parallel_vacuum_process_safe_indexes(pvs: *mut ParallelVacuumState) {
    /*
     * Increment the active worker count if we are able to launch any worker.
     */
    if !VacuumActiveNWorkers.is_null() {
        pg_atomic_add_fetch_u32(VacuumActiveNWorkers, 1);
    }

    /* Loop until all indexes are vacuumed */
    loop {
        let idx: c_int;
        let indstats: *mut PVIndStats;

        /* Get an index number to process */
        idx = pg_atomic_fetch_add_u32(&raw mut (*(*pvs).shared).idx, 1) as c_int;

        /* Done for all indexes? */
        if idx >= (*pvs).nindexes {
            break;
        }

        indstats = (*pvs).indstats.offset(idx as isize);

        /*
         * Skip vacuuming index that is unsafe for workers or has an
         * unsuitable target for parallel index vacuum (this is vacuumed in
         * parallel_vacuum_process_unsafe_indexes() by the leader).
         */
        if !(*indstats).parallel_workers_can_process {
            continue;
        }

        /* Do vacuum or cleanup of the index */
        parallel_vacuum_process_one_index(pvs, *(*pvs).indrels.offset(idx as isize), indstats);
    }

    /*
     * We have completed the index vacuum so decrement the active worker
     * count.
     */
    if !VacuumActiveNWorkers.is_null() {
        pg_atomic_sub_fetch_u32(VacuumActiveNWorkers, 1);
    }
}

/*
 * Perform parallel vacuuming of indexes in leader process.
 *
 * Handles index vacuuming (or index cleanup) for indexes that are not
 * parallel safe.  It's possible that this will vary for a given index, based
 * on details like whether we're performing index cleanup right now.
 *
 * Also performs vacuuming of smaller indexes that fell under the size cutoff
 * enforced by parallel_vacuum_compute_workers().
 */
unsafe fn parallel_vacuum_process_unsafe_indexes(pvs: *mut ParallelVacuumState) {
    Assert!(!IsParallelWorker());

    /*
     * Increment the active worker count if we are able to launch any worker.
     */
    if !VacuumActiveNWorkers.is_null() {
        pg_atomic_add_fetch_u32(VacuumActiveNWorkers, 1);
    }

    let mut i: c_int = 0;
    while i < (*pvs).nindexes {
        let indstats: *mut PVIndStats = (*pvs).indstats.add(i as usize);

        /* Skip, indexes that are safe for workers */
        if (*indstats).parallel_workers_can_process {
            i += 1;
            continue;
        }

        /* Do vacuum or cleanup of the index */
        parallel_vacuum_process_one_index(pvs, *(*pvs).indrels.add(i as usize), indstats);
        i += 1;
    }

    /*
     * We have completed the index vacuum so decrement the active worker
     * count.
     */
    if !VacuumActiveNWorkers.is_null() {
        pg_atomic_sub_fetch_u32(VacuumActiveNWorkers, 1);
    }
}

/*
 * Vacuum or cleanup index either by leader process or by one of the worker
 * process.  After vacuuming the index this function copies the index
 * statistics returned from ambulkdelete and amvacuumcleanup to the DSM
 * segment.
 */
unsafe fn parallel_vacuum_process_one_index(
    pvs: *mut ParallelVacuumState,
    indrel: Relation,
    indstats: *mut PVIndStats,
) {
    pg_func!(parallel_vacuum_process_one_index);
    let mut istat: *mut IndexBulkDeleteResult = null_mut();
    let istat_res: *mut IndexBulkDeleteResult;
    let mut ivinfo = MaybeUninit::<IndexVacuumInfo>::uninit();
    let ivinfo = ivinfo.as_mut_ptr();

    /*
     * Update the pointer to the corresponding bulk-deletion result if someone
     * has already updated it
     */
    if (*indstats).istat_updated {
        istat = &raw mut (*indstats).istat;
    }

    (*ivinfo).index = indrel;
    (*ivinfo).heaprel = (*pvs).heaprel;
    (*ivinfo).analyze_only = false;
    (*ivinfo).is_autovacuum = (*(*pvs).shared).is_autovacuum;
    (*ivinfo).report_progress = false;
    (*ivinfo).message_level = DEBUG2;
    (*ivinfo).estimated_count = (*(*pvs).shared).estimated_count;
    (*ivinfo).num_heap_tuples = (*(*pvs).shared).reltuples;
    (*ivinfo).strategy = (*pvs).bstrategy;

    /* Update error traceback information */
    (*pvs).indname = pstrdup(RelationGetRelationName(indrel));
    (*pvs).status = (*indstats).status;

    match (*indstats).status {
        PARALLEL_INDVAC_STATUS_NEED_BULKDELETE => {
            istat_res = vac_bulkdel_one_index(
                ivinfo,
                istat,
                (*pvs).dead_items,
                &raw mut (*(*pvs).shared).dead_items_info,
            );
        }
        PARALLEL_INDVAC_STATUS_NEED_CLEANUP => {
            istat_res = vac_cleanup_one_index(ivinfo, istat);
        }
        _ => {
            /* the enum's value is passed as the int %d reads */
            elog!(
                ERROR,
                "unexpected parallel vacuum index status %d for index \"%s\"",
                (*indstats).status as c_int,
                RelationGetRelationName(indrel)
            );
        }
    }

    /*
     * Copy the index bulk-deletion result returned from ambulkdelete and
     * amvacuumcleanup to the DSM segment if it's the first cycle because they
     * allocate locally and it's possible that an index will be vacuumed by a
     * different vacuum process the next cycle.  Copying the result normally
     * happens only the first time an index is vacuumed.  For any additional
     * vacuum pass, we directly point to the result on the DSM segment and
     * pass it to vacuum index APIs so that workers can update it directly.
     *
     * Since all vacuum workers write the bulk-deletion result at different
     * slots we can write them without locking.
     */
    if !(*indstats).istat_updated && !istat_res.is_null() {
        memcpy(
            &raw mut (*indstats).istat as *mut c_void,
            istat_res as *const c_void,
            size_of::<IndexBulkDeleteResult>(),
        );
        (*indstats).istat_updated = true;

        /* Free the locally-allocated bulk-deletion result */
        pfree(istat_res as *mut c_void);
    }

    /*
     * Update the status to completed. No need to lock here since each worker
     * touches different indexes.
     */
    (*indstats).status = PARALLEL_INDVAC_STATUS_COMPLETED;

    /* Reset error traceback information */
    (*pvs).status = PARALLEL_INDVAC_STATUS_COMPLETED;
    pfree((*pvs).indname as *mut c_void);
    (*pvs).indname = null_mut();

    /*
     * Call the parallel variant of pgstat_progress_incr_param so workers can
     * report progress of index vacuum to the leader.
     */
    pgstat_progress_parallel_incr_param(PROGRESS_VACUUM_INDEXES_PROCESSED, 1);
}

/*
 * Returns false, if the given index can't participate in the next execution of
 * parallel index vacuum or parallel index cleanup.
 */
unsafe fn parallel_vacuum_index_is_parallel_safe(
    indrel: Relation,
    num_index_scans: c_int,
    vacuum: bool,
) -> bool {
    let vacoptions: uint8;

    vacoptions = (*(*indrel).rd_indam).amparallelvacuumoptions;

    /* In parallel vacuum case, check if it supports parallel bulk-deletion */
    if vacuum {
        return (vacoptions as c_int & VACUUM_OPTION_PARALLEL_BULKDEL) != 0;
    }

    /* Not safe, if the index does not support parallel cleanup */
    if ((vacoptions as c_int & VACUUM_OPTION_PARALLEL_CLEANUP) == 0)
        && ((vacoptions as c_int & VACUUM_OPTION_PARALLEL_COND_CLEANUP) == 0)
    {
        return false;
    }

    /*
     * Not safe, if the index supports parallel cleanup conditionally, but we
     * have already processed the index (for bulkdelete).  We do this to avoid
     * the need to invoke workers when parallel index cleanup doesn't need to
     * scan the index.  See the comments for option
     * VACUUM_OPTION_PARALLEL_COND_CLEANUP to know when indexes support
     * parallel cleanup conditionally.
     */
    if num_index_scans > 0 && ((vacoptions as c_int & VACUUM_OPTION_PARALLEL_COND_CLEANUP) != 0) {
        return false;
    }

    true
}

/*
 * Perform work within a launched parallel process.
 *
 * Since parallel vacuum workers perform only index vacuum or index cleanup,
 * we don't need to report progress information.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn parallel_vacuum_main(seg: *mut dsm_segment, toc: *mut shm_toc) {
    pg_func!(parallel_vacuum_main);
    /* uninitialized in the C */
    let mut pvs: ParallelVacuumState = core::mem::zeroed();
    let rel: Relation;
    let mut indrels: *mut Relation = null_mut();
    let indstats: *mut PVIndStats;
    let shared: *mut PVShared;
    let dead_items: *mut TidStore;
    let buffer_usage: *mut BufferUsage;
    let wal_usage: *mut WalUsage;
    let mut nindexes: c_int = 0;
    let sharedquery: *mut c_char;
    /* uninitialized in the C */
    let mut errcallback: ErrorContextCallback = core::mem::zeroed();

    /*
     * A parallel vacuum worker carries only the PROC_IN_VACUUM flag. The
     * leader, whether it's a backend running a VACUUM command or an
     * autovacuum worker, sets PROC_IN_VACUUM when it starts vacuuming the
     * table, and the worker inherits the flag by importing the leader's
     * snapshot (see ProcArrayInstallRestoredXmin). The leader's other flags
     * don't reach the worker: the snapshot import copies only the
     * PROC_XMIN_FLAGS bits, so PROC_VACUUM_FOR_WRAPAROUND isn't carried over,
     * and PROC_IS_AUTOVACUUM is never set on the worker in the first place
     * since parallel workers run as regular background workers, not
     * autovacuum workers.
     */
    Assert!((*MyProc).statusFlags as c_int == PROC_IN_VACUUM);

    elog!(DEBUG1, "starting parallel vacuum worker");

    /* Used by tests to hold a worker while it is attached to its leader */
    INJECTION_POINT(c"parallel-vacuum-worker-start".as_ptr(), null_mut());

    shared = shm_toc_lookup(toc, PARALLEL_VACUUM_KEY_SHARED as uint64, false) as *mut PVShared;

    /* Set debug_query_string for individual workers */
    sharedquery =
        shm_toc_lookup(toc, PARALLEL_VACUUM_KEY_QUERY_TEXT as uint64, true) as *mut c_char;
    debug_query_string = sharedquery;
    pgstat_report_activity(STATE_RUNNING, debug_query_string);

    /* Track query ID */
    pgstat_report_query_id((*shared).queryid, false);

    /*
     * Open table.  The lock mode is the same as the leader process.  It's
     * okay because the lock mode does not conflict among the parallel
     * workers.
     */
    rel = table_open((*shared).relid, ShareUpdateExclusiveLock as LOCKMODE);

    /*
     * Open all indexes. indrels are sorted in order by OID, which should be
     * matched to the leader's one.
     */
    vac_open_indexes(
        rel,
        RowExclusiveLock as LOCKMODE,
        &raw mut nindexes,
        &raw mut indrels,
    );
    Assert!(nindexes > 0);

    /*
     * Apply the desired value of maintenance_work_mem within this process.
     * Really we should use SetConfigOption() to change a GUC, but since we're
     * already in parallel mode guc.c would complain about that.  Fortunately,
     * by the same token guc.c will not let any user-defined code change it.
     * So just avert your eyes while we do this:
     */
    if (*shared).maintenance_work_mem_worker > 0 {
        maintenance_work_mem = (*shared).maintenance_work_mem_worker;
    }

    /* Set index statistics */
    indstats =
        shm_toc_lookup(toc, PARALLEL_VACUUM_KEY_INDEX_STATS as uint64, false) as *mut PVIndStats;

    /* Find dead_items in shared memory */
    dead_items = TidStoreAttach((*shared).dead_items_dsa_handle, (*shared).dead_items_handle);

    /* Set cost-based vacuum delay */
    if (*shared).is_autovacuum {
        /*
         * Parallel autovacuum workers initialize cost-based delay parameters
         * from the leader's shared state rather than GUC defaults, because
         * the leader may have applied per-table or autovacuum-specific
         * overrides. pv_shared_cost_params must be set before calling
         * parallel_vacuum_update_shared_delay_params().
         */
        pv_shared_cost_params = &raw mut (*shared).cost_params;
        parallel_vacuum_update_shared_delay_params();
    } else {
        VacuumUpdateCosts();
    }

    VacuumCostBalance = 0;
    VacuumCostBalanceLocal = 0;
    VacuumSharedCostBalance = &raw mut (*shared).cost_balance;
    VacuumActiveNWorkers = &raw mut (*shared).active_nworkers;

    /* Set parallel vacuum state */
    pvs.indrels = indrels;
    pvs.nindexes = nindexes;
    pvs.indstats = indstats;
    pvs.shared = shared;
    pvs.dead_items = dead_items;
    pvs.relnamespace = get_namespace_name(RelationGetNamespace(rel));
    pvs.relname = pstrdup(RelationGetRelationName(rel));
    pvs.heaprel = rel;

    /* These fields will be filled during index vacuum or cleanup */
    pvs.indname = null_mut();
    pvs.status = PARALLEL_INDVAC_STATUS_INITIAL;

    /* Each parallel VACUUM worker gets its own access strategy. */
    pvs.bstrategy = GetAccessStrategyWithSize(
        BAS_VACUUM,
        (*shared).ring_nbuffers.wrapping_mul(BLCKSZ / 1024),
    );

    /* Setup error traceback support for ereport() */
    errcallback.callback = Some(parallel_vacuum_error_callback);
    errcallback.arg = &raw mut pvs as *mut c_void;
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* Prepare to track buffer usage during parallel execution */
    InstrStartParallelQuery();

    /* Process indexes to perform vacuum/cleanup */
    parallel_vacuum_process_safe_indexes(&raw mut pvs);

    /* Report buffer/WAL usage during parallel execution */
    buffer_usage =
        shm_toc_lookup(toc, PARALLEL_VACUUM_KEY_BUFFER_USAGE as uint64, false) as *mut BufferUsage;
    wal_usage =
        shm_toc_lookup(toc, PARALLEL_VACUUM_KEY_WAL_USAGE as uint64, false) as *mut WalUsage;
    InstrEndParallelQuery(
        buffer_usage.offset(ParallelWorkerNumber as isize),
        wal_usage.offset(ParallelWorkerNumber as isize),
    );

    /* Report any remaining cost-based vacuum delay time */
    if parallel_vacuum_worker_delay_ns > 0 {
        pgstat_progress_parallel_incr_param(
            PROGRESS_VACUUM_DELAY_TIME,
            parallel_vacuum_worker_delay_ns,
        );
    }

    TidStoreDetach(dead_items);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;

    vac_close_indexes(nindexes, indrels, RowExclusiveLock as LOCKMODE);
    table_close(rel, ShareUpdateExclusiveLock as LOCKMODE);
    FreeAccessStrategy(pvs.bstrategy);

    if (*shared).is_autovacuum {
        pv_shared_cost_params = null_mut();
    }
}

/*
 * Error context callback for errors occurring during parallel index vacuum.
 * The error context messages should match the messages set in the lazy vacuum
 * error context.  If you change this function, change vacuum_error_callback()
 * as well.
 */
unsafe extern "C" fn parallel_vacuum_error_callback(arg: *mut c_void) {
    pg_func!(parallel_vacuum_error_callback);
    let errinfo: *mut ParallelVacuumState = arg as *mut ParallelVacuumState;

    match (*errinfo).status {
        PARALLEL_INDVAC_STATUS_NEED_BULKDELETE => {
            errcontext!(
                "while vacuuming index \"%s\" of relation \"%s.%s\"",
                (*errinfo).indname,
                (*errinfo).relnamespace,
                (*errinfo).relname
            );
        }
        PARALLEL_INDVAC_STATUS_NEED_CLEANUP => {
            errcontext!(
                "while cleaning up index \"%s\" of relation \"%s.%s\"",
                (*errinfo).indname,
                (*errinfo).relnamespace,
                (*errinfo).relname
            );
        }
        /* case PARALLEL_INDVAC_STATUS_INITIAL: case PARALLEL_INDVAC_STATUS_COMPLETED: default: */
        _ => {}
    }
}
