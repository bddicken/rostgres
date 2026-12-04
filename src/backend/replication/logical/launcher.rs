/*-------------------------------------------------------------------------
 * launcher.rs
 *	   PostgreSQL logical replication worker launcher process
 *
 * Copyright (c) 2016-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/launcher.rs
 *
 * Ported from launcher.c.
 *
 * NOTES
 *	  This module contains the logical replication worker launcher which
 *	  uses the background worker infrastructure to start the logical
 *	  replication workers for every enabled subscription.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::{null, null_mut, read_volatile, write_volatile};

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(logicalrep_worker_find(_, _, _, _));
pg_check_decl!(logicalrep_workers_find(_, _, _));
pg_check_decl!(logicalrep_worker_launch(_, _, _, _, _, _, _, _));
pg_check_decl!(logicalrep_worker_stop(_, _, _));
pg_check_decl!(logicalrep_pa_worker_stop(_));
pg_check_decl!(logicalrep_worker_wakeup(_, _, _));
pg_check_decl!(logicalrep_worker_wakeup_ptr(_));
pg_check_decl!(logicalrep_worker_attach(_));
pg_check_decl!(logicalrep_reset_seqsync_start_time());
pg_check_decl!(logicalrep_sync_worker_count(_));
pg_check_decl!(ApplyLauncherRegister());
pg_check_decl!(ApplyLauncherForgetWorkerStartTime(_));
pg_check_decl!(AtEOXact_ApplyLauncher(_));
pg_check_decl!(ApplyLauncherWakeupAtCommit());
pg_check_decl!(ApplyLauncherWakeup());
pg_check_decl!(ApplyLauncherMain(_));
pg_check_decl!(CreateConflictDetectionSlot());
pg_check_decl!(IsLogicalLauncher());
pg_check_decl!(GetLeaderApplyWorkerPid(_));
pg_check_decl!(pg_stat_get_subscription(_));

/* max sleep time between cycles (3min) */
/* #define DEFAULT_NAPTIME_PER_CYCLE 180000L */
const DEFAULT_NAPTIME_PER_CYCLE: c_long = 180000;

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut max_logical_replication_workers: c_int = 4;
#[unsafe(no_mangle)]
pub static mut max_sync_workers_per_subscription: c_int = 2;
#[unsafe(no_mangle)]
pub static mut max_parallel_apply_workers_per_subscription: c_int = 2;

#[unsafe(no_mangle)]
pub static mut MyLogicalRepWorker: *mut LogicalRepWorker = null_mut();

#[repr(C)]
struct LogicalRepCtxStruct {
    /* Supervisor process. */
    launcher_pid: pid_t,

    /* Hash table holding last start times of subscriptions' apply workers. */
    last_start_dsa: dsa_handle,
    last_start_dsh: dshash_table_handle,

    /* Background workers. */
    workers: [LogicalRepWorker; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* the numbers of a C program compiled against the oracle's headers */
const _: () = assert!(
    size_of::<LogicalRepCtxStruct>() == 16
        && align_of::<LogicalRepCtxStruct>() == 8
        && offset_of!(LogicalRepCtxStruct, launcher_pid) == 0
        && offset_of!(LogicalRepCtxStruct, last_start_dsa) == 4
        && offset_of!(LogicalRepCtxStruct, last_start_dsh) == 8
        && offset_of!(LogicalRepCtxStruct, workers) == 16
        && size_of::<LogicalRepWorker>() == 144
);

static mut LogicalRepCtx: *mut LogicalRepCtxStruct = null_mut();

/* &LogicalRepCtx->workers[i]; every caller passes 0 <= i < max_logical_replication_workers */
#[inline(always)]
unsafe fn logical_rep_worker(i: c_int) -> *mut LogicalRepWorker {
    (&raw mut (*LogicalRepCtx).workers)
        .cast::<LogicalRepWorker>()
        .offset(i as isize)
}

/*
 * static void ApplyLauncherShmemRequest(void *arg);
 * static void ApplyLauncherShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static ApplyLauncherShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(ApplyLauncherShmemRequest),
    init_fn: Some(ApplyLauncherShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* the exported variables have the types the headers declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 6] = [
            &raw mut pg_sys::max_logical_replication_workers,
            &raw mut max_logical_replication_workers,
            &raw mut pg_sys::max_sync_workers_per_subscription,
            &raw mut max_sync_workers_per_subscription,
            &raw mut pg_sys::max_parallel_apply_workers_per_subscription,
            &raw mut max_parallel_apply_workers_per_subscription,
        ];
        let _: [*mut *mut LogicalRepWorker; 2] = [
            &raw mut pg_sys::MyLogicalRepWorker,
            &raw mut MyLogicalRepWorker,
        ];
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::ApplyLauncherShmemCallbacks,
            &raw const ApplyLauncherShmemCallbacks,
        ];
    }
};

/* an entry in the last-start-times shared hash table */
#[repr(C)]
struct LauncherLastStartTimesEntry {
    subid: Oid,                   /* OID of logrep subscription (hash key) */
    last_start_time: TimestampTz, /* last time its apply worker was started */
}

/* the numbers of a C program compiled against the oracle's headers */
const _: () = assert!(
    size_of::<LauncherLastStartTimesEntry>() == 16
        && align_of::<LauncherLastStartTimesEntry>() == 8
        && offset_of!(LauncherLastStartTimesEntry, subid) == 0
        && offset_of!(LauncherLastStartTimesEntry, last_start_time) == 8
);

/* parameters for the last-start-times shared hash table */
static dsh_params: dshash_parameters = dshash_parameters {
    key_size: size_of::<Oid>(),
    entry_size: size_of::<LauncherLastStartTimesEntry>(),
    compare_function: Some(dshash_memcmp),
    hash_function: Some(dshash_memhash),
    copy_function: Some(dshash_memcpy),
    tranche_id: LWTRANCHE_LAUNCHER_HASH as c_int,
};

static mut last_start_times_dsa: *mut dsa_area = null_mut();
static mut last_start_times: *mut dshash_table = null_mut();

static mut on_commit_launcher_wakeup: bool = false;

/*
 * static void logicalrep_launcher_onexit(int code, Datum arg);
 * static void logicalrep_worker_onexit(int code, Datum arg);
 * static void logicalrep_worker_detach(void);
 * static void logicalrep_worker_cleanup(LogicalRepWorker *worker);
 * static int	logicalrep_pa_worker_count(Oid subid);
 * static void logicalrep_launcher_attach_dshmem(void);
 * static void ApplyLauncherSetWorkerStartTime(Oid subid, TimestampTz start_time);
 * static TimestampTz ApplyLauncherGetWorkerStartTime(Oid subid);
 * static bool collect_min_nonremovable_xid(Subscription *sub,
 *                                          LogicalRepWorker *worker,
 *                                          TransactionId *xmin);
 * static bool acquire_conflict_slot_if_exists(void);
 * static void update_conflict_slot_xmin(TransactionId new_xmin);
 * static void reset_conflict_slot_xmin_to_safe_horizon(void);
 */

/*
 * Load the list of subscriptions.
 *
 * Only the fields interesting for worker start/stop functions are filled for
 * each subscription.
 */
unsafe fn get_subscription_list() -> *mut List {
    let mut res: *mut List = NIL;
    let rel: Relation;
    let scan: TableScanDesc;
    let mut tup: HeapTuple;
    let resultcxt: MemoryContext;

    /* This is the context that we will allocate our output data in */
    resultcxt = CurrentMemoryContext;

    /*
     * Start a transaction so we can access pg_subscription.
     */
    StartTransactionCommand();

    rel = table_open(SubscriptionRelationId as Oid, AccessShareLock as LOCKMODE);
    scan = table_beginscan_catalog(rel, 0, null_mut());

    loop {
        tup = heap_getnext(scan, ForwardScanDirection);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let subform: Form_pg_subscription = GETSTRUCT(tup).cast::<FormData_pg_subscription>();
        let sub: *mut Subscription;
        let oldcxt: MemoryContext;

        /*
         * Allocate our results in the caller's context, not the
         * transaction's. We do this inside the loop, and restore the original
         * context at the end, so that leaky things like heap_getnext() are
         * not called in a potentially long-lived context.
         */
        oldcxt = MemoryContextSwitchTo(resultcxt);

        sub = palloc0_object::<Subscription>();
        (*sub).oid = (*subform).oid;
        (*sub).dbid = (*subform).subdbid;
        (*sub).owner = (*subform).subowner;
        (*sub).enabled = (*subform).subenabled;
        (*sub).name = pstrdup(NameStr(&raw mut (*subform).subname));
        (*sub).retaindeadtuples = (*subform).subretaindeadtuples;
        (*sub).retentionactive = (*subform).subretentionactive;
        /* We don't fill fields we are not interested in. */

        res = lappend(res, sub.cast::<c_void>());
        MemoryContextSwitchTo(oldcxt);
    }

    table_endscan(scan);
    table_close(rel, AccessShareLock as LOCKMODE);

    CommitTransactionCommand();

    res
}

/*
 * Wait for a background worker to start up and attach to the shmem context.
 *
 * This is only needed for cleaning up the shared memory in case the worker
 * fails to attach.
 *
 * Returns whether the attach was successful.
 */
unsafe fn WaitForReplicationWorkerAttach(
    worker: *mut LogicalRepWorker,
    generation: uint16,
    handle: *mut BackgroundWorkerHandle,
) -> bool {
    let mut result: bool = false;
    let mut dropped_latch: bool = false;

    loop {
        let status: BgwHandleStatus;
        let mut pid: pid_t = 0; /* uninitialized in the C */
        let rc: c_int;

        CHECK_FOR_INTERRUPTS();

        LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

        /* Worker either died or has started. Return false if died. */
        if !(*worker).in_use || !(*worker).proc_.is_null() {
            result = (*worker).in_use;
            LWLockRelease(LogicalRepWorkerLock());
            break;
        }

        LWLockRelease(LogicalRepWorkerLock());

        /* Check if worker has died before attaching, and clean up after it. */
        status = GetBackgroundWorkerPid(handle, &raw mut pid);

        if status == BGWH_STOPPED {
            LWLockAcquire(LogicalRepWorkerLock(), LW_EXCLUSIVE);
            /* Ensure that this was indeed the worker we waited for. */
            if generation == (*worker).generation {
                logicalrep_worker_cleanup(worker);
            }
            LWLockRelease(LogicalRepWorkerLock());
            break; /* result is already false */
        }

        /*
         * We need timeout because we generally don't get notified via latch
         * about the worker attach.  But we don't expect to have to wait long.
         */
        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            10,
            WAIT_EVENT_BGWORKER_STARTUP as uint32,
        );

        if (rc & WL_LATCH_SET) != 0 {
            ResetLatch(MyLatch);
            CHECK_FOR_INTERRUPTS();
            dropped_latch = true;
        }
    }

    /*
     * If we had to clear a latch event in order to wait, be sure to restore
     * it before exiting.  Otherwise caller may miss events.
     */
    if dropped_latch {
        SetLatch(MyLatch);
    }

    result
}

/*
 * Walks the workers array and searches for one that matches given worker type,
 * subscription id, and relation id.
 *
 * For both apply workers and sequencesync workers, the relid should be set to
 * InvalidOid, as these workers handle changes across all tables and sequences
 * respectively, rather than targeting a specific relation. For tablesync
 * workers, the relid should be set to the OID of the relation being
 * synchronized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_worker_find(
    wtype: LogicalRepWorkerType,
    subid: Oid,
    relid: Oid,
    only_running: bool,
) -> *mut LogicalRepWorker {
    let mut i: c_int;
    let mut res: *mut LogicalRepWorker = null_mut();

    /* relid must be valid only for table sync workers */
    Assert!((wtype == WORKERTYPE_TABLESYNC) == OidIsValid(relid));
    Assert!(LWLockHeldByMe(LogicalRepWorkerLock()));

    /* Search for an attached worker that matches the specified criteria. */
    i = 0;
    while i < max_logical_replication_workers {
        let w: *mut LogicalRepWorker = logical_rep_worker(i);

        /* Skip parallel apply workers. */
        if isParallelApplyWorker(w) {
            i += 1;
            continue;
        }

        if (*w).in_use
            && (*w).subid == subid
            && (*w).relid == relid
            && (*w).type_ == wtype
            && (!only_running || !(*w).proc_.is_null())
        {
            res = w;
            break;
        }
        i += 1;
    }

    res
}

/*
 * Similar to logicalrep_worker_find(), but returns a list of all workers for
 * the subscription, instead of just one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_workers_find(
    subid: Oid,
    only_running: bool,
    acquire_lock: bool,
) -> *mut List {
    let mut i: c_int;
    let mut res: *mut List = NIL;

    if acquire_lock {
        LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);
    }

    Assert!(LWLockHeldByMe(LogicalRepWorkerLock()));

    /* Search for attached worker for a given subscription id. */
    i = 0;
    while i < max_logical_replication_workers {
        let w: *mut LogicalRepWorker = logical_rep_worker(i);

        if (*w).in_use && (*w).subid == subid && (!only_running || !(*w).proc_.is_null()) {
            res = lappend(res, w.cast::<c_void>());
        }
        i += 1;
    }

    if acquire_lock {
        LWLockRelease(LogicalRepWorkerLock());
    }

    res
}

/*
 * Start new logical replication background worker, if possible.
 *
 * Returns true on success, false on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_worker_launch(
    wtype: LogicalRepWorkerType,
    dbid: Oid,
    subid: Oid,
    subname: *const c_char,
    userid: Oid,
    relid: Oid,
    subworker_dsm: dsm_handle,
    retain_dead_tuples: bool,
) -> bool {
    pg_func!(logicalrep_worker_launch);
    /* uninitialized in the C; the memset below zeroes it */
    let mut bgw: BackgroundWorker = zeroed();
    let mut bgw_handle: *mut BackgroundWorkerHandle = null_mut(); /* uninitialized in the C */
    let generation: uint16;
    let mut i: c_int;
    let mut slot: c_int = 0;
    let mut worker: *mut LogicalRepWorker = null_mut();
    let mut nsyncworkers: c_int;
    let nparallelapplyworkers: c_int;
    let mut now: TimestampTz;
    let is_tablesync_worker: bool = wtype == WORKERTYPE_TABLESYNC;
    let is_sequencesync_worker: bool = wtype == WORKERTYPE_SEQUENCESYNC;
    let is_parallel_apply_worker: bool = wtype == WORKERTYPE_PARALLEL_APPLY;

    /*----------
     * Sanity checks:
     * - must be valid worker type
     * - tablesync workers are only ones to have relid
     * - parallel apply worker is the only kind of subworker
     * - The replication slot used in conflict detection is created when
     *   retain_dead_tuples is enabled
     */
    Assert!(wtype != WORKERTYPE_UNKNOWN);
    Assert!(is_tablesync_worker == OidIsValid(relid));
    Assert!(is_parallel_apply_worker == (subworker_dsm != DSM_HANDLE_INVALID));
    Assert!(!retain_dead_tuples || !MyReplicationSlot.is_null());

    ereport!(
        DEBUG1,
        errmsg_internal!(
            "starting logical replication worker for subscription \"%s\"",
            subname
        )
    );

    /* Report this after the initial starting message for consistency. */
    if max_active_replication_origins == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
            errmsg!(
                "cannot start logical replication workers when \"max_active_replication_origins\" is 0"
            )
        );
    }

    /*
     * We need to do the modification of the shared memory under lock so that
     * we have consistent view.
     */
    LWLockAcquire(LogicalRepWorkerLock(), LW_EXCLUSIVE);

    /* retry: */
    'retry: loop {
        /* Find unused worker slot. */
        i = 0;
        while i < max_logical_replication_workers {
            let w: *mut LogicalRepWorker = logical_rep_worker(i);

            if !(*w).in_use {
                worker = w;
                slot = i;
                break;
            }
            i += 1;
        }

        nsyncworkers = logicalrep_sync_worker_count(subid);

        now = GetCurrentTimestamp();

        /*
         * If we didn't find a free slot, try to do garbage collection.  The
         * reason we do this is because if some worker failed to start up and its
         * parent has crashed while waiting, the in_use state was never cleared.
         */
        if worker.is_null() || nsyncworkers >= max_sync_workers_per_subscription {
            let mut did_cleanup: bool = false;

            i = 0;
            while i < max_logical_replication_workers {
                let w: *mut LogicalRepWorker = logical_rep_worker(i);

                /*
                 * If the worker was marked in use but didn't manage to attach in
                 * time, clean it up.
                 */
                if (*w).in_use
                    && (*w).proc_.is_null()
                    && TimestampDifferenceExceeds((*w).launch_time, now, wal_receiver_timeout)
                {
                    elog!(
                        WARNING,
                        "logical replication worker for subscription %u took too long to start; canceled",
                        (*w).subid
                    );

                    logicalrep_worker_cleanup(w);
                    did_cleanup = true;
                }
                i += 1;
            }

            if did_cleanup {
                continue 'retry;
            }
        }
        break;
    }

    /*
     * We don't allow to invoke more sync workers once we have reached the
     * sync worker limit per subscription. So, just return silently as we
     * might get here because of an otherwise harmless race condition.
     */
    if (is_tablesync_worker || is_sequencesync_worker)
        && nsyncworkers >= max_sync_workers_per_subscription
    {
        LWLockRelease(LogicalRepWorkerLock());
        return false;
    }

    nparallelapplyworkers = logicalrep_pa_worker_count(subid);

    /*
     * Return false if the number of parallel apply workers reached the limit
     * per subscription.
     */
    if is_parallel_apply_worker
        && nparallelapplyworkers >= max_parallel_apply_workers_per_subscription
    {
        LWLockRelease(LogicalRepWorkerLock());
        return false;
    }

    /*
     * However if there are no more free worker slots, inform user about it
     * before exiting.
     */
    if worker.is_null() {
        LWLockRelease(LogicalRepWorkerLock());
        ereport!(
            WARNING,
            errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
            errmsg!("out of logical replication worker slots"),
            errhint!(
                "You might need to increase \"%s\".",
                c"max_logical_replication_workers".as_ptr()
            )
        );
        return false;
    }

    /* Prepare the worker slot. */
    (*worker).type_ = wtype;
    (*worker).launch_time = now;
    (*worker).in_use = true;
    (*worker).generation = (*worker).generation.wrapping_add(1);
    (*worker).proc_ = null_mut();
    (*worker).dbid = dbid;
    (*worker).userid = userid;
    (*worker).subid = subid;
    (*worker).relid = relid;
    (*worker).relstate = SUBREL_STATE_UNKNOWN as c_char;
    (*worker).relstate_lsn = InvalidXLogRecPtr as XLogRecPtr;
    (*worker).stream_fileset = null_mut();
    (*worker).leader_pid = if is_parallel_apply_worker {
        MyProcPid
    } else {
        InvalidPid
    };
    (*worker).parallel_apply = is_parallel_apply_worker;
    (*worker).oldest_nonremovable_xid = if retain_dead_tuples {
        (*MyReplicationSlot).data.xmin
    } else {
        InvalidTransactionId
    };
    (*worker).last_lsn = InvalidXLogRecPtr as XLogRecPtr;
    TIMESTAMP_NOBEGIN(&raw mut (*worker).last_send_time);
    TIMESTAMP_NOBEGIN(&raw mut (*worker).last_recv_time);
    (*worker).reply_lsn = InvalidXLogRecPtr as XLogRecPtr;
    TIMESTAMP_NOBEGIN(&raw mut (*worker).reply_time);
    (*worker).last_seqsync_start_time = 0;

    /* Before releasing lock, remember generation for future identification. */
    generation = (*worker).generation;

    LWLockRelease(LogicalRepWorkerLock());

    /* Register the new dynamic worker. */
    memset(
        (&raw mut bgw).cast::<c_void>(),
        0,
        size_of::<BackgroundWorker>(),
    );
    bgw.bgw_flags = BGWORKER_SHMEM_ACCESS | BGWORKER_BACKEND_DATABASE_CONNECTION;
    bgw.bgw_start_time = BgWorkerStart_RecoveryFinished;
    snprintf!(
        bgw.bgw_library_name.as_mut_ptr(),
        MAXPGPATH as usize,
        "postgres"
    );

    match (*worker).type_ {
        WORKERTYPE_APPLY => {
            snprintf!(
                bgw.bgw_function_name.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "ApplyWorkerMain"
            );
            snprintf!(
                bgw.bgw_name.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "logical replication apply worker for subscription %u",
                subid
            );
            snprintf!(
                bgw.bgw_type.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "logical replication apply worker"
            );
        }

        WORKERTYPE_PARALLEL_APPLY => {
            snprintf!(
                bgw.bgw_function_name.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "ParallelApplyWorkerMain"
            );
            snprintf!(
                bgw.bgw_name.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "logical replication parallel apply worker for subscription %u",
                subid
            );
            snprintf!(
                bgw.bgw_type.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "logical replication parallel worker"
            );

            memcpy(
                (&raw mut bgw.bgw_extra).cast::<c_void>(),
                (&raw const subworker_dsm).cast::<c_void>(),
                size_of::<dsm_handle>(),
            );
        }

        WORKERTYPE_SEQUENCESYNC => {
            snprintf!(
                bgw.bgw_function_name.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "SequenceSyncWorkerMain"
            );
            snprintf!(
                bgw.bgw_name.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "logical replication sequencesync worker for subscription %u",
                subid
            );
            snprintf!(
                bgw.bgw_type.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "logical replication sequencesync worker"
            );
        }

        WORKERTYPE_TABLESYNC => {
            snprintf!(
                bgw.bgw_function_name.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "TableSyncWorkerMain"
            );
            snprintf!(
                bgw.bgw_name.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "logical replication tablesync worker for subscription %u sync %u",
                subid,
                relid
            );
            snprintf!(
                bgw.bgw_type.as_mut_ptr(),
                BGW_MAXLEN as usize,
                "logical replication tablesync worker"
            );
        }

        WORKERTYPE_UNKNOWN => {
            /* Should never happen. */
            elog!(ERROR, "unknown worker type");
        }

        /* (the C's switch has no default) */
        _ => {}
    }

    bgw.bgw_restart_time = BGW_NEVER_RESTART;
    bgw.bgw_notify_pid = MyProcPid;
    bgw.bgw_main_arg = Int32GetDatum(slot);

    if !RegisterDynamicBackgroundWorker(&raw mut bgw, &raw mut bgw_handle) {
        /* Failed to start worker, so clean up the worker slot. */
        LWLockAcquire(LogicalRepWorkerLock(), LW_EXCLUSIVE);
        Assert!(generation == (*worker).generation);
        logicalrep_worker_cleanup(worker);
        LWLockRelease(LogicalRepWorkerLock());

        ereport!(
            WARNING,
            errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
            errmsg!("out of background worker slots"),
            errhint!(
                "You might need to increase \"%s\".",
                c"max_worker_processes".as_ptr()
            )
        );
        return false;
    }

    /* Now wait until it attaches. */
    WaitForReplicationWorkerAttach(worker, generation, bgw_handle)
}

/*
 * Internal function to stop the worker and wait until it detaches from the
 * slot.
 */
unsafe fn logicalrep_worker_stop_internal(worker: *mut LogicalRepWorker, signo: c_int) {
    let generation: uint16;

    Assert!(LWLockHeldByMeInMode(LogicalRepWorkerLock(), LW_SHARED));

    /*
     * Remember which generation was our worker so we can check if what we see
     * is still the same one.
     */
    generation = (*worker).generation;

    /*
     * If we found a worker but it does not have proc set then it is still
     * starting up; wait for it to finish starting and then kill it.
     */
    while (*worker).in_use && (*worker).proc_.is_null() {
        let rc: c_int;

        LWLockRelease(LogicalRepWorkerLock());

        /* Wait a bit --- we don't expect to have to wait long. */
        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            10,
            WAIT_EVENT_BGWORKER_STARTUP as uint32,
        );

        if (rc & WL_LATCH_SET) != 0 {
            ResetLatch(MyLatch);
            CHECK_FOR_INTERRUPTS();
        }

        /* Recheck worker status. */
        LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

        /*
         * Check whether the worker slot is no longer used, which would mean
         * that the worker has exited, or whether the worker generation is
         * different, meaning that a different worker has taken the slot.
         */
        if !(*worker).in_use || (*worker).generation != generation {
            return;
        }

        /* Worker has assigned proc, so it has started. */
        if !(*worker).proc_.is_null() {
            break;
        }
    }

    /* Now terminate the worker ... */
    kill((*(*worker).proc_).pid, signo);

    /* ... and wait for it to die. */
    loop {
        let rc: c_int;

        /* is it gone? */
        if (*worker).proc_.is_null() || (*worker).generation != generation {
            break;
        }

        LWLockRelease(LogicalRepWorkerLock());

        /* Wait a bit --- we don't expect to have to wait long. */
        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            10,
            WAIT_EVENT_BGWORKER_SHUTDOWN as uint32,
        );

        if (rc & WL_LATCH_SET) != 0 {
            ResetLatch(MyLatch);
            CHECK_FOR_INTERRUPTS();
        }

        LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);
    }
}

/*
 * Stop the logical replication worker that matches the specified worker type,
 * subscription id, and relation id.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_worker_stop(
    wtype: LogicalRepWorkerType,
    subid: Oid,
    relid: Oid,
) {
    let worker: *mut LogicalRepWorker;

    /* relid must be valid only for table sync workers */
    Assert!((wtype == WORKERTYPE_TABLESYNC) == OidIsValid(relid));

    LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

    worker = logicalrep_worker_find(wtype, subid, relid, false);

    if !worker.is_null() {
        Assert!(!isParallelApplyWorker(worker));
        logicalrep_worker_stop_internal(worker, SIGTERM);
    }

    LWLockRelease(LogicalRepWorkerLock());
}

/*
 * Stop the given logical replication parallel apply worker.
 *
 * Node that the function sends SIGUSR2 instead of SIGTERM to the parallel apply
 * worker so that the worker exits cleanly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_pa_worker_stop(winfo: *mut ParallelApplyWorkerInfo) {
    let slot_no: c_int;
    let generation: uint16;
    let worker: *mut LogicalRepWorker;

    SpinLockAcquire(&raw mut (*(*winfo).shared).mutex);
    generation = (*(*winfo).shared).logicalrep_worker_generation;
    slot_no = (*(*winfo).shared).logicalrep_worker_slot_no;
    SpinLockRelease(&raw mut (*(*winfo).shared).mutex);

    Assert!(slot_no >= 0 && slot_no < max_logical_replication_workers);

    /*
     * Detach from the error_mq_handle for the parallel apply worker before
     * stopping it. This prevents the leader apply worker from trying to
     * receive the message from the error queue that might already be detached
     * by the parallel apply worker.
     */
    if !(*winfo).error_mq_handle.is_null() {
        shm_mq_detach((*winfo).error_mq_handle);
        (*winfo).error_mq_handle = null_mut();
    }

    LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

    worker = logical_rep_worker(slot_no);
    Assert!(isParallelApplyWorker(worker));

    /*
     * Only stop the worker if the generation matches and the worker is alive.
     */
    if (*worker).generation == generation && !(*worker).proc_.is_null() {
        logicalrep_worker_stop_internal(worker, SIGUSR2);
    }

    LWLockRelease(LogicalRepWorkerLock());
}

/*
 * Wake up (using latch) any logical replication worker that matches the
 * specified worker type, subscription id, and relation id.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_worker_wakeup(
    wtype: LogicalRepWorkerType,
    subid: Oid,
    relid: Oid,
) {
    let worker: *mut LogicalRepWorker;

    /* relid must be valid only for table sync workers */
    Assert!((wtype == WORKERTYPE_TABLESYNC) == OidIsValid(relid));

    LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

    worker = logicalrep_worker_find(wtype, subid, relid, true);

    if !worker.is_null() {
        logicalrep_worker_wakeup_ptr(worker);
    }

    LWLockRelease(LogicalRepWorkerLock());
}

/*
 * Wake up (using latch) the specified logical replication worker.
 *
 * Caller must hold lock, else worker->proc could change under us.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_worker_wakeup_ptr(worker: *mut LogicalRepWorker) {
    Assert!(LWLockHeldByMe(LogicalRepWorkerLock()));

    SetLatch(&raw mut (*(*worker).proc_).procLatch);
}

/*
 * Attach to a slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_worker_attach(slot: c_int) {
    pg_func!(logicalrep_worker_attach);
    /* Block concurrent access. */
    LWLockAcquire(LogicalRepWorkerLock(), LW_EXCLUSIVE);

    Assert!(slot >= 0 && slot < max_logical_replication_workers);
    MyLogicalRepWorker = logical_rep_worker(slot);

    if !(*MyLogicalRepWorker).in_use {
        LWLockRelease(LogicalRepWorkerLock());
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical replication worker slot %d is empty, cannot attach",
                slot
            )
        );
    }

    if !(*MyLogicalRepWorker).proc_.is_null() {
        LWLockRelease(LogicalRepWorkerLock());
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical replication worker slot %d is already used by another worker, cannot attach",
                slot
            )
        );
    }

    (*MyLogicalRepWorker).proc_ = MyProc;
    before_shmem_exit(Some(logicalrep_worker_onexit), 0 as Datum);

    LWLockRelease(LogicalRepWorkerLock());
}

/*
 * Stop the parallel apply workers if any, and detach the leader apply worker
 * (cleans up the worker info).
 */
unsafe fn logicalrep_worker_detach() {
    /* Stop the parallel apply workers. */
    if am_leader_apply_worker() {
        let workers: *mut List;
        let mut lc: *mut ListCell;

        /*
         * Detach from the error_mq_handle for all parallel apply workers
         * before terminating them. This prevents the leader apply worker from
         * receiving the worker termination message and sending it to logs
         * when the same is already done by the parallel worker.
         */
        pa_detach_all_error_mq();

        LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

        workers = logicalrep_workers_find((*MyLogicalRepWorker).subid, true, false);
        foreach!(lc, workers, {
            let w: *mut LogicalRepWorker = (*lfirst(lc)).cast::<LogicalRepWorker>();

            if isParallelApplyWorker(w) {
                logicalrep_worker_stop_internal(w, SIGTERM);
            }
        });

        LWLockRelease(LogicalRepWorkerLock());

        list_free(workers);
    }

    /* Block concurrent access. */
    LWLockAcquire(LogicalRepWorkerLock(), LW_EXCLUSIVE);

    logicalrep_worker_cleanup(MyLogicalRepWorker);

    LWLockRelease(LogicalRepWorkerLock());
}

/*
 * Clean up worker info.
 */
unsafe fn logicalrep_worker_cleanup(worker: *mut LogicalRepWorker) {
    Assert!(LWLockHeldByMeInMode(LogicalRepWorkerLock(), LW_EXCLUSIVE));

    (*worker).type_ = WORKERTYPE_UNKNOWN;
    (*worker).in_use = false;
    (*worker).proc_ = null_mut();
    (*worker).dbid = InvalidOid;
    (*worker).userid = InvalidOid;
    (*worker).subid = InvalidOid;
    (*worker).relid = InvalidOid;
    (*worker).leader_pid = InvalidPid;
    (*worker).parallel_apply = false;
}

/*
 * Cleanup function for logical replication launcher.
 *
 * Called on logical replication launcher exit.
 */
unsafe extern "C" fn logicalrep_launcher_onexit(_code: c_int, _arg: Datum) {
    (*LogicalRepCtx).launcher_pid = 0;
}

/*
 * Reset the last_seqsync_start_time of the sequencesync worker in the
 * subscription's apply worker.
 *
 * Note that this value is not stored in the sequencesync worker, because that
 * has finished already and is about to exit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_reset_seqsync_start_time() {
    let worker: *mut LogicalRepWorker;

    /*
     * The apply worker can't access last_seqsync_start_time concurrently, so
     * it is okay to use SHARED lock here. See ProcessSequencesForSync().
     */
    LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

    worker = logicalrep_worker_find(
        WORKERTYPE_APPLY,
        (*MyLogicalRepWorker).subid,
        InvalidOid,
        true,
    );
    if !worker.is_null() {
        (*worker).last_seqsync_start_time = 0;
    }

    LWLockRelease(LogicalRepWorkerLock());
}

/*
 * Cleanup function.
 *
 * Called on logical replication worker exit.
 */
unsafe extern "C" fn logicalrep_worker_onexit(_code: c_int, _arg: Datum) {
    /* Disconnect gracefully from the remote side. */
    if !LogRepWorkerWalRcvConn.is_null() {
        walrcv_disconnect(LogRepWorkerWalRcvConn);
    }

    logicalrep_worker_detach();

    /* Cleanup fileset used for streaming transactions. */
    if !(*MyLogicalRepWorker).stream_fileset.is_null() {
        FileSetDeleteAll((*MyLogicalRepWorker).stream_fileset);
    }

    /*
     * Session level locks may be acquired outside of a transaction in
     * parallel apply mode and will not be released when the worker
     * terminates, so manually release all locks before the worker exits.
     *
     * The locks will be acquired once the worker is initialized.
     */
    if !InitializingApplyWorker {
        LockReleaseAll(DEFAULT_LOCKMETHOD as LOCKMETHODID, true);
    }

    ApplyLauncherWakeup();
}

/*
 * Count the number of registered (not necessarily running) sync workers
 * for a subscription.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn logicalrep_sync_worker_count(subid: Oid) -> c_int {
    let mut i: c_int;
    let mut res: c_int = 0;

    Assert!(LWLockHeldByMe(LogicalRepWorkerLock()));

    /* Search for attached worker for a given subscription id. */
    i = 0;
    while i < max_logical_replication_workers {
        let w: *mut LogicalRepWorker = logical_rep_worker(i);

        if (*w).subid == subid && (isTableSyncWorker(w) || isSequenceSyncWorker(w)) {
            /* at most max_logical_replication_workers */
            res += 1;
        }
        i += 1;
    }

    res
}

/*
 * Count the number of registered (but not necessarily running) parallel apply
 * workers for a subscription.
 */
unsafe fn logicalrep_pa_worker_count(subid: Oid) -> c_int {
    let mut i: c_int;
    let mut res: c_int = 0;

    Assert!(LWLockHeldByMe(LogicalRepWorkerLock()));

    /*
     * Scan all attached parallel apply workers, only counting those which
     * have the given subscription id.
     */
    i = 0;
    while i < max_logical_replication_workers {
        let w: *mut LogicalRepWorker = logical_rep_worker(i);

        if isParallelApplyWorker(w) && (*w).subid == subid {
            /* at most max_logical_replication_workers */
            res += 1;
        }
        i += 1;
    }

    res
}

/*
 * ApplyLauncherShmemRequest
 *		Register shared memory space needed for replication launcher
 */
unsafe extern "C" fn ApplyLauncherShmemRequest(_arg: *mut c_void) {
    let mut size: Size;

    /*
     * Need the fixed struct and the array of LogicalRepWorker.
     */
    size = size_of::<LogicalRepCtxStruct>();
    size = MAXALIGN(size);
    /* (the int GUC is converted to the Size parameter) */
    size = add_size(
        size,
        mul_size(
            max_logical_replication_workers as Size,
            size_of::<LogicalRepWorker>(),
        ),
    );
    /* (the Size is converted to the ssize_t field) */
    ShmemRequestStruct!(
        name: c"Logical Replication Launcher Data".as_ptr(),
        size: size as isize,
        ptr: (&raw mut LogicalRepCtx).cast::<*mut c_void>(),
    );
}

/*
 * ApplyLauncherRegister
 *		Register a background worker running the logical replication launcher.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ApplyLauncherRegister() {
    /* uninitialized in the C; the memset below zeroes it */
    let mut bgw: BackgroundWorker = zeroed();

    /*
     * The logical replication launcher is disabled during binary upgrades, to
     * prevent logical replication workers from running on the source cluster.
     * That could cause replication origins to move forward after having been
     * copied to the target cluster, potentially creating conflicts with the
     * copied data files.
     */
    if max_logical_replication_workers == 0 || IsBinaryUpgrade {
        return;
    }

    memset(
        (&raw mut bgw).cast::<c_void>(),
        0,
        size_of::<BackgroundWorker>(),
    );
    bgw.bgw_flags = BGWORKER_SHMEM_ACCESS | BGWORKER_BACKEND_DATABASE_CONNECTION;
    bgw.bgw_start_time = BgWorkerStart_RecoveryFinished;
    snprintf!(
        bgw.bgw_library_name.as_mut_ptr(),
        MAXPGPATH as usize,
        "postgres"
    );
    snprintf!(
        bgw.bgw_function_name.as_mut_ptr(),
        BGW_MAXLEN as usize,
        "ApplyLauncherMain"
    );
    snprintf!(
        bgw.bgw_name.as_mut_ptr(),
        BGW_MAXLEN as usize,
        "logical replication launcher"
    );
    snprintf!(
        bgw.bgw_type.as_mut_ptr(),
        BGW_MAXLEN as usize,
        "logical replication launcher"
    );
    bgw.bgw_restart_time = 5;
    bgw.bgw_notify_pid = 0;
    bgw.bgw_main_arg = 0 as Datum;

    RegisterBackgroundWorker(&raw mut bgw);
}

/*
 * ApplyLauncherShmemInit
 *		Initialize replication launcher shared memory
 */
unsafe extern "C" fn ApplyLauncherShmemInit(_arg: *mut c_void) {
    let mut slot: c_int;

    (*LogicalRepCtx).last_start_dsa = DSA_HANDLE_INVALID;
    (*LogicalRepCtx).last_start_dsh = DSHASH_HANDLE_INVALID;

    /* Initialize memory and spin locks for each worker slot. */
    slot = 0;
    while slot < max_logical_replication_workers {
        let worker: *mut LogicalRepWorker = logical_rep_worker(slot);

        memset(worker.cast::<c_void>(), 0, size_of::<LogicalRepWorker>());
        SpinLockInit(&raw mut (*worker).relmutex);
        slot += 1;
    }
}

/*
 * Initialize or attach to the dynamic shared hash table that stores the
 * last-start times, if not already done.
 * This must be called before accessing the table.
 */
unsafe fn logicalrep_launcher_attach_dshmem() {
    let oldcontext: MemoryContext;

    /* Quick exit if we already did this. */
    if (*LogicalRepCtx).last_start_dsh != DSHASH_HANDLE_INVALID && !last_start_times.is_null() {
        return;
    }

    /* Otherwise, use a lock to ensure only one process creates the table. */
    LWLockAcquire(LogicalRepWorkerLock(), LW_EXCLUSIVE);

    /* Be sure any local memory allocated by DSA routines is persistent. */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);

    if (*LogicalRepCtx).last_start_dsh == DSHASH_HANDLE_INVALID {
        /* Initialize dynamic shared hash table for last-start times. */
        last_start_times_dsa = dsa_create(LWTRANCHE_LAUNCHER_DSA as c_int);
        dsa_pin(last_start_times_dsa);
        dsa_pin_mapping(last_start_times_dsa);
        last_start_times = dshash_create(last_start_times_dsa, &raw const dsh_params, null_mut());

        /* Store handles in shared memory for other backends to use. */
        (*LogicalRepCtx).last_start_dsa = dsa_get_handle(last_start_times_dsa);
        (*LogicalRepCtx).last_start_dsh = dshash_get_hash_table_handle(last_start_times);
    } else if last_start_times.is_null() {
        /* Attach to existing dynamic shared hash table. */
        last_start_times_dsa = dsa_attach((*LogicalRepCtx).last_start_dsa);
        dsa_pin_mapping(last_start_times_dsa);
        last_start_times = dshash_attach(
            last_start_times_dsa,
            &raw const dsh_params,
            (*LogicalRepCtx).last_start_dsh,
            null_mut(),
        );
    }

    MemoryContextSwitchTo(oldcontext);
    LWLockRelease(LogicalRepWorkerLock());
}

/*
 * Set the last-start time for the subscription.
 */
unsafe fn ApplyLauncherSetWorkerStartTime(subid: Oid, start_time: TimestampTz) {
    let entry: *mut LauncherLastStartTimesEntry;
    let mut found: bool = false; /* uninitialized in the C */

    logicalrep_launcher_attach_dshmem();

    entry = dshash_find_or_insert(
        last_start_times,
        (&raw const subid).cast::<c_void>(),
        &raw mut found,
    )
    .cast::<LauncherLastStartTimesEntry>();
    (*entry).last_start_time = start_time;
    dshash_release_lock(last_start_times, entry.cast::<c_void>());
}

/*
 * Return the last-start time for the subscription, or 0 if there isn't one.
 */
unsafe fn ApplyLauncherGetWorkerStartTime(subid: Oid) -> TimestampTz {
    let entry: *mut LauncherLastStartTimesEntry;
    let ret: TimestampTz;

    logicalrep_launcher_attach_dshmem();

    entry = dshash_find(last_start_times, (&raw const subid).cast::<c_void>(), false)
        .cast::<LauncherLastStartTimesEntry>();
    if entry.is_null() {
        return 0;
    }

    ret = (*entry).last_start_time;
    dshash_release_lock(last_start_times, entry.cast::<c_void>());

    ret
}

/*
 * Remove the last-start-time entry for the subscription, if one exists.
 *
 * This has two use-cases: to remove the entry related to a subscription
 * that's been deleted or disabled (just to avoid leaking shared memory),
 * and to allow immediate restart of an apply worker that has exited
 * due to subscription parameter changes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ApplyLauncherForgetWorkerStartTime(subid: Oid) {
    logicalrep_launcher_attach_dshmem();

    let _ = dshash_delete_key(last_start_times, (&raw const subid).cast::<c_void>());
}

/*
 * Wakeup the launcher on commit if requested.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_ApplyLauncher(isCommit: bool) {
    if isCommit {
        if on_commit_launcher_wakeup {
            ApplyLauncherWakeup();
        }
    }

    on_commit_launcher_wakeup = false;
}

/*
 * Request wakeup of the launcher on commit of the transaction.
 *
 * This is used to send launcher signal to stop sleeping and process the
 * subscriptions when current transaction commits. Should be used when new
 * tuple was added to the pg_subscription catalog.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ApplyLauncherWakeupAtCommit() {
    if !on_commit_launcher_wakeup {
        on_commit_launcher_wakeup = true;
    }
}

/*
 * Wakeup the launcher immediately.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ApplyLauncherWakeup() {
    if (*LogicalRepCtx).launcher_pid != 0 {
        kill((*LogicalRepCtx).launcher_pid, SIGUSR1);
    }
}

/*
 * Main loop for the apply launcher process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ApplyLauncherMain(_main_arg: Datum) {
    pg_func!(ApplyLauncherMain);
    let mut retained_dbids: *mut List;

    ereport!(
        DEBUG1,
        errmsg_internal!("logical replication launcher started")
    );

    before_shmem_exit(Some(logicalrep_launcher_onexit), 0 as Datum);

    Assert!((*LogicalRepCtx).launcher_pid == 0);
    (*LogicalRepCtx).launcher_pid = MyProcPid;

    /* Establish signal handlers. */
    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload));
    BackgroundWorkerUnblockSignals();

    /*
     * Establish connection to nailed catalogs (we only ever access
     * pg_subscription).
     */
    BackgroundWorkerInitializeConnection(null(), null(), 0);

    /*
     * Databases with actively-retaining subscriptions as of the previous
     * cycle. Local memory only, so every such database counts as new after a
     * launcher restart, resetting the slot's xmin once at startup.
     */
    retained_dbids = NIL;

    /*
     * Acquire the conflict detection slot at startup to ensure it can be
     * dropped if no longer needed after a restart.
     */
    let _ = acquire_conflict_slot_if_exists();

    /* Enter main loop */
    loop {
        let rc: c_int;
        let sublist: *mut List;
        let mut lc: *mut ListCell;
        let subctx: MemoryContext;
        let oldctx: MemoryContext;
        let mut wait_time: c_long = DEFAULT_NAPTIME_PER_CYCLE;
        let mut can_update_xmin: bool = true;
        let mut retain_dead_tuples: bool = false;
        let mut reset_done: bool = false;
        let mut xmin: TransactionId = InvalidTransactionId;
        let mut current_dbids: *mut List = NIL;

        CHECK_FOR_INTERRUPTS();

        /* Use temporary context to avoid leaking memory across cycles. */
        subctx = AllocSetContextCreate(
            TopMemoryContext,
            c"Logical Replication Launcher sublist",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        oldctx = MemoryContextSwitchTo(subctx);

        /*
         * Start any missing workers for enabled subscriptions.
         *
         * Also, during the iteration through all subscriptions, we compute
         * the minimum XID required to protect deleted tuples for conflict
         * detection if one of the subscription enables retain_dead_tuples
         * option.
         */
        sublist = get_subscription_list();
        foreach!(lc, sublist, {
            let sub: *mut Subscription = (*lfirst(lc)).cast::<Subscription>();
            let w: *mut LogicalRepWorker;
            let last_start: TimestampTz;
            let now: TimestampTz;
            let mut elapsed: c_long = 0; /* uninitialized in the C */

            if (*sub).retaindeadtuples {
                retain_dead_tuples = true;

                /*
                 * Create a (physical) replication slot to retain information
                 * necessary for conflict detection such as dead tuples,
                 * commit timestamps, and origins.
                 *
                 * The slot is created before starting the apply worker to
                 * prevent the worker from unnecessarily maintaining its
                 * oldest_nonremovable_xid.
                 *
                 * The slot is created even for a disabled subscription to
                 * ensure that conflict-related information is available when
                 * applying remote changes that occurred before the
                 * subscription was enabled.
                 */
                CreateConflictDetectionSlot();

                if (*sub).retentionactive {
                    /* Remember the retained databases for the next cycle. */
                    current_dbids = list_append_unique_oid(current_dbids, (*sub).dbid);

                    /*
                     * Can't advance xmin of the slot unless all the
                     * subscriptions actively retaining dead tuples are
                     * enabled. This is required to ensure that we don't
                     * advance the xmin of CONFLICT_DETECTION_SLOT if one of
                     * the subscriptions is not enabled. Otherwise, we won't
                     * be able to detect conflicts reliably for such a
                     * subscription even though it has set the
                     * retain_dead_tuples option.
                     */
                    can_update_xmin &= (*sub).enabled;

                    /*
                     * A retaining apply worker starts with the slot's xmin as
                     * its oldest_nonremovable_xid (see
                     * logicalrep_worker_launch()), so a database whose oldest
                     * active transaction ID precedes that xmin would trip the
                     * assertion in get_candidate_xid(). Reset the xmin before
                     * starting the worker, which also seeds it on the first
                     * cycle. The set of retained databases is keyed on
                     * subretentionactive, so a subscription resuming
                     * retention is also treated as a new arrival. One call
                     * per cycle is enough, as a single reset covers all such
                     * databases.
                     */
                    if !reset_done
                        && (!TransactionIdIsValid((*MyReplicationSlot).data.xmin)
                            || !list_member_oid(retained_dbids, (*sub).dbid))
                    {
                        reset_conflict_slot_xmin_to_safe_horizon();
                        reset_done = true;
                    }
                }
            }

            if !(*sub).enabled {
                continue;
            }

            LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);
            w = logicalrep_worker_find(WORKERTYPE_APPLY, (*sub).oid, InvalidOid, false);

            /*
             * Compute the minimum xmin required to protect dead tuples
             * required for conflict detection among all running apply
             * workers.
             */
            can_update_xmin =
                can_update_xmin && collect_min_nonremovable_xid(sub, w, &raw mut xmin);

            LWLockRelease(LogicalRepWorkerLock());

            if !w.is_null() {
                continue; /* worker is running already */
            }

            /*
             * If the worker is eligible to start now, launch it.  Otherwise,
             * adjust wait_time so that we'll wake up as soon as it can be
             * started.
             *
             * Each subscription's apply worker can only be restarted once per
             * wal_retrieve_retry_interval, so that errors do not cause us to
             * repeatedly restart the worker as fast as possible.  In cases
             * where a restart is expected (e.g., subscription parameter
             * changes), another process should remove the last-start entry
             * for the subscription so that the worker can be restarted
             * without waiting for wal_retrieve_retry_interval to elapse.
             */
            last_start = ApplyLauncherGetWorkerStartTime((*sub).oid);
            now = GetCurrentTimestamp();
            /* (the int GUC is converted to long for the comparison) */
            if last_start == 0 || {
                elapsed = TimestampDifferenceMilliseconds(last_start, now);
                elapsed >= wal_retrieve_retry_interval as c_long
            } {
                ApplyLauncherSetWorkerStartTime((*sub).oid, now);
                if !logicalrep_worker_launch(
                    WORKERTYPE_APPLY,
                    (*sub).dbid,
                    (*sub).oid,
                    (*sub).name,
                    (*sub).owner,
                    InvalidOid,
                    DSM_HANDLE_INVALID,
                    (*sub).retaindeadtuples && (*sub).retentionactive,
                ) {
                    /*
                     * We get here either if we failed to launch a worker
                     * (perhaps for resource-exhaustion reasons) or if we
                     * launched one but it immediately quit.  Either way, it
                     * seems appropriate to try again after
                     * wal_retrieve_retry_interval.
                     */
                    /* (Min of long and int: the int is converted to long) */
                    wait_time = Min(wait_time, wal_retrieve_retry_interval as c_long);
                }
            } else {
                /* (int - long is computed in long) */
                wait_time = Min(
                    wait_time,
                    (wal_retrieve_retry_interval as c_long).wrapping_sub(elapsed),
                );
            }
        });

        /*
         * Drop the CONFLICT_DETECTION_SLOT slot if there is no subscription
         * that requires us to retain dead tuples. Otherwise, if required,
         * advance the slot's xmin to protect dead tuples required for the
         * conflict detection.
         *
         * Additionally, if all apply workers for subscriptions with
         * retain_dead_tuples enabled have requested to stop retention, the
         * slot's xmin will be set to InvalidTransactionId allowing the
         * removal of dead tuples.
         */
        if !MyReplicationSlot.is_null() {
            if !retain_dead_tuples {
                ReplicationSlotDropAcquired(false);
            } else if can_update_xmin {
                update_conflict_slot_xmin(xmin);
            }
        }

        /* Switch back to original memory context. */
        MemoryContextSwitchTo(oldctx);

        /*
         * Remember the current set of retained databases for the next cycle,
         * in long-lived memory.
         */
        list_free(retained_dbids);
        retained_dbids = list_copy(current_dbids);

        /* Clean the temporary memory. */
        MemoryContextDelete(subctx);

        /* Wait for more work. */
        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            wait_time,
            WAIT_EVENT_LOGICAL_LAUNCHER_MAIN as uint32,
        );

        if (rc & WL_LATCH_SET) != 0 {
            ResetLatch(MyLatch);
            CHECK_FOR_INTERRUPTS();
        }

        if read_volatile(&raw const ConfigReloadPending) != 0 {
            write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
            ProcessConfigFile(PGC_SIGHUP);
        }
    }

    /* Not reachable */
}

/*
 * Determine the minimum non-removable transaction ID required for conflict
 * detection, accumulating the contribution of the given subscription in
 * *xmin. Subscriptions that are not actively retaining conflict information
 * are ignored.
 *
 * Returns false if the slot's xmin cannot be advanced in this cycle, which is
 * the case when the apply worker is not running (worker is NULL) or does not
 * yet hold a valid oldest_nonremovable_xid.
 *
 * The caller must hold LogicalRepWorkerLock, to prevent accessing invalid
 * worker data in scenarios where a worker might exit and reset its state
 * concurrently.
 */
unsafe fn collect_min_nonremovable_xid(
    sub: *mut Subscription,
    worker: *mut LogicalRepWorker,
    xmin: *mut TransactionId,
) -> bool {
    let mut nonremovable_xid: TransactionId = InvalidTransactionId;

    /* Skip subscriptions that are not actively retaining dead tuples */
    if !(*sub).retaindeadtuples || !(*sub).retentionactive {
        return true;
    }

    /*
     * The replication slot for conflict detection must be created before the
     * worker starts.
     */
    Assert!(!MyReplicationSlot.is_null());

    if !worker.is_null() {
        SpinLockAcquire(&raw mut (*worker).relmutex);
        nonremovable_xid = (*worker).oldest_nonremovable_xid;
        SpinLockRelease(&raw mut (*worker).relmutex);
    }

    /*
     * Skip the xmin update if the apply worker's oldest_nonremovable_xid is
     * invalid, or if the worker is not running (worker is NULL).
     *
     * Although this function proceeds only when retentionactive is true,
     * worker's oldest_nonremovable_xid being invalid can still happen when
     * the worker has stopped retention after the launcher fetched
     * retentionactive, or when the worker recently enabled retention but
     * hasn't restarted yet and the XID is still invalid. In either case, it's
     * unnecessary to update the slot's xmin in this cycle.
     */
    if !TransactionIdIsValid(nonremovable_xid) {
        return false;
    }

    if !TransactionIdIsValid(*xmin) || TransactionIdPrecedes(nonremovable_xid, *xmin) {
        *xmin = nonremovable_xid;
    }

    true
}

/*
 * Acquire the replication slot used to retain information for conflict
 * detection, if it exists.
 *
 * Return true if successfully acquired, otherwise return false.
 */
unsafe fn acquire_conflict_slot_if_exists() -> bool {
    if SearchNamedReplicationSlot(CONFLICT_DETECTION_SLOT.as_ptr(), true).is_null() {
        return false;
    }

    ReplicationSlotAcquire(CONFLICT_DETECTION_SLOT.as_ptr(), true, false);
    true
}

/*
 * Update the xmin the replication slot used to retain information required
 * for conflict detection.
 */
unsafe fn update_conflict_slot_xmin(new_xmin: TransactionId) {
    pg_func!(update_conflict_slot_xmin);
    Assert!(!MyReplicationSlot.is_null());
    Assert!(
        !TransactionIdIsValid(new_xmin)
            || TransactionIdPrecedesOrEquals((*MyReplicationSlot).data.xmin, new_xmin)
    );

    /* Return if the xmin value of the slot cannot be updated */
    if TransactionIdEquals((*MyReplicationSlot).data.xmin, new_xmin) {
        return;
    }

    SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);
    (*MyReplicationSlot).effective_xmin = new_xmin;
    (*MyReplicationSlot).data.xmin = new_xmin;
    SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);

    elog!(DEBUG1, "updated xmin: %u", (*MyReplicationSlot).data.xmin);

    ReplicationSlotMarkDirty();
    ReplicationSlotsComputeRequiredXmin(false);

    /*
     * Like PhysicalConfirmReceivedLocation(), do not save slot information
     * each time. This is acceptable because all concurrent transactions on
     * the publisher that require the data preceding the slot's xmin should
     * have already been applied and flushed on the subscriber before the xmin
     * is advanced. So, even if the slot's xmin regresses after a restart, it
     * will be advanced again in the next cycle. Therefore, no data required
     * for conflict detection will be prematurely removed.
     */
    /* return; */
}

/*
 * Reset the xmin of the conflict detection slot to the cluster-wide safe
 * decoding horizon, which accounts for all running transactions and is
 * therefore safe for an apply worker in any database. Called when the slot is
 * created and when a database newly needs retention.
 *
 * The xmin is left unchanged if it is already at or before the horizon.
 */
unsafe fn reset_conflict_slot_xmin_to_safe_horizon() {
    pg_func!(reset_conflict_slot_xmin_to_safe_horizon);
    let xmin_horizon: TransactionId;
    let old_xmin: TransactionId;

    Assert!(!MyReplicationSlot.is_null());

    LWLockAcquire(ReplicationSlotControlLock(), LW_EXCLUSIVE);
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    xmin_horizon = GetOldestSafeDecodingTransactionId(false);
    old_xmin = (*MyReplicationSlot).data.xmin;

    /*
     * Nothing to do if the current xmin is valid and not newer than the
     * horizon. The xmin must not be advanced here, as advancing is only safe
     * once the apply workers confirm that all concurrent transactions have
     * been applied. Regressing it only retains more than necessary, and the
     * workers will advance it again in later cycles.
     */
    if TransactionIdIsValid(old_xmin) && TransactionIdPrecedesOrEquals(old_xmin, xmin_horizon) {
        LWLockRelease(ProcArrayLock());
        LWLockRelease(ReplicationSlotControlLock());
        return;
    }

    SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);
    (*MyReplicationSlot).effective_xmin = xmin_horizon;
    (*MyReplicationSlot).data.xmin = xmin_horizon;
    SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);

    elog!(
        DEBUG1,
        "reset conflict detection slot's xmin to %u",
        xmin_horizon
    );

    ReplicationSlotsComputeRequiredXmin(true);

    LWLockRelease(ProcArrayLock());
    LWLockRelease(ReplicationSlotControlLock());

    /* Write this slot to disk */
    ReplicationSlotMarkDirty();
    ReplicationSlotSave();
}

/*
 * Create and acquire the replication slot used to retain information for
 * conflict detection, if not yet.
 *
 * A physical slot is enough, as no logical decoding is going to be performed
 * through it.  In fact, the slot will only be used through its xmin horizon
 * to prevent the removal of dead tuples and commit timestamp data required by
 * subscriptions with retain_dead_tuples enabled in any database.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateConflictDetectionSlot() {
    pg_func!(CreateConflictDetectionSlot);
    /* Exit early, if the replication slot is already created and acquired */
    if !MyReplicationSlot.is_null() {
        return;
    }

    ereport!(LOG, errmsg!("creating replication conflict detection slot"));

    ReplicationSlotCreate(
        CONFLICT_DETECTION_SLOT.as_ptr(),
        false,
        RS_PERSISTENT,
        false,
        false,
        false,
        false,
    );

    reset_conflict_slot_xmin_to_safe_horizon();
}

/*
 * Is current process the logical replication launcher?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsLogicalLauncher() -> bool {
    (*LogicalRepCtx).launcher_pid == MyProcPid
}

/*
 * Return the pid of the leader apply worker if the given pid is the pid of a
 * parallel apply worker, otherwise, return InvalidPid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLeaderApplyWorkerPid(pid: pid_t) -> pid_t {
    let mut leader_pid: c_int = InvalidPid;
    let mut i: c_int;

    LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

    i = 0;
    while i < max_logical_replication_workers {
        let w: *mut LogicalRepWorker = logical_rep_worker(i);

        if isParallelApplyWorker(w) && !(*w).proc_.is_null() && pid == (*(*w).proc_).pid {
            leader_pid = (*w).leader_pid;
            break;
        }
        i += 1;
    }

    LWLockRelease(LogicalRepWorkerLock());

    leader_pid
}

/*
 * Returns state of the subscriptions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_subscription(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_stat_get_subscription);
    /* #define PG_STAT_GET_SUBSCRIPTION_COLS	10 */
    const PG_STAT_GET_SUBSCRIPTION_COLS: usize = 10;
    let subid: Oid = if PG_ARGISNULL(fcinfo, 0) {
        InvalidOid
    } else {
        PG_GETARG_OID(fcinfo, 0)
    };
    let mut i: c_int;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo.cast::<ReturnSetInfo>();

    InitMaterializedSRF(fcinfo, 0);

    /* Make sure we get consistent view of the workers. */
    LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

    i = 0;
    while i < max_logical_replication_workers {
        /* for each row */
        let mut values: [Datum; PG_STAT_GET_SUBSCRIPTION_COLS] = [0; PG_STAT_GET_SUBSCRIPTION_COLS];
        let mut nulls: [bool; PG_STAT_GET_SUBSCRIPTION_COLS] =
            [false; PG_STAT_GET_SUBSCRIPTION_COLS];
        let worker_pid: c_int;
        /* uninitialized in the C; the memcpy below fills it */
        let mut worker: LogicalRepWorker = zeroed();

        memcpy(
            (&raw mut worker).cast::<c_void>(),
            logical_rep_worker(i).cast::<c_void>(),
            size_of::<LogicalRepWorker>(),
        );
        if worker.proc_.is_null() || !IsBackendPid((*worker.proc_).pid) {
            i += 1;
            continue;
        }

        if OidIsValid(subid) && worker.subid != subid {
            i += 1;
            continue;
        }

        worker_pid = (*worker.proc_).pid;

        values[0] = ObjectIdGetDatum(worker.subid);
        if isTableSyncWorker(&raw mut worker) {
            values[1] = ObjectIdGetDatum(worker.relid);
        } else {
            nulls[1] = true;
        }
        values[2] = Int32GetDatum(worker_pid);

        if isParallelApplyWorker(&raw mut worker) {
            values[3] = Int32GetDatum(worker.leader_pid);
        } else {
            nulls[3] = true;
        }

        if !XLogRecPtrIsValid(worker.last_lsn) {
            nulls[4] = true;
        } else {
            values[4] = LSNGetDatum(worker.last_lsn);
        }
        if worker.last_send_time == 0 {
            nulls[5] = true;
        } else {
            values[5] = TimestampTzGetDatum(worker.last_send_time);
        }
        if worker.last_recv_time == 0 {
            nulls[6] = true;
        } else {
            values[6] = TimestampTzGetDatum(worker.last_recv_time);
        }
        if !XLogRecPtrIsValid(worker.reply_lsn) {
            nulls[7] = true;
        } else {
            values[7] = LSNGetDatum(worker.reply_lsn);
        }
        if worker.reply_time == 0 {
            nulls[8] = true;
        } else {
            values[8] = TimestampTzGetDatum(worker.reply_time);
        }

        match worker.type_ {
            WORKERTYPE_APPLY => {
                values[9] = CStringGetTextDatum(c"apply".as_ptr());
            }
            WORKERTYPE_PARALLEL_APPLY => {
                values[9] = CStringGetTextDatum(c"parallel apply".as_ptr());
            }
            WORKERTYPE_SEQUENCESYNC => {
                values[9] = CStringGetTextDatum(c"sequence synchronization".as_ptr());
            }
            WORKERTYPE_TABLESYNC => {
                values[9] = CStringGetTextDatum(c"table synchronization".as_ptr());
            }
            WORKERTYPE_UNKNOWN => {
                /* Should never happen. */
                elog!(ERROR, "unknown worker type");
            }
            /* (the C's switch has no default) */
            _ => {}
        }

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );

        /*
         * If only a single subscription was requested, and we found it,
         * break.
         */
        if OidIsValid(subid) {
            break;
        }
        i += 1;
    }

    LWLockRelease(LogicalRepWorkerLock());

    0 as Datum
}
