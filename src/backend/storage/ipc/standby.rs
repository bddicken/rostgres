/*-------------------------------------------------------------------------
 *
 * standby.rs
 *	  Misc functions used in Hot Standby mode.
 *
 *	All functions for handling RM_STANDBY_ID, which relate to
 *	AccessExclusiveLocks and starting snapshots for Hot Standby mode.
 *	Plus conflict recovery processing.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/standby.rs
 *
 * Ported from standby.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * got_standby_deadlock_timeout, got_standby_delay_timeout and
 * got_standby_lock_timeout are volatile sig_atomic_t in the C, because the
 * timeout handlers set them: every access is a read_volatile or a
 * write_volatile, once where the C reads or writes it.
 */

use core::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(InitRecoveryTransactionEnvironment());
pg_check_decl!(ShutdownRecoveryTransactionEnvironment());
pg_check_decl!(LogRecoveryConflict(_, _, _, _, _));
pg_check_decl!(ResolveRecoveryConflictWithSnapshot(_, _, _));
pg_check_decl!(ResolveRecoveryConflictWithSnapshotFullXid(_, _, _));
pg_check_decl!(ResolveRecoveryConflictWithTablespace(_));
pg_check_decl!(ResolveRecoveryConflictWithDatabase(_));
pg_check_decl!(ResolveRecoveryConflictWithLock(_, _));
pg_check_decl!(ResolveRecoveryConflictWithBufferPin());
pg_check_decl!(CheckRecoveryConflictDeadlock());
pg_check_decl!(StandbyDeadLockHandler());
pg_check_decl!(StandbyTimeoutHandler());
pg_check_decl!(StandbyLockTimeoutHandler());
pg_check_decl!(StandbyAcquireAccessExclusiveLock(_, _, _));
pg_check_decl!(StandbyReleaseLockTree(_, _, _));
pg_check_decl!(StandbyReleaseAllLocks());
pg_check_decl!(StandbyReleaseOldLocks(_));
pg_check_decl!(standby_redo(_));
pg_check_decl!(LogStandbySnapshot());
pg_check_decl!(LogAccessExclusiveLock(_, _));
pg_check_decl!(LogAccessExclusiveLockPrepare());
pg_check_decl!(LogStandbyInvalidations(_, _, _));

/* User-settable GUC parameters */
#[unsafe(no_mangle)]
pub static mut max_standby_archive_delay: c_int = 30 * 1000;
#[unsafe(no_mangle)]
pub static mut max_standby_streaming_delay: c_int = 30 * 1000;
#[unsafe(no_mangle)]
pub static mut log_recovery_conflict_waits: bool = false;

/* the GUC variables have the types storage/standby.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_standby_archive_delay,
            &raw mut max_standby_archive_delay,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_standby_streaming_delay,
            &raw mut max_standby_streaming_delay,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::log_recovery_conflict_waits,
            &raw mut log_recovery_conflict_waits,
        ];
    }
};

/*
 * Keep track of all the exclusive locks owned by original transactions.
 * For each known exclusive lock, there is a RecoveryLockEntry in the
 * RecoveryLockHash hash table.  All RecoveryLockEntrys belonging to a
 * given XID are chained together so that we can find them easily.
 * For each original transaction that is known to have any such locks,
 * there is a RecoveryLockXidEntry in the RecoveryLockXidHash hash table,
 * which stores the head of the chain of its locks.
 */
#[repr(C)]
struct RecoveryLockEntry {
    key: xl_standby_lock,         /* hash key: xid, dbOid, relOid */
    next: *mut RecoveryLockEntry, /* chain link */
}

#[repr(C)]
struct RecoveryLockXidEntry {
    xid: TransactionId,           /* hash key -- must be first */
    head: *mut RecoveryLockEntry, /* chain head */
}

/* the layouts of the C's structs (sizeof and offsetof, compiled on arm64) */
const _: () = {
    assert!(size_of::<RecoveryLockEntry>() == 24);
    assert!(offset_of!(RecoveryLockEntry, key) == 0);
    assert!(offset_of!(RecoveryLockEntry, next) == 16);
    assert!(size_of::<RecoveryLockXidEntry>() == 16);
    assert!(offset_of!(RecoveryLockXidEntry, xid) == 0);
    assert!(offset_of!(RecoveryLockXidEntry, head) == 8);
};

static mut RecoveryLockHash: *mut HTAB = null_mut();
static mut RecoveryLockXidHash: *mut HTAB = null_mut();

/* Flags set by timeout handlers */
static mut got_standby_deadlock_timeout: sig_atomic_t = false as sig_atomic_t;
static mut got_standby_delay_timeout: sig_atomic_t = false as sig_atomic_t;
static mut got_standby_lock_timeout: sig_atomic_t = false as sig_atomic_t;

/*
 * InitRecoveryTransactionEnvironment
 *		Initialize tracking of our primary's in-progress transactions.
 *
 * We need to issue shared invalidations and hold locks. Holding locks
 * means others may want to wait on us, so we need to make a lock table
 * vxact entry like a real transaction. We could create and delete
 * lock table entries for each transaction but its simpler just to create
 * one permanent entry and leave it there all the time. Locks are then
 * acquired and released as needed. Yes, this means you can see the
 * Startup process in pg_locks once we have run this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitRecoveryTransactionEnvironment() {
    /* uninitialized in the C */
    let mut vxid: VirtualTransactionId = zeroed();
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

    Assert!(RecoveryLockHash.is_null()); /* don't run this twice */

    /*
     * Initialize the hash tables for tracking the locks held by each
     * transaction.
     */
    (*hash_ctl.as_mut_ptr()).keysize = size_of::<xl_standby_lock>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<RecoveryLockEntry>();
    RecoveryLockHash = hash_create(
        c"RecoveryLockHash".as_ptr(),
        64,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS,
    );
    (*hash_ctl.as_mut_ptr()).keysize = size_of::<TransactionId>();
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<RecoveryLockXidEntry>();
    RecoveryLockXidHash = hash_create(
        c"RecoveryLockXidHash".as_ptr(),
        64,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS,
    );

    /*
     * Initialize shared invalidation management for Startup process, being
     * careful to register ourselves as a sendOnly process so we don't need to
     * read messages, nor will we get signaled when the queue starts filling
     * up.
     */
    SharedInvalBackendInit(true);

    /*
     * Lock a virtual transaction id for Startup process.
     *
     * We need to do GetNextLocalTransactionId() because
     * SharedInvalBackendInit() leaves localTransactionId invalid and the lock
     * manager doesn't like that at all.
     *
     * Note that we don't need to run XactLockTableInsert() because nobody
     * needs to wait on xids. That sounds a little strange, but table locks
     * are held by vxids and row level locks are held by xids. All queries
     * hold AccessShareLocks so never block while we write or lock new rows.
     */
    (*MyProc).vxid.procNumber = MyProcNumber;
    vxid.procNumber = MyProcNumber;
    vxid.localTransactionId = GetNextLocalTransactionId();
    VirtualXactLockTableInsert(vxid);

    standbyState = STANDBY_INITIALIZED;
}

/*
 * ShutdownRecoveryTransactionEnvironment
 *		Shut down transaction tracking
 *
 * Prepare to switch from hot standby mode to normal operation. Shut down
 * recovery-time transaction tracking.
 *
 * This must be called even in shutdown of startup process if transaction
 * tracking has been initialized. Otherwise some locks the tracked
 * transactions were holding will not be released and may interfere with
 * the processes still running (but will exit soon later) at the exit of
 * startup process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShutdownRecoveryTransactionEnvironment() {
    /*
     * Do nothing if RecoveryLockHash is NULL because that means that
     * transaction tracking has not yet been initialized or has already been
     * shut down.  This makes it safe to have possibly-redundant calls of this
     * function during process exit.
     */
    if RecoveryLockHash.is_null() {
        return;
    }

    /* Mark all tracked in-progress transactions as finished. */
    ExpireAllKnownAssignedTransactionIds();

    /* Release all locks the tracked transactions were holding */
    StandbyReleaseAllLocks();

    /* Destroy the lock hash tables. */
    hash_destroy(RecoveryLockHash);
    hash_destroy(RecoveryLockXidHash);
    RecoveryLockHash = null_mut();
    RecoveryLockXidHash = null_mut();

    /* Cleanup our VirtualTransaction */
    VirtualXactLockTableCleanup();
}

/*
 * -----------------------------------------------------
 *		Standby wait timers and backend cancel logic
 * -----------------------------------------------------
 */

/*
 * Determine the cutoff time at which we want to start canceling conflicting
 * transactions.  Returns zero (a time safely in the past) if we are willing
 * to wait forever.
 */
unsafe fn GetStandbyLimitTime() -> TimestampTz {
    let mut rtime: TimestampTz = 0;
    let mut fromStream: bool = false;

    /*
     * The cutoff time is the last WAL data receipt time plus the appropriate
     * delay variable.  Delay of -1 means wait forever.
     */
    GetXLogReceiptTime(&raw mut rtime, &raw mut fromStream);
    if fromStream {
        if max_standby_streaming_delay < 0 {
            return 0; /* wait forever */
        }
        TimestampTzPlusMilliseconds(rtime, max_standby_streaming_delay as int64)
    } else {
        if max_standby_archive_delay < 0 {
            return 0; /* wait forever */
        }
        TimestampTzPlusMilliseconds(rtime, max_standby_archive_delay as int64)
    }
}

const STANDBY_INITIAL_WAIT_US: c_int = 1000;
static mut standbyWait_us: c_int = STANDBY_INITIAL_WAIT_US;

/*
 * Standby wait logic for ResolveRecoveryConflictWithVirtualXIDs.
 * We wait here for a while then return. If we decide we can't wait any
 * more then we return true, if we can wait some more return false.
 */
unsafe fn WaitExceedsMaxStandbyDelay(wait_event_info: uint32) -> bool {
    let ltime: TimestampTz;

    CHECK_FOR_INTERRUPTS();

    /* Are we past the limit time? */
    ltime = GetStandbyLimitTime();
    if ltime != 0 && GetCurrentTimestamp() >= ltime {
        return true;
    }

    /*
     * Sleep a bit (this is essential to avoid busy-waiting).
     */
    pgstat_report_wait_start(wait_event_info);
    pg_usleep(standbyWait_us as c_long);
    pgstat_report_wait_end();

    /*
     * Progressively increase the sleep times, but not to more than 1s, since
     * pg_usleep isn't interruptible on some platforms.
     */
    /* at most 1000000 before the doubling: the product fits an int */
    standbyWait_us *= 2;
    if standbyWait_us > 1000000 {
        standbyWait_us = 1000000;
    }

    false
}

/*
 * Log the recovery conflict.
 *
 * wait_start is the timestamp when the caller started to wait.
 * now is the timestamp when this function has been called.
 * wait_list is the list of virtual transaction ids assigned to
 * conflicting processes. still_waiting indicates whether
 * the startup process is still waiting for the recovery conflict
 * to be resolved or not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogRecoveryConflict(
    reason: RecoveryConflictReason,
    wait_start: TimestampTz,
    now: TimestampTz,
    wait_list: *mut VirtualTransactionId,
    still_waiting: bool,
) {
    pg_func!(LogRecoveryConflict);
    let mut secs: c_long = 0;
    let mut usecs: c_int = 0;
    let msecs: c_long;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut nprocs: c_int = 0;

    /*
     * There must be no conflicting processes when the recovery conflict has
     * already been resolved.
     */
    Assert!(still_waiting || wait_list.is_null());

    TimestampDifference(wait_start, now, &raw mut secs, &raw mut usecs);
    /* long arithmetic on a time difference: wraps as under -fwrapv */
    msecs = secs
        .wrapping_mul(1000)
        .wrapping_add((usecs / 1000) as c_long);
    usecs %= 1000;

    if !wait_list.is_null() {
        let mut vxids: *mut VirtualTransactionId;

        /* Construct a string of list of the conflicting processes */
        vxids = wait_list;
        while VirtualTransactionIdIsValid(*vxids) {
            let proc_: *mut PGPROC = ProcNumberGetProc((*vxids).procNumber);

            /* proc can be NULL if the target backend is not active */
            if !proc_.is_null() {
                if nprocs == 0 {
                    initStringInfo(buf.as_mut_ptr());
                    appendStringInfo!(buf.as_mut_ptr(), "%d", (*proc_).pid);
                } else {
                    appendStringInfo!(buf.as_mut_ptr(), ", %d", (*proc_).pid);
                }

                /* bounded by the length of the wait list */
                nprocs += 1;
            }

            vxids = vxids.add(1);
        }
    }

    /*
     * If wait_list is specified, report the list of PIDs of active
     * conflicting backends in a detail message. Note that if all the backends
     * in the list are not active, no detail message is logged.
     */
    if still_waiting {
        ereport!(
            LOG,
            errmsg!(
                "recovery still waiting after %ld.%03d ms: %s",
                msecs,
                usecs,
                get_recovery_conflict_desc(reason)
            ),
            if nprocs > 0 {
                errdetail_log_plural!(
                    "Conflicting process: %s.",
                    "Conflicting processes: %s.",
                    nprocs as c_ulong,
                    (*buf.as_ptr()).data
                )
            } else {
                0
            }
        );
    } else {
        ereport!(
            LOG,
            errmsg!(
                "recovery finished waiting after %ld.%03d ms: %s",
                msecs,
                usecs,
                get_recovery_conflict_desc(reason)
            )
        );
    }

    if nprocs > 0 {
        pfree((*buf.as_ptr()).data as *mut c_void);
    }
}

/*
 * This is the main executioner for any query backend that conflicts with
 * recovery processing. Judgement has already been passed on it within
 * a specific rmgr. Here we just issue the orders to the procs. The procs
 * then throw the required error as instructed.
 *
 * If report_waiting is true, "waiting" is reported in PS display and the
 * wait for recovery conflict is reported in the log, if necessary. If
 * the caller is responsible for reporting them, report_waiting should be
 * false. Otherwise, both the caller and this function report the same
 * thing unexpectedly.
 */
unsafe fn ResolveRecoveryConflictWithVirtualXIDs(
    mut waitlist: *mut VirtualTransactionId,
    reason: RecoveryConflictReason,
    wait_event_info: uint32,
    report_waiting: bool,
) {
    let mut waitStart: TimestampTz = 0;
    let mut waiting: bool = false;
    let mut logged_recovery_conflict: bool = false;

    /* Fast exit, to avoid a kernel call if there's no work to be done. */
    if !VirtualTransactionIdIsValid(*waitlist) {
        return;
    }

    /* Set the wait start timestamp for reporting */
    if report_waiting && (log_recovery_conflict_waits || update_process_title) {
        waitStart = GetCurrentTimestamp();
    }

    while VirtualTransactionIdIsValid(*waitlist) {
        /* reset standbyWait_us for each xact we wait for */
        standbyWait_us = STANDBY_INITIAL_WAIT_US;

        /* wait until the virtual xid is gone */
        while !VirtualXactLock(*waitlist, false) {
            /* Is it time to kill it? */
            if WaitExceedsMaxStandbyDelay(wait_event_info) {
                let signaled: bool;

                /*
                 * Now find out who to throw out of the balloon.
                 */
                Assert!(VirtualTransactionIdIsValid(*waitlist));
                signaled = SignalRecoveryConflictWithVirtualXID(*waitlist, reason);

                /*
                 * Wait a little bit for it to die so that we avoid flooding
                 * an unresponsive backend when system is heavily loaded.
                 */
                if signaled {
                    pg_usleep(5000 as c_long);
                }
            }

            if waitStart != 0 && (!logged_recovery_conflict || !waiting) {
                let mut now: TimestampTz = 0;
                let maybe_log_conflict: bool;
                let maybe_update_title: bool;

                maybe_log_conflict = log_recovery_conflict_waits && !logged_recovery_conflict;
                maybe_update_title = update_process_title && !waiting;

                /* Get the current timestamp if not report yet */
                if maybe_log_conflict || maybe_update_title {
                    now = GetCurrentTimestamp();
                }

                /*
                 * Report via ps if we have been waiting for more than 500
                 * msec (should that be configurable?)
                 */
                if maybe_update_title && TimestampDifferenceExceeds(waitStart, now, 500) {
                    set_ps_display_suffix(c"waiting".as_ptr());
                    waiting = true;
                }

                /*
                 * Emit the log message if the startup process is waiting
                 * longer than deadlock_timeout for recovery conflict.
                 */
                if maybe_log_conflict && TimestampDifferenceExceeds(waitStart, now, DeadlockTimeout)
                {
                    LogRecoveryConflict(reason, waitStart, now, waitlist, true);
                    logged_recovery_conflict = true;
                }
            }
        }

        /* The virtual transaction is gone now, wait for the next one */
        waitlist = waitlist.add(1);
    }

    /*
     * Emit the log message if recovery conflict was resolved but the startup
     * process waited longer than deadlock_timeout for it.
     */
    if logged_recovery_conflict {
        LogRecoveryConflict(reason, waitStart, GetCurrentTimestamp(), null_mut(), false);
    }

    /* reset ps display to remove the suffix if we added one */
    if waiting {
        set_ps_display_remove_suffix();
    }
}

/*
 * Generate whatever recovery conflicts are needed to eliminate snapshots that
 * might see XIDs <= snapshotConflictHorizon as still running.
 *
 * snapshotConflictHorizon cutoffs are our standard approach to generating
 * granular recovery conflicts.  Note that InvalidTransactionId values are
 * interpreted as "definitely don't need any conflicts" here, which is a
 * general convention that WAL records can (and often do) depend on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResolveRecoveryConflictWithSnapshot(
    snapshotConflictHorizon: TransactionId,
    isCatalogRel: bool,
    locator: RelFileLocator,
) {
    let backends: *mut VirtualTransactionId;

    /*
     * If we get passed InvalidTransactionId then we do nothing (no conflict).
     *
     * This can happen whenever the changes in the WAL record do not affect
     * visibility on a standby. For example: a record that only freezes an
     * xmax from a locker.
     *
     * It's also quite common with records generated during index deletion
     * (original execution of the deletion can reason that a recovery conflict
     * which is sufficient for the deletion operation must take place before
     * replay of the deletion record itself).
     */
    if !TransactionIdIsValid(snapshotConflictHorizon) {
        return;
    }

    Assert!(TransactionIdIsNormal(snapshotConflictHorizon));
    backends = GetConflictingVirtualXIDs(snapshotConflictHorizon, locator.dbOid);
    ResolveRecoveryConflictWithVirtualXIDs(
        backends,
        RECOVERY_CONFLICT_SNAPSHOT,
        WAIT_EVENT_RECOVERY_CONFLICT_SNAPSHOT as uint32,
        true,
    );

    /*
     * Note that WaitExceedsMaxStandbyDelay() is not taken into account here
     * (as opposed to ResolveRecoveryConflictWithVirtualXIDs() above). That
     * seems OK, given that this kind of conflict should not normally be
     * reached, e.g. due to using a physical replication slot.
     */
    if IsLogicalDecodingEnabled() && isCatalogRel {
        InvalidateObsoleteReplicationSlots(
            RS_INVAL_HORIZON as uint32,
            0,
            locator.dbOid,
            snapshotConflictHorizon,
        );
    }
}

/*
 * Variant of ResolveRecoveryConflictWithSnapshot that works with
 * FullTransactionId values
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResolveRecoveryConflictWithSnapshotFullXid(
    snapshotConflictHorizon: FullTransactionId,
    isCatalogRel: bool,
    locator: RelFileLocator,
) {
    /*
     * ResolveRecoveryConflictWithSnapshot operates on 32-bit TransactionIds,
     * so truncate the logged FullTransactionId.  If the logged value is very
     * old, so that XID wrap-around already happened on it, there can't be any
     * snapshots that still see it.
     */
    let nextXid: FullTransactionId = ReadNextFullTransactionId();
    let diff: uint64;

    /* uint64 subtraction: wraps, as unsigned arithmetic does in C */
    diff = U64FromFullTransactionId(nextXid)
        .wrapping_sub(U64FromFullTransactionId(snapshotConflictHorizon));
    if diff < (MaxTransactionId / 2) as uint64 {
        let truncated: TransactionId;

        truncated = XidFromFullTransactionId(snapshotConflictHorizon);
        ResolveRecoveryConflictWithSnapshot(truncated, isCatalogRel, locator);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResolveRecoveryConflictWithTablespace(tsid: Oid) {
    let temp_file_users: *mut VirtualTransactionId;

    /* tsid is not used by the C either */
    let _ = tsid;

    /*
     * Standby users may be currently using this tablespace for their
     * temporary files. We only care about current users because
     * temp_tablespace parameter will just ignore tablespaces that no longer
     * exist.
     *
     * Ask everybody to cancel their queries immediately so we can ensure no
     * temp files remain and we can remove the tablespace. Nuke the entire
     * site from orbit, it's the only way to be sure.
     *
     * XXX: We could work out the pids of active backends using this
     * tablespace by examining the temp filenames in the directory. We would
     * then convert the pids into VirtualXIDs before attempting to cancel
     * them.
     *
     * We don't wait for commit because drop tablespace is non-transactional.
     */
    temp_file_users = GetConflictingVirtualXIDs(InvalidTransactionId, InvalidOid);
    ResolveRecoveryConflictWithVirtualXIDs(
        temp_file_users,
        RECOVERY_CONFLICT_TABLESPACE,
        WAIT_EVENT_RECOVERY_CONFLICT_TABLESPACE as uint32,
        true,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResolveRecoveryConflictWithDatabase(dbid: Oid) {
    /*
     * We don't do ResolveRecoveryConflictWithVirtualXIDs() here since that
     * only waits for transactions and completely idle sessions would block
     * us. This is rare enough that we do this as simply as possible: no wait,
     * just force them off immediately.
     *
     * No locking is required here because we already acquired
     * AccessExclusiveLock. Anybody trying to connect while we do this will
     * block during InitPostgres() and then disconnect when they see the
     * database has been removed.
     */
    while CountDBBackends(dbid) > 0 {
        SignalRecoveryConflictWithDatabase(dbid, RECOVERY_CONFLICT_DATABASE);

        /*
         * Wait awhile for them to die so that we avoid flooding an
         * unresponsive backend when system is heavily loaded.
         */
        pg_usleep(10000);
    }
}

/*
 * ResolveRecoveryConflictWithLock is called from ProcSleep()
 * to resolve conflicts with other backends holding relation locks.
 *
 * The WaitLatch sleep normally done in ProcSleep()
 * (when not InHotStandby) is performed here, for code clarity.
 *
 * We either resolve conflicts immediately or set a timeout to wake us at
 * the limit of our patience.
 *
 * Resolve conflicts by canceling to all backends holding a conflicting
 * lock.  As we are already queued to be granted the lock, no new lock
 * requests conflicting with ours will be granted in the meantime.
 *
 * We also must check for deadlocks involving the Startup process and
 * hot-standby backend processes. If deadlock_timeout is reached in
 * this function, all the backends holding the conflicting locks are
 * requested to check themselves for deadlocks.
 *
 * logging_conflict should be true if the recovery conflict has not been
 * logged yet even though logging is enabled. After deadlock_timeout is
 * reached and the request for deadlock check is sent, we wait again to
 * be signaled by the release of the lock if logging_conflict is false.
 * Otherwise we return without waiting again so that the caller can report
 * the recovery conflict. In this case, then, this function is called again
 * with logging_conflict=false (because the recovery conflict has already
 * been logged) and we will wait again for the lock to be released.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResolveRecoveryConflictWithLock(locktag: LOCKTAG, logging_conflict: bool) {
    let ltime: TimestampTz;
    let now: TimestampTz;

    Assert!(InHotStandby());

    ltime = GetStandbyLimitTime();
    now = GetCurrentTimestamp();

    /*
     * Update waitStart if first time through after the startup process
     * started waiting for the lock. It should not be updated every time
     * ResolveRecoveryConflictWithLock() is called during the wait.
     *
     * Use the current time obtained for comparison with ltime as waitStart
     * (i.e., the time when this process started waiting for the lock). Since
     * getting the current time newly can cause overhead, we reuse the
     * already-obtained time to avoid that overhead.
     *
     * Note that waitStart is updated without holding the lock table's
     * partition lock, to avoid the overhead by additional lock acquisition.
     * This can cause "waitstart" in pg_locks to become NULL for a very short
     * period of time after the wait started even though "granted" is false.
     * This is OK in practice because we can assume that users are likely to
     * look at "waitstart" when waiting for the lock for a long time.
     */
    if pg_atomic_read_u64(&raw mut (*MyProc).waitStart) == 0 {
        pg_atomic_write_u64(&raw mut (*MyProc).waitStart, now as uint64);
    }

    if now >= ltime && ltime != 0 {
        /*
         * We're already behind, so clear a path as quickly as possible.
         */
        let backends: *mut VirtualTransactionId;

        backends = GetLockConflicts(
            &raw const locktag,
            AccessExclusiveLock as LOCKMODE,
            null_mut(),
        );

        /*
         * Prevent ResolveRecoveryConflictWithVirtualXIDs() from reporting
         * "waiting" in PS display by disabling its argument report_waiting
         * because the caller, WaitOnLock(), has already reported that.
         */
        ResolveRecoveryConflictWithVirtualXIDs(
            backends,
            RECOVERY_CONFLICT_LOCK,
            PG_WAIT_LOCK | locktag.locktag_type as uint32,
            false,
        );
    } else {
        /*
         * Wait (or wait again) until ltime, and check for deadlocks as well
         * if we will be waiting longer than deadlock_timeout
         */
        /* uninitialized in the C */
        let mut timeouts: [EnableTimeoutParams; 2] = zeroed();
        let mut cnt: c_int = 0;

        /* timeouts[cnt], with cnt 0 or 1: through a pointer, never indexed */
        if ltime != 0 {
            write_volatile(&raw mut got_standby_lock_timeout, false as sig_atomic_t);
            (*timeouts.as_mut_ptr().offset(cnt as isize)).id = STANDBY_LOCK_TIMEOUT;
            (*timeouts.as_mut_ptr().offset(cnt as isize)).type_ = TMPARAM_AT;
            (*timeouts.as_mut_ptr().offset(cnt as isize)).fin_time = ltime;
            cnt += 1;
        }

        write_volatile(&raw mut got_standby_deadlock_timeout, false as sig_atomic_t);
        (*timeouts.as_mut_ptr().offset(cnt as isize)).id = STANDBY_DEADLOCK_TIMEOUT;
        (*timeouts.as_mut_ptr().offset(cnt as isize)).type_ = TMPARAM_AFTER;
        (*timeouts.as_mut_ptr().offset(cnt as isize)).delay_ms = DeadlockTimeout;
        cnt += 1;

        enable_timeouts(timeouts.as_ptr(), cnt);
    }

    'cleanup: {
        /* Wait to be signaled by the release of the Relation Lock */
        ProcWaitForSignal(PG_WAIT_LOCK | locktag.locktag_type as uint32);

        /*
         * Exit if ltime is reached. Then all the backends holding conflicting
         * locks will be canceled in the next ResolveRecoveryConflictWithLock()
         * call.
         */
        if read_volatile(&raw const got_standby_lock_timeout) != 0 {
            break 'cleanup; /* goto cleanup */
        }

        if read_volatile(&raw const got_standby_deadlock_timeout) != 0 {
            let mut backends: *mut VirtualTransactionId;

            backends = GetLockConflicts(
                &raw const locktag,
                AccessExclusiveLock as LOCKMODE,
                null_mut(),
            );

            /* Quick exit if there's no work to be done */
            if !VirtualTransactionIdIsValid(*backends) {
                break 'cleanup; /* goto cleanup */
            }

            /*
             * Send signals to all the backends holding the conflicting locks, to
             * ask them to check themselves for deadlocks.
             */
            while VirtualTransactionIdIsValid(*backends) {
                let _ = SignalRecoveryConflictWithVirtualXID(
                    *backends,
                    RECOVERY_CONFLICT_STARTUP_DEADLOCK,
                );
                backends = backends.add(1);
            }

            /*
             * Exit if the recovery conflict has not been logged yet even though
             * logging is enabled, so that the caller can log that. Then
             * RecoveryConflictWithLock() is called again and we will wait again
             * for the lock to be released.
             */
            if logging_conflict {
                break 'cleanup; /* goto cleanup */
            }

            /*
             * Wait again here to be signaled by the release of the Relation Lock,
             * to prevent the subsequent RecoveryConflictWithLock() from causing
             * deadlock_timeout and sending a request for deadlocks check again.
             * Otherwise the request continues to be sent every deadlock_timeout
             * until the relation locks are released or ltime is reached.
             */
            write_volatile(&raw mut got_standby_deadlock_timeout, false as sig_atomic_t);
            ProcWaitForSignal(PG_WAIT_LOCK | locktag.locktag_type as uint32);
        }
    }

    /* cleanup: */

    /*
     * Clear any timeout requests established above.  We assume here that the
     * Startup process doesn't have any other outstanding timeouts than those
     * used by this function. If that stops being true, we could cancel the
     * timeouts individually, but that'd be slower.
     */
    disable_all_timeouts(false);
    write_volatile(&raw mut got_standby_lock_timeout, false as sig_atomic_t);
    write_volatile(&raw mut got_standby_deadlock_timeout, false as sig_atomic_t);
}

/*
 * ResolveRecoveryConflictWithBufferPin is called from LockBufferForCleanup()
 * to resolve conflicts with other backends holding buffer pins.
 *
 * The ProcWaitForSignal() sleep normally done in LockBufferForCleanup()
 * (when not InHotStandby) is performed here, for code clarity.
 *
 * We either resolve conflicts immediately or set a timeout to wake us at
 * the limit of our patience.
 *
 * Resolve conflicts by sending a PROCSIG signal to all backends to check if
 * they hold one of the buffer pins that is blocking Startup process. If so,
 * those backends will take an appropriate error action, ERROR or FATAL.
 *
 * We also must check for deadlocks.  Deadlocks occur because if queries
 * wait on a lock, that must be behind an AccessExclusiveLock, which can only
 * be cleared if the Startup process replays a transaction completion record.
 * If Startup process is also waiting then that is a deadlock. The deadlock
 * can occur if the query is waiting and then the Startup sleeps, or if
 * Startup is sleeping and the query waits on a lock. We protect against
 * only the former sequence here, the latter sequence is checked prior to
 * the query sleeping, in CheckRecoveryConflictDeadlock().
 *
 * Deadlocks are extremely rare, and relatively expensive to check for,
 * so we don't do a deadlock check right away ... only if we have had to wait
 * at least deadlock_timeout.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResolveRecoveryConflictWithBufferPin() {
    let ltime: TimestampTz;

    Assert!(InHotStandby());

    ltime = GetStandbyLimitTime();

    if GetCurrentTimestamp() >= ltime && ltime != 0 {
        /*
         * We're already behind, so clear a path as quickly as possible.
         */
        SendRecoveryConflictWithBufferPin(RECOVERY_CONFLICT_BUFFERPIN);
    } else {
        /*
         * Wake up at ltime, and check for deadlocks as well if we will be
         * waiting longer than deadlock_timeout
         */
        /* uninitialized in the C */
        let mut timeouts: [EnableTimeoutParams; 2] = zeroed();
        let mut cnt: c_int = 0;

        /* timeouts[cnt], with cnt 0 or 1: through a pointer, never indexed */
        if ltime != 0 {
            (*timeouts.as_mut_ptr().offset(cnt as isize)).id = STANDBY_TIMEOUT;
            (*timeouts.as_mut_ptr().offset(cnt as isize)).type_ = TMPARAM_AT;
            (*timeouts.as_mut_ptr().offset(cnt as isize)).fin_time = ltime;
            cnt += 1;
        }

        write_volatile(&raw mut got_standby_deadlock_timeout, false as sig_atomic_t);
        (*timeouts.as_mut_ptr().offset(cnt as isize)).id = STANDBY_DEADLOCK_TIMEOUT;
        (*timeouts.as_mut_ptr().offset(cnt as isize)).type_ = TMPARAM_AFTER;
        (*timeouts.as_mut_ptr().offset(cnt as isize)).delay_ms = DeadlockTimeout;
        cnt += 1;

        enable_timeouts(timeouts.as_ptr(), cnt);
    }

    /*
     * Wait to be signaled by UnpinBuffer() or for the wait to be interrupted
     * by one of the timeouts established above.
     *
     * We assume that only UnpinBuffer() and the timeout requests established
     * above can wake us up here. WakeupRecovery() called by walreceiver or
     * SIGHUP signal handler, etc cannot do that because it uses the different
     * latch from that ProcWaitForSignal() waits on.
     */
    ProcWaitForSignal(WAIT_EVENT_BUFFER_CLEANUP as uint32);

    if read_volatile(&raw const got_standby_delay_timeout) != 0 {
        SendRecoveryConflictWithBufferPin(RECOVERY_CONFLICT_BUFFERPIN);
    } else if read_volatile(&raw const got_standby_deadlock_timeout) != 0 {
        /*
         * Send out a request for hot-standby backends to check themselves for
         * deadlocks.
         *
         * XXX The subsequent ResolveRecoveryConflictWithBufferPin() will wait
         * to be signaled by UnpinBuffer() again and send a request for
         * deadlocks check if deadlock_timeout happens. This causes the
         * request to continue to be sent every deadlock_timeout until the
         * buffer is unpinned or ltime is reached. This would increase the
         * workload in the startup process and backends. In practice it may
         * not be so harmful because the period that the buffer is kept pinned
         * is basically no so long. But we should fix this?
         */
        SendRecoveryConflictWithBufferPin(RECOVERY_CONFLICT_BUFFERPIN_DEADLOCK);
    }

    /*
     * Clear any timeout requests established above.  We assume here that the
     * Startup process doesn't have any other timeouts than what this function
     * uses.  If that stops being true, we could cancel the timeouts
     * individually, but that'd be slower.
     */
    disable_all_timeouts(false);
    write_volatile(&raw mut got_standby_delay_timeout, false as sig_atomic_t);
    write_volatile(&raw mut got_standby_deadlock_timeout, false as sig_atomic_t);
}

unsafe fn SendRecoveryConflictWithBufferPin(reason: RecoveryConflictReason) {
    Assert!(
        reason == RECOVERY_CONFLICT_BUFFERPIN || reason == RECOVERY_CONFLICT_BUFFERPIN_DEADLOCK
    );

    /*
     * We send signal to all backends to ask them if they are holding the
     * buffer pin which is delaying the Startup process. Most of them will be
     * innocent, but we let the SIGUSR1 handling in each backend decide their
     * own fate.
     */
    SignalRecoveryConflictWithDatabase(InvalidOid, reason);
}

/*
 * In Hot Standby perform early deadlock detection.  We abort the lock
 * wait if we are about to sleep while holding the buffer pin that Startup
 * process is waiting for.
 *
 * Note: this code is pessimistic, because there is no way for it to
 * determine whether an actual deadlock condition is present: the lock we
 * need to wait for might be unrelated to any held by the Startup process.
 * Sooner or later, this mechanism should get ripped out in favor of somehow
 * accounting for buffer locks in DeadLockCheck().  However, errors here
 * seem to be very low-probability in practice, so for now it's not worth
 * the trouble.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckRecoveryConflictDeadlock() {
    pg_func!(CheckRecoveryConflictDeadlock);
    Assert!(!InRecovery); /* do not call in Startup process */

    if !HoldingBufferPinThatDelaysRecovery() {
        return;
    }

    /*
     * Error message should match ProcessInterrupts() but we avoid calling
     * that because we aren't handling an interrupt at this point. Note that
     * we only cancel the current transaction here, so if we are in a
     * subtransaction and the pin is held by a parent, then the Startup
     * process will continue to wait even though we have avoided deadlock.
     */
    ereport!(
        ERROR,
        errcode(ERRCODE_T_R_DEADLOCK_DETECTED),
        errmsg!("canceling statement due to conflict with recovery"),
        errdetail!("User transaction caused buffer deadlock with recovery.")
    );
}

/* --------------------------------
 *		timeout handler routines
 * --------------------------------
 */

/*
 * StandbyDeadLockHandler() will be called if STANDBY_DEADLOCK_TIMEOUT is
 * exceeded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyDeadLockHandler() {
    write_volatile(&raw mut got_standby_deadlock_timeout, true as sig_atomic_t);
}

/*
 * StandbyTimeoutHandler() will be called if STANDBY_TIMEOUT is exceeded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyTimeoutHandler() {
    write_volatile(&raw mut got_standby_delay_timeout, true as sig_atomic_t);
}

/*
 * StandbyLockTimeoutHandler() will be called if STANDBY_LOCK_TIMEOUT is exceeded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyLockTimeoutHandler() {
    write_volatile(&raw mut got_standby_lock_timeout, true as sig_atomic_t);
}

/*
 * -----------------------------------------------------
 * Locking in Recovery Mode
 * -----------------------------------------------------
 *
 * All locks are held by the Startup process using a single virtual
 * transaction. This implementation is both simpler and in some senses,
 * more correct. The locks held mean "some original transaction held
 * this lock, so query access is not allowed at this time". So the Startup
 * process is the proxy by which the original locks are implemented.
 *
 * We only keep track of AccessExclusiveLocks, which are only ever held by
 * one transaction on one relation.
 *
 * We keep a table of known locks in the RecoveryLockHash hash table.
 * The point of that table is to let us efficiently de-duplicate locks,
 * which is important because checkpoints will re-report the same locks
 * already held.  There is also a RecoveryLockXidHash table with one entry
 * per xid, which allows us to efficiently find all the locks held by a
 * given original transaction.
 *
 * We use session locks rather than normal locks so we don't need
 * ResourceOwners.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyAcquireAccessExclusiveLock(
    xid: TransactionId,
    dbOid: Oid,
    relOid: Oid,
) {
    pg_func!(StandbyAcquireAccessExclusiveLock);
    let xidentry: *mut RecoveryLockXidEntry;
    let lockentry: *mut RecoveryLockEntry;
    /* uninitialized in the C; its three fields are the whole key */
    let mut key: xl_standby_lock = zeroed();
    let mut locktag = MaybeUninit::<LOCKTAG>::uninit();
    let mut found: bool = false;

    /* Already processed? */
    if !TransactionIdIsValid(xid) || TransactionIdDidCommit(xid) || TransactionIdDidAbort(xid) {
        return;
    }

    elog!(DEBUG4, "adding recovery lock: db %u rel %u", dbOid, relOid);

    /* dbOid is InvalidOid when we are locking a shared relation. */
    Assert!(OidIsValid(relOid));

    /* Create a hash entry for this xid, if we don't have one already. */
    xidentry = hash_search(
        RecoveryLockXidHash,
        &raw const xid as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut RecoveryLockXidEntry;
    if !found {
        Assert!((*xidentry).xid == xid); /* dynahash should have set this */
        (*xidentry).head = null_mut();
    }

    /* Create a hash entry for this lock, unless we have one already. */
    key.xid = xid;
    key.dbOid = dbOid;
    key.relOid = relOid;
    lockentry = hash_search(
        RecoveryLockHash,
        &raw const key as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut RecoveryLockEntry;
    if !found {
        /* First, acquire the lock ... */
        SET_LOCKTAG_RELATION(locktag.as_mut_ptr(), dbOid, relOid);

        let _ = LockAcquire(
            locktag.as_ptr(),
            AccessExclusiveLock as LOCKMODE,
            true,
            false,
        );

        /* ... and then, as it is new, link it into the XID's list. */
        (*lockentry).next = (*xidentry).head;
        (*xidentry).head = lockentry;
    }
}

/*
 * Release all the locks associated with this RecoveryLockXidEntry.
 */
unsafe fn StandbyReleaseXidEntryLocks(xidentry: *mut RecoveryLockXidEntry) {
    pg_func!(StandbyReleaseXidEntryLocks);
    let mut entry: *mut RecoveryLockEntry;
    let mut next: *mut RecoveryLockEntry;

    entry = (*xidentry).head;
    while !entry.is_null() {
        let mut locktag = MaybeUninit::<LOCKTAG>::uninit();

        elog!(
            DEBUG4,
            "releasing recovery lock: xid %u db %u rel %u",
            (*entry).key.xid,
            (*entry).key.dbOid,
            (*entry).key.relOid
        );
        /* Release the lock ... */
        SET_LOCKTAG_RELATION(
            locktag.as_mut_ptr(),
            (*entry).key.dbOid,
            (*entry).key.relOid,
        );
        if !LockRelease(locktag.as_ptr(), AccessExclusiveLock as LOCKMODE, true) {
            elog!(
                LOG,
                "RecoveryLockHash contains entry for lock no longer recorded by lock manager: xid %u database %u relation %u",
                (*entry).key.xid,
                (*entry).key.dbOid,
                (*entry).key.relOid
            );
            Assert!(false);
        }
        /* ... and remove the per-lock hash entry */
        next = (*entry).next;
        hash_search(
            RecoveryLockHash,
            entry as *const c_void,
            HASH_REMOVE,
            null_mut(),
        );
        entry = next;
    }

    (*xidentry).head = null_mut(); /* just for paranoia */
}

/*
 * Release locks for specific XID, or all locks if it's InvalidXid.
 */
unsafe fn StandbyReleaseLocks(xid: TransactionId) {
    let entry: *mut RecoveryLockXidEntry;

    if TransactionIdIsValid(xid) {
        entry = hash_search(
            RecoveryLockXidHash,
            &raw const xid as *const c_void,
            HASH_FIND,
            null_mut(),
        ) as *mut RecoveryLockXidEntry;
        if !entry.is_null() {
            StandbyReleaseXidEntryLocks(entry);
            hash_search(
                RecoveryLockXidHash,
                entry as *const c_void,
                HASH_REMOVE,
                null_mut(),
            );
        }
    } else {
        StandbyReleaseAllLocks();
    }
}

/*
 * Release locks for a transaction tree, starting at xid down, from
 * RecoveryLockXidHash.
 *
 * Called during WAL replay of COMMIT/ROLLBACK when in hot standby mode,
 * to remove any AccessExclusiveLocks requested by a transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyReleaseLockTree(
    xid: TransactionId,
    nsubxids: c_int,
    subxids: *mut TransactionId,
) {
    let mut i: c_int;

    StandbyReleaseLocks(xid);

    i = 0;
    while i < nsubxids {
        StandbyReleaseLocks(*subxids.offset(i as isize));
        i += 1;
    }
}

/*
 * Called at end of recovery and when we see a shutdown checkpoint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyReleaseAllLocks() {
    pg_func!(StandbyReleaseAllLocks);
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut entry: *mut RecoveryLockXidEntry;

    elog!(DEBUG2, "release all standby locks");

    hash_seq_init(status.as_mut_ptr(), RecoveryLockXidHash);
    loop {
        entry = hash_seq_search(status.as_mut_ptr()) as *mut RecoveryLockXidEntry;
        if entry.is_null() {
            break;
        }
        StandbyReleaseXidEntryLocks(entry);
        hash_search(
            RecoveryLockXidHash,
            entry as *const c_void,
            HASH_REMOVE,
            null_mut(),
        );
    }
}

/*
 * StandbyReleaseOldLocks
 *		Release standby locks held by top-level XIDs that aren't running,
 *		as long as they're not prepared transactions.
 *
 * This is needed to prune the locks of crashed transactions, which didn't
 * write an ABORT/COMMIT record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StandbyReleaseOldLocks(oldxid: TransactionId) {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut entry: *mut RecoveryLockXidEntry;

    hash_seq_init(status.as_mut_ptr(), RecoveryLockXidHash);
    loop {
        entry = hash_seq_search(status.as_mut_ptr()) as *mut RecoveryLockXidEntry;
        if entry.is_null() {
            break;
        }
        Assert!(TransactionIdIsValid((*entry).xid));

        /* Skip if prepared transaction. */
        if StandbyTransactionIdIsPrepared((*entry).xid) {
            continue;
        }

        /* Skip if >= oldxid. */
        if !TransactionIdPrecedes((*entry).xid, oldxid) {
            continue;
        }

        /* Remove all locks and hash table entry. */
        StandbyReleaseXidEntryLocks(entry);
        hash_search(
            RecoveryLockXidHash,
            entry as *const c_void,
            HASH_REMOVE,
            null_mut(),
        );
    }
}

/*
 * --------------------------------------------------------------------
 *		Recovery handling for Rmgr RM_STANDBY_ID
 *
 * These record types will only be created if XLogStandbyInfoActive()
 * --------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn standby_redo(record: *mut XLogReaderState) {
    pg_func!(standby_redo);
    /* uint8 & ~int is computed in int, then stored into the uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    /* Backup blocks are not used in standby records */
    Assert!(!XLogRecHasAnyBlockRefs(record));

    /* Do nothing if we're not in hot standby mode */
    if standbyState == STANDBY_DISABLED {
        return;
    }

    if info as c_int == XLOG_STANDBY_LOCK {
        let xlrec: *mut xl_standby_locks = XLogRecGetData(record) as *mut xl_standby_locks;
        let mut i: c_int;

        i = 0;
        while i < (*xlrec).nlocks {
            StandbyAcquireAccessExclusiveLock(
                (*(&raw const (*xlrec).locks)
                    .cast::<xl_standby_lock>()
                    .offset(i as isize))
                .xid,
                (*(&raw const (*xlrec).locks)
                    .cast::<xl_standby_lock>()
                    .offset(i as isize))
                .dbOid,
                (*(&raw const (*xlrec).locks)
                    .cast::<xl_standby_lock>()
                    .offset(i as isize))
                .relOid,
            );
            i += 1;
        }
    } else if info as c_int == XLOG_RUNNING_XACTS {
        let xlrec: *mut xl_running_xacts = XLogRecGetData(record) as *mut xl_running_xacts;
        /* uninitialized in the C (oldestDatabaseRunningXid is never set) */
        let mut running: RunningTransactionsData = zeroed();

        running.xcnt = (*xlrec).xcnt;
        running.subxcnt = (*xlrec).subxcnt;
        running.subxid_status = if (*xlrec).subxid_overflow {
            SUBXIDS_MISSING
        } else {
            SUBXIDS_IN_ARRAY
        };
        running.nextXid = (*xlrec).nextXid;
        running.latestCompletedXid = (*xlrec).latestCompletedXid;
        running.oldestRunningXid = (*xlrec).oldestRunningXid;
        running.xids = (&raw mut (*xlrec).xids).cast::<TransactionId>();

        ProcArrayApplyRecoveryInfo(&raw mut running);

        /*
         * The startup process currently has no convenient way to schedule
         * stats to be reported. XLOG_RUNNING_XACTS records issued at a
         * regular cadence, making this a convenient location to report stats.
         * While these records aren't generated with wal_level=minimal, stats
         * also cannot be accessed during WAL replay.
         */
        pgstat_report_stat(true);
    } else if info as c_int == XLOG_INVALIDATIONS {
        let xlrec: *mut xl_invalidations = XLogRecGetData(record) as *mut xl_invalidations;

        ProcessCommittedInvalidationMessages(
            (&raw mut (*xlrec).msgs).cast::<SharedInvalidationMessage>(),
            (*xlrec).nmsgs,
            (*xlrec).relcacheInitFileInval,
            (*xlrec).dbId,
            (*xlrec).tsId,
        );
    } else {
        /* info, a uint8, is promoted to int; %u prints the same bits */
        elog!(PANIC, "standby_redo: unknown op code %u", info as c_uint);
    }
}

/*
 * Log details of the current snapshot to WAL. This allows the snapshot state
 * to be reconstructed on the standby and for logical decoding.
 *
 * This is used for Hot Standby as follows:
 *
 * We can move directly to STANDBY_SNAPSHOT_READY at startup if we
 * start from a shutdown checkpoint because we know nothing was running
 * at that time and our recovery snapshot is known empty. In the more
 * typical case of an online checkpoint we need to jump through a few
 * hoops to get a correct recovery snapshot and this requires a two or
 * sometimes a three stage process.
 *
 * The initial snapshot must contain all running xids and all current
 * AccessExclusiveLocks at a point in time on the standby. Assembling
 * that information while the server is running requires many and
 * various LWLocks, so we choose to derive that information piece by
 * piece and then re-assemble that info on the standby. When that
 * information is fully assembled we move to STANDBY_SNAPSHOT_READY.
 *
 * Since locking on the primary when we derive the information is not
 * strict, we note that there is a time window between the derivation and
 * writing to WAL of the derived information. That allows race conditions
 * that we must resolve, since xids and locks may enter or leave the
 * snapshot during that window. This creates the issue that an xid or
 * lock may start *after* the snapshot has been derived yet *before* the
 * snapshot is logged in the running xacts WAL record. We resolve this by
 * starting to accumulate changes at a point just prior to when we derive
 * the snapshot on the primary, then ignore duplicates when we later apply
 * the snapshot from the running xacts record. This is implemented during
 * CreateCheckPoint() where we use the logical checkpoint location as
 * our starting point and then write the running xacts record immediately
 * before writing the main checkpoint WAL record. Since we always start
 * up from a checkpoint and are immediately at our starting point, we
 * unconditionally move to STANDBY_INITIALIZED. After this point we
 * must do 4 things:
 *	* move shared nextXid forwards as we see new xids
 *	* extend the clog and subtrans with each new xid
 *	* keep track of uncommitted known assigned xids
 *	* keep track of uncommitted AccessExclusiveLocks
 *
 * When we see a commit/abort we must remove known assigned xids and locks
 * from the completing transaction. Attempted removals that cannot locate
 * an entry are expected and must not cause an error when we are in state
 * STANDBY_INITIALIZED. This is implemented in StandbyReleaseLocks() and
 * KnownAssignedXidsRemove().
 *
 * Later, when we apply the running xact data we must be careful to ignore
 * transactions already committed, since those commits raced ahead when
 * making WAL entries.
 *
 * For logical decoding only the running xacts information is needed;
 * there's no need to look at the locking information, but it's logged anyway,
 * as there's no independent knob to just enable logical decoding. For
 * details of how this is used, check snapbuild.c's introductory comment.
 *
 *
 * Returns the RecPtr of the last inserted record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogStandbySnapshot() -> XLogRecPtr {
    let recptr: XLogRecPtr;
    let running: RunningTransactions;
    let locks: *mut xl_standby_lock;
    let mut nlocks: c_int = 0;
    let logical_decoding_enabled: bool = IsLogicalDecodingEnabled();

    Assert!(XLogStandbyInfoActive());

    #[cfg(USE_INJECTION_POINTS)]
    {
        if IS_INJECTION_POINT_ATTACHED(c"skip-log-running-xacts".as_ptr()) {
            /*
             * This record could move slot's xmin forward during decoding, leading
             * to unpredictable results, so skip it when requested by the test.
             */
            return GetInsertRecPtr();
        }
    }

    /*
     * Get details of any AccessExclusiveLocks being held at the moment.
     */
    locks = GetRunningTransactionLocks(&raw mut nlocks);
    if nlocks > 0 {
        LogAccessExclusiveLocks(nlocks, locks);
    }
    pfree(locks as *mut c_void);

    /*
     * Log details of all in-progress transactions. This should be the last
     * record we write, because standby will open up when it sees this.
     */
    running = GetRunningTransactionData();

    /*
     * GetRunningTransactionData() acquired ProcArrayLock, we must release it.
     * For Hot Standby this can be done before inserting the WAL record
     * because ProcArrayApplyRecoveryInfo() rechecks the commit status using
     * the clog. For logical decoding, though, the lock can't be released
     * early because the clog might be "in the future" from the POV of the
     * historic snapshot. This would allow for situations where we're waiting
     * for the end of a transaction listed in the xl_running_xacts record
     * which, according to the WAL, has committed before the xl_running_xacts
     * record. Fortunately this routine isn't executed frequently, and it's
     * only a shared lock.
     */
    if !logical_decoding_enabled {
        LWLockRelease(ProcArrayLock());
    }

    recptr = LogCurrentRunningXacts(running);

    /* Release lock if we kept it longer ... */
    if logical_decoding_enabled {
        LWLockRelease(ProcArrayLock());
    }

    /* GetRunningTransactionData() acquired XidGenLock, we must release it */
    LWLockRelease(XidGenLock());

    recptr
}

/*
 * Record an enhanced snapshot of running transactions into WAL.
 *
 * The definitions of RunningTransactionsData and xl_running_xacts are
 * similar. We keep them separate because xl_running_xacts is a contiguous
 * chunk of memory and never exists fully until it is assembled in WAL.
 * The inserted records are marked as not being important for durability,
 * to avoid triggering superfluous checkpoint / archiving activity.
 */
unsafe fn LogCurrentRunningXacts(CurrRunningXacts: RunningTransactions) -> XLogRecPtr {
    pg_func!(LogCurrentRunningXacts);
    let mut xlrec = MaybeUninit::<xl_running_xacts>::uninit();
    let recptr: XLogRecPtr;

    (*xlrec.as_mut_ptr()).xcnt = (*CurrRunningXacts).xcnt;
    (*xlrec.as_mut_ptr()).subxcnt = (*CurrRunningXacts).subxcnt;
    (*xlrec.as_mut_ptr()).subxid_overflow = (*CurrRunningXacts).subxid_status != SUBXIDS_IN_ARRAY;
    (*xlrec.as_mut_ptr()).nextXid = (*CurrRunningXacts).nextXid;
    (*xlrec.as_mut_ptr()).oldestRunningXid = (*CurrRunningXacts).oldestRunningXid;
    (*xlrec.as_mut_ptr()).latestCompletedXid = (*CurrRunningXacts).latestCompletedXid;

    /* Header */
    XLogBeginInsert();
    XLogSetRecordFlags(XLOG_MARK_UNIMPORTANT as uint8);
    XLogRegisterData(
        xlrec.as_ptr() as *const c_void,
        MinSizeOfXactRunningXacts as uint32,
    );

    /* array of TransactionIds */
    if (*xlrec.as_ptr()).xcnt > 0 {
        /* (int + int) * size_t: the sum in int, the product in size_t */
        XLogRegisterData(
            (*CurrRunningXacts).xids as *const c_void,
            ((*xlrec.as_ptr())
                .xcnt
                .wrapping_add((*xlrec.as_ptr()).subxcnt) as Size)
                .wrapping_mul(size_of::<TransactionId>()) as uint32,
        );
    }

    recptr = XLogInsert(RM_STANDBY_ID as RmgrId, XLOG_RUNNING_XACTS as uint8);

    if (*xlrec.as_ptr()).subxid_overflow {
        elog!(
            DEBUG2,
            "snapshot of %d running transactions overflowed (lsn %X/%08X oldest xid %u latest complete %u next xid %u)",
            (*CurrRunningXacts).xcnt,
            /* LSN_FORMAT_ARGS(recptr) */
            (recptr >> 32) as uint32,
            recptr as uint32,
            (*CurrRunningXacts).oldestRunningXid,
            (*CurrRunningXacts).latestCompletedXid,
            (*CurrRunningXacts).nextXid
        );
    } else {
        elog!(
            DEBUG2,
            "snapshot of %d+%d running transaction ids (lsn %X/%08X oldest xid %u latest complete %u next xid %u)",
            (*CurrRunningXacts).xcnt,
            (*CurrRunningXacts).subxcnt,
            /* LSN_FORMAT_ARGS(recptr) */
            (recptr >> 32) as uint32,
            recptr as uint32,
            (*CurrRunningXacts).oldestRunningXid,
            (*CurrRunningXacts).latestCompletedXid,
            (*CurrRunningXacts).nextXid
        );
    }

    /*
     * Ensure running_xacts information is synced to disk not too far in the
     * future. We don't want to stall anything though (i.e. use XLogFlush()),
     * so we let the wal writer do it during normal operation.
     * XLogSetAsyncXactLSN() conveniently will mark the LSN as to-be-synced
     * and nudge the WALWriter into action if sleeping. Check
     * XLogBackgroundFlush() for details why a record might not be flushed
     * without it.
     */
    XLogSetAsyncXactLSN(recptr);

    recptr
}

/*
 * Wholesale logging of AccessExclusiveLocks. Other lock types need not be
 * logged, as described in backend/storage/lmgr/README.
 */
unsafe fn LogAccessExclusiveLocks(nlocks: c_int, locks: *mut xl_standby_lock) {
    let mut xlrec = MaybeUninit::<xl_standby_locks>::uninit();

    (*xlrec.as_mut_ptr()).nlocks = nlocks;

    XLogBeginInsert();
    XLogRegisterData(
        xlrec.as_ptr() as *const c_void,
        offset_of!(xl_standby_locks, locks) as uint32,
    );
    /* int * size_t: computed in size_t */
    XLogRegisterData(
        locks as *const c_void,
        (nlocks as Size).wrapping_mul(size_of::<xl_standby_lock>()) as uint32,
    );
    XLogSetRecordFlags(XLOG_MARK_UNIMPORTANT as uint8);

    let _ = XLogInsert(RM_STANDBY_ID as RmgrId, XLOG_STANDBY_LOCK as uint8);
}

/*
 * Individual logging of AccessExclusiveLocks for use during LockAcquire()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogAccessExclusiveLock(dbOid: Oid, relOid: Oid) {
    let mut xlrec = MaybeUninit::<xl_standby_lock>::uninit();

    (*xlrec.as_mut_ptr()).xid = GetCurrentTransactionId();

    (*xlrec.as_mut_ptr()).dbOid = dbOid;
    (*xlrec.as_mut_ptr()).relOid = relOid;

    LogAccessExclusiveLocks(1, xlrec.as_mut_ptr());
    /* int |= unsigned: computed in unsigned int, stored back into the int */
    MyXactFlags = (MyXactFlags as c_uint | XACT_FLAGS_ACQUIREDACCESSEXCLUSIVELOCK) as c_int;
}

/*
 * Prepare to log an AccessExclusiveLock, for use during LockAcquire()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogAccessExclusiveLockPrepare() {
    /*
     * Ensure that a TransactionId has been assigned to this transaction, for
     * two reasons, both related to lock release on the standby. First, we
     * must assign an xid so that RecordTransactionCommit() and
     * RecordTransactionAbort() do not optimise away the transaction
     * completion record which recovery relies upon to release locks. It's a
     * hack, but for a corner case not worth adding code for into the main
     * commit path. Second, we must assign an xid before the lock is recorded
     * in shared memory, otherwise a concurrently executing
     * GetRunningTransactionLocks() might see a lock associated with an
     * InvalidTransactionId which we later assert cannot happen.
     */
    let _ = GetCurrentTransactionId();
}

/*
 * Emit WAL for invalidations. This currently is only used for commits without
 * an xid but which contain invalidations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogStandbyInvalidations(
    nmsgs: c_int,
    msgs: *mut SharedInvalidationMessage,
    relcacheInitFileInval: bool,
) {
    let mut xlrec = MaybeUninit::<xl_invalidations>::uninit();

    /* prepare record */
    memset(
        xlrec.as_mut_ptr() as *mut c_void,
        0,
        size_of::<xl_invalidations>(),
    );
    (*xlrec.as_mut_ptr()).dbId = MyDatabaseId;
    (*xlrec.as_mut_ptr()).tsId = MyDatabaseTableSpace;
    (*xlrec.as_mut_ptr()).relcacheInitFileInval = relcacheInitFileInval;
    (*xlrec.as_mut_ptr()).nmsgs = nmsgs;

    /* perform insertion */
    XLogBeginInsert();
    XLogRegisterData(
        xlrec.as_ptr() as *const c_void,
        MinSizeOfInvalidations as uint32,
    );
    /* int * size_t: computed in size_t */
    XLogRegisterData(
        msgs as *const c_void,
        (nmsgs as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()) as uint32,
    );
    XLogInsert(RM_STANDBY_ID as RmgrId, XLOG_INVALIDATIONS as uint8);
}

/* Return the description of recovery conflict */
unsafe fn get_recovery_conflict_desc(reason: RecoveryConflictReason) -> *const c_char {
    let mut reasonDesc: *const c_char = gettext(c"unknown reason".as_ptr());

    match reason {
        RECOVERY_CONFLICT_BUFFERPIN => {
            reasonDesc = gettext(c"recovery conflict on buffer pin".as_ptr());
        }
        RECOVERY_CONFLICT_LOCK => {
            reasonDesc = gettext(c"recovery conflict on lock".as_ptr());
        }
        RECOVERY_CONFLICT_TABLESPACE => {
            reasonDesc = gettext(c"recovery conflict on tablespace".as_ptr());
        }
        RECOVERY_CONFLICT_SNAPSHOT => {
            reasonDesc = gettext(c"recovery conflict on snapshot".as_ptr());
        }
        RECOVERY_CONFLICT_LOGICALSLOT => {
            reasonDesc = gettext(c"recovery conflict on replication slot".as_ptr());
        }
        RECOVERY_CONFLICT_STARTUP_DEADLOCK => {
            reasonDesc = gettext(c"recovery conflict on deadlock".as_ptr());
        }
        RECOVERY_CONFLICT_BUFFERPIN_DEADLOCK => {
            reasonDesc = gettext(c"recovery conflict on buffer deadlock".as_ptr());
        }
        RECOVERY_CONFLICT_DATABASE => {
            reasonDesc = gettext(c"recovery conflict on database".as_ptr());
        }
        /* the C's switch has no default: any other value keeps the first */
        _ => {}
    }

    reasonDesc
}
