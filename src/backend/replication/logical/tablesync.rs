/*-------------------------------------------------------------------------
 * tablesync.rs
 *	  PostgreSQL logical replication: initial table data synchronization
 *
 * Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/tablesync.rs
 *
 * Ported from tablesync.c.
 *
 * NOTES
 *	  This file contains code for initial table data synchronization for
 *	  logical replication.
 *
 *	  The initial data synchronization is done separately for each table,
 *	  in a separate apply worker that only fetches the initial snapshot data
 *	  from the publisher and then synchronizes the position in the stream with
 *	  the leader apply worker.
 *
 *	  There are several reasons for doing the synchronization this way:
 *	   - It allows us to parallelize the initial data synchronization
 *		 which lowers the time needed for it to happen.
 *	   - The initial synchronization does not have to hold the xid and LSN
 *		 for the time it takes to copy data of all tables, causing less
 *		 bloat and lower disk consumption compared to doing the
 *		 synchronization in a single process for the whole database.
 *	   - It allows us to synchronize any tables added after the initial
 *		 synchronization has finished.
 *
 *	  The stream position synchronization works in multiple steps:
 *	   - Apply worker requests a tablesync worker to start, setting the new
 *		 table state to INIT.
 *	   - Tablesync worker starts; changes table state from INIT to DATASYNC while
 *		 copying.
 *	   - Tablesync worker does initial table copy; there is a FINISHEDCOPY (sync
 *		 worker specific) state to indicate when the copy phase has completed, so
 *		 if the worker crashes with this (non-memory) state then the copy will not
 *		 be re-attempted.
 *	   - Tablesync worker then sets table state to SYNCWAIT; waits for state change.
 *	   - Apply worker periodically checks for tables in SYNCWAIT state.  When
 *		 any appear, it sets the table state to CATCHUP and starts loop-waiting
 *		 until either the table state is set to SYNCDONE or the sync worker
 *		 exits.
 *	   - After the sync worker has seen the state change to CATCHUP, it will
 *		 read the stream and apply changes (acting like an apply worker) until
 *		 it catches up to the specified stream position.  Then it sets the
 *		 state to SYNCDONE.  There might be zero changes applied between
 *		 CATCHUP and SYNCDONE, because the sync worker might be ahead of the
 *		 apply worker.
 *	   - Once the state is set to SYNCDONE, the apply will continue tracking
 *		 the table until it reaches the SYNCDONE stream position, at which
 *		 point it sets state to READY and stops tracking.  Again, there might
 *		 be zero changes in between.
 *
 *	  So the state progression is always: INIT -> DATASYNC -> FINISHEDCOPY
 *	  -> SYNCWAIT -> CATCHUP -> SYNCDONE -> READY.
 *
 *	  The catalog pg_subscription_rel is used to keep information about
 *	  subscribed tables and their state.  The catalog holds all states
 *	  except SYNCWAIT and CATCHUP which are only in shared memory.
 *
 *	  Example flows look like this:
 *	   - Apply is in front:
 *		  sync:8
 *			-> set in catalog FINISHEDCOPY
 *			-> set in memory SYNCWAIT
 *		  apply:10
 *			-> set in memory CATCHUP
 *			-> enter wait-loop
 *		  sync:10
 *			-> set in catalog SYNCDONE
 *			-> exit
 *		  apply:10
 *			-> exit wait-loop
 *			-> continue rep
 *		  apply:11
 *			-> set in catalog READY
 *
 *	   - Sync is in front:
 *		  sync:10
 *			-> set in catalog FINISHEDCOPY
 *			-> set in memory SYNCWAIT
 *		  apply:8
 *			-> set in memory CATCHUP
 *			-> continue per-table filtering
 *		  sync:10
 *			-> set in catalog SYNCDONE
 *			-> exit
 *		  apply:10
 *			-> set in catalog READY
 *			-> stop per-table filtering
 *			-> continue rep
 *
 *	  (Port notes.  table_states_not_ready is defined here, as in the C;
 *	  syncutils.rs uses the declaration of worker_internal.h.  copy_read_data
 *	  is handed to BeginCopyFrom() as the COPY data-source callback, so it is
 *	  a private `unsafe extern "C" fn` with the C's parameter and result
 *	  types.  The C's struct tablesync_start_time_mapping, local to
 *	  ProcessSyncingTablesForApply, is a private `#[repr(C)]` struct at file
 *	  level with its layout asserted with the numbers of a C program compiled
 *	  against the 19.0 headers; the function-local static last_start_times
 *	  stays function-local.  The one PG_TRY, in start_table_sync, is written
 *	  as RULES.md section 7 says.)
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(ProcessSyncingTablesForSync(_));
pg_check_decl!(ProcessSyncingTablesForApply(_));
pg_check_decl!(ReplicationSlotNameForTablesync(_, _, _, _));
pg_check_decl!(TableSyncWorkerMain(_));
pg_check_decl!(AllTablesyncsReady());
pg_check_decl!(HasSubscriptionTablesCached());
pg_check_decl!(UpdateTwoPhaseState(_, _));

#[unsafe(no_mangle)]
pub static mut table_states_not_ready: *mut List = NIL;

/* the exported variable has the type the header declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut List; 2] = [
            &raw mut pg_sys::table_states_not_ready,
            &raw mut table_states_not_ready,
        ];
    }
};

static mut copybuf: StringInfo = null_mut();

/*
 * Wait until the relation sync state is set in the catalog to the expected
 * one; return true when it happens.
 *
 * Returns false if the table sync worker or the table itself have
 * disappeared, or the table state has been reset.
 *
 * Currently, this is used in the apply worker when transitioning from
 * CATCHUP state to SYNCDONE.
 */
unsafe fn wait_for_table_state_change(relid: Oid, expected_state: c_char) -> bool {
    let mut state: c_char;

    loop {
        let worker: *mut LogicalRepWorker;
        /* uninitialized in the C; set by GetSubscriptionRelState */
        let mut statelsn: XLogRecPtr = 0;

        CHECK_FOR_INTERRUPTS();

        InvalidateCatalogSnapshot();
        state = GetSubscriptionRelState((*MyLogicalRepWorker).subid, relid, &raw mut statelsn);

        if state == SUBREL_STATE_UNKNOWN as c_char {
            break;
        }

        if state == expected_state {
            return true;
        }

        /* Check if the sync worker is still running and bail if not. */
        LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);
        worker = logicalrep_worker_find(
            WORKERTYPE_TABLESYNC,
            (*MyLogicalRepWorker).subid,
            relid,
            false,
        );
        LWLockRelease(LogicalRepWorkerLock());
        if worker.is_null() {
            break;
        }

        let _ = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            1000,
            WAIT_EVENT_LOGICAL_SYNC_STATE_CHANGE as uint32,
        );

        ResetLatch(MyLatch);
    }

    false
}

/*
 * Wait until the apply worker changes the state of our synchronization
 * worker to the expected one.
 *
 * Used when transitioning from SYNCWAIT state to CATCHUP.
 *
 * Returns false if the apply worker has disappeared.
 */
unsafe fn wait_for_worker_state_change(expected_state: c_char) -> bool {
    let mut rc: c_int;

    loop {
        let worker: *mut LogicalRepWorker;

        CHECK_FOR_INTERRUPTS();

        /*
         * Done if already in correct state.  (We assume this fetch is atomic
         * enough to not give a misleading answer if we do it with no lock.)
         */
        if (*MyLogicalRepWorker).relstate == expected_state {
            return true;
        }

        /*
         * Bail out if the apply worker has died, else signal it we're
         * waiting.
         */
        LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);
        worker = logicalrep_worker_find(
            WORKERTYPE_APPLY,
            (*MyLogicalRepWorker).subid,
            InvalidOid,
            false,
        );
        if !worker.is_null() && !(*worker).proc_.is_null() {
            logicalrep_worker_wakeup_ptr(worker);
        }
        LWLockRelease(LogicalRepWorkerLock());
        if worker.is_null() {
            break;
        }

        /*
         * Wait.  We expect to get a latch signal back from the apply worker,
         * but use a timeout in case it dies without sending one.
         */
        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            1000,
            WAIT_EVENT_LOGICAL_SYNC_STATE_CHANGE as uint32,
        );

        if rc & WL_LATCH_SET != 0 {
            ResetLatch(MyLatch);
        }
    }

    false
}

/*
 * Handle table synchronization cooperation from the synchronization
 * worker.
 *
 * If the sync worker is in CATCHUP state and reached (or passed) the
 * predetermined synchronization point in the WAL stream, mark the table as
 * SYNCDONE and finish.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessSyncingTablesForSync(current_lsn: XLogRecPtr) {
    SpinLockAcquire(&raw mut (*MyLogicalRepWorker).relmutex);

    if (*MyLogicalRepWorker).relstate == SUBREL_STATE_CATCHUP as c_char
        && current_lsn >= (*MyLogicalRepWorker).relstate_lsn
    {
        /* uninitialized in the C; set by walrcv_endstreaming */
        let mut tli: TimeLineID = 0;
        let mut syncslotname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
        let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

        (*MyLogicalRepWorker).relstate = SUBREL_STATE_SYNCDONE as c_char;
        (*MyLogicalRepWorker).relstate_lsn = current_lsn;

        SpinLockRelease(&raw mut (*MyLogicalRepWorker).relmutex);

        /*
         * UpdateSubscriptionRelState must be called within a transaction.
         */
        if !IsTransactionState() {
            StartTransactionCommand();
        }

        UpdateSubscriptionRelState(
            (*MyLogicalRepWorker).subid,
            (*MyLogicalRepWorker).relid,
            (*MyLogicalRepWorker).relstate,
            (*MyLogicalRepWorker).relstate_lsn,
            false,
        );

        /*
         * End streaming so that LogRepWorkerWalRcvConn can be used to drop
         * the slot.
         */
        walrcv_endstreaming(LogRepWorkerWalRcvConn, &raw mut tli);

        /*
         * Cleanup the tablesync slot.
         *
         * This has to be done after updating the state because otherwise if
         * there is an error while doing the database operations we won't be
         * able to rollback dropped slot.
         */
        ReplicationSlotNameForTablesync(
            (*MyLogicalRepWorker).subid,
            (*MyLogicalRepWorker).relid,
            syncslotname.as_mut_ptr(),
            size_of_val(&syncslotname),
        );

        /*
         * It is important to give an error if we are unable to drop the slot,
         * otherwise, it won't be dropped till the corresponding subscription
         * is dropped. So passing missing_ok = false.
         */
        ReplicationSlotDropAtPubNode(LogRepWorkerWalRcvConn, syncslotname.as_mut_ptr(), false);

        CommitTransactionCommand();
        pgstat_report_stat(false);

        /*
         * Start a new transaction to clean up the tablesync origin tracking.
         * This transaction will be ended within the FinishSyncWorker(). Now,
         * even, if we fail to remove this here, the apply worker will ensure
         * to clean it up afterward.
         *
         * We need to do this after the table state is set to SYNCDONE.
         * Otherwise, if an error occurs while performing the database
         * operation, the worker will be restarted and the in-memory state of
         * replication progress (remote_lsn) won't be rolled-back which would
         * have been cleared before restart. So, the restarted worker will use
         * invalid replication progress state resulting in replay of
         * transactions that have already been applied.
         */
        StartTransactionCommand();

        ReplicationOriginNameForLogicalRep(
            (*MyLogicalRepWorker).subid,
            (*MyLogicalRepWorker).relid,
            originname.as_mut_ptr(),
            size_of_val(&originname),
        );

        /*
         * Resetting the origin session removes the ownership of the slot.
         * This is needed to allow the origin to be dropped.
         */
        replorigin_session_reset();
        replorigin_xact_clear(true);

        /*
         * Drop the tablesync's origin tracking if exists.
         *
         * There is a chance that the user is concurrently performing refresh
         * for the subscription where we remove the table state and its origin
         * or the apply worker would have removed this origin. So passing
         * missing_ok = true.
         */
        replorigin_drop_by_name(originname.as_ptr(), true, false);

        FinishSyncWorker();
    } else {
        SpinLockRelease(&raw mut (*MyLogicalRepWorker).relmutex);
    }
}

/*
 * struct tablesync_start_time_mapping, declared inside
 * ProcessSyncingTablesForApply in the C.
 */
#[repr(C)]
struct tablesync_start_time_mapping {
    relid: Oid,
    last_start_time: TimestampTz,
}

/* the numbers of a C program compiled against the oracle's headers */
const _: () = assert!(
    size_of::<tablesync_start_time_mapping>() == 16
        && align_of::<tablesync_start_time_mapping>() == 8
        && offset_of!(tablesync_start_time_mapping, relid) == 0
        && offset_of!(tablesync_start_time_mapping, last_start_time) == 8
);

/*
 * Handle table synchronization cooperation from the apply worker.
 *
 * Walk over all subscription tables that are individually tracked by the
 * apply process (currently, all that have state other than
 * SUBREL_STATE_READY) and manage synchronization for them.
 *
 * If there are tables that need synchronizing and are not being synchronized
 * yet, start sync workers for them (if there are free slots for sync
 * workers).  To prevent starting the sync worker for the same relation at a
 * high frequency after a failure, we store its last start time with each sync
 * state info.  We start the sync worker for the same relation after waiting
 * at least wal_retrieve_retry_interval.
 *
 * For tables that are being synchronized already, check if sync workers
 * either need action from the apply worker or have finished.  This is the
 * SYNCWAIT to CATCHUP transition.
 *
 * If the synchronization position is reached (SYNCDONE), then the table can
 * be marked as READY and is no longer tracked.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessSyncingTablesForApply(current_lsn: XLogRecPtr) {
    pg_func!(ProcessSyncingTablesForApply);

    static mut last_start_times: *mut HTAB = null_mut();
    let mut lc: *mut ListCell;
    /* uninitialized in the C; set by FetchRelationStates */
    let mut started_tx: bool = false;
    let mut should_exit: bool = false;
    let mut rel: Relation = null_mut();

    Assert!(!IsTransactionState());

    /* We need up-to-date sync state info for subscription tables here. */
    FetchRelationStates(null_mut(), null_mut(), &raw mut started_tx);

    /*
     * Prepare a hash table for tracking last start times of workers, to avoid
     * immediate restarts.  We don't need it if there are no tables that need
     * syncing.
     */
    if table_states_not_ready != NIL && last_start_times.is_null() {
        let mut ctl = MaybeUninit::<HASHCTL>::uninit();

        (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
        (*ctl.as_mut_ptr()).entrysize = size_of::<tablesync_start_time_mapping>();
        last_start_times = hash_create(
            c"Logical replication table sync worker start times".as_ptr(),
            256,
            ctl.as_ptr(),
            HASH_ELEM | HASH_BLOBS,
        );
    }
    /*
     * Clean up the hash table when we're done with all tables (just to
     * release the bit of memory).
     */
    else if table_states_not_ready == NIL && !last_start_times.is_null() {
        hash_destroy(last_start_times);
        last_start_times = null_mut();
    }

    /*
     * Process all tables that are being synchronized.
     */
    foreach!(lc, table_states_not_ready, {
        let rstate: *mut SubscriptionRelState = (*lfirst(lc)).cast::<SubscriptionRelState>();

        if !started_tx {
            StartTransactionCommand();
            started_tx = true;
        }

        Assert!(get_rel_relkind((*rstate).relid) != RELKIND_SEQUENCE as c_char);

        if (*rstate).state == SUBREL_STATE_SYNCDONE as c_char {
            /*
             * Apply has caught up to the position where the table sync has
             * finished.  Mark the table as ready so that the apply will just
             * continue to replicate it normally.
             */
            if current_lsn >= (*rstate).lsn {
                /* uninitialized in the C; filled in by ReplicationOriginNameForLogicalRep */
                let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

                (*rstate).state = SUBREL_STATE_READY as c_char;
                (*rstate).lsn = current_lsn;

                /*
                 * Remove the tablesync origin tracking if exists.
                 *
                 * There is a chance that the user is concurrently performing
                 * refresh for the subscription where we remove the table
                 * state and its origin or the tablesync worker would have
                 * already removed this origin. We can't rely on tablesync
                 * worker to remove the origin tracking as if there is any
                 * error while dropping we won't restart it to drop the
                 * origin. So passing missing_ok = true.
                 *
                 * Lock the subscription and origin in the same order as we
                 * are doing during DDL commands to avoid deadlocks. See
                 * AlterSubscription_refresh.
                 */
                LockSharedObject(
                    SubscriptionRelationId as Oid,
                    (*MyLogicalRepWorker).subid,
                    0,
                    AccessShareLock as LOCKMODE,
                );

                if rel.is_null() {
                    rel = table_open(
                        SubscriptionRelRelationId as Oid,
                        RowExclusiveLock as LOCKMODE,
                    );
                }

                ReplicationOriginNameForLogicalRep(
                    (*MyLogicalRepWorker).subid,
                    (*rstate).relid,
                    originname.as_mut_ptr(),
                    size_of_val(&originname),
                );
                replorigin_drop_by_name(originname.as_ptr(), true, false);

                /*
                 * Update the state to READY only after the origin cleanup.
                 */
                UpdateSubscriptionRelState(
                    (*MyLogicalRepWorker).subid,
                    (*rstate).relid,
                    (*rstate).state,
                    (*rstate).lsn,
                    true,
                );
            }
        } else {
            let syncworker: *mut LogicalRepWorker;

            /*
             * Look for a sync worker for this relation.
             */
            LWLockAcquire(LogicalRepWorkerLock(), LW_SHARED);

            syncworker = logicalrep_worker_find(
                WORKERTYPE_TABLESYNC,
                (*MyLogicalRepWorker).subid,
                (*rstate).relid,
                false,
            );

            if !syncworker.is_null() {
                /* Found one, update our copy of its state */
                SpinLockAcquire(&raw mut (*syncworker).relmutex);
                (*rstate).state = (*syncworker).relstate;
                (*rstate).lsn = (*syncworker).relstate_lsn;
                if (*rstate).state == SUBREL_STATE_SYNCWAIT as c_char {
                    /*
                     * Sync worker is waiting for apply.  Tell sync worker it
                     * can catchup now.
                     */
                    (*syncworker).relstate = SUBREL_STATE_CATCHUP as c_char;
                    (*syncworker).relstate_lsn = Max((*syncworker).relstate_lsn, current_lsn);
                }
                SpinLockRelease(&raw mut (*syncworker).relmutex);

                /* If we told worker to catch up, wait for it. */
                if (*rstate).state == SUBREL_STATE_SYNCWAIT as c_char {
                    /* Signal the sync worker, as it may be waiting for us. */
                    if !(*syncworker).proc_.is_null() {
                        logicalrep_worker_wakeup_ptr(syncworker);
                    }

                    /* Now safe to release the LWLock */
                    LWLockRelease(LogicalRepWorkerLock());

                    if started_tx {
                        /*
                         * We must commit the existing transaction to release
                         * the existing locks before entering a busy loop.
                         * This is required to avoid any undetected deadlocks
                         * due to any existing lock as deadlock detector won't
                         * be able to detect the waits on the latch.
                         *
                         * Also close any tables prior to the commit.
                         */
                        if !rel.is_null() {
                            table_close(rel, NoLock as LOCKMODE);
                            rel = null_mut();
                        }
                        CommitTransactionCommand();
                        pgstat_report_stat(false);
                    }

                    /*
                     * Enter busy loop and wait for synchronization worker to
                     * reach expected state (or die trying).
                     */
                    StartTransactionCommand();
                    started_tx = true;

                    wait_for_table_state_change((*rstate).relid, SUBREL_STATE_SYNCDONE as c_char);
                } else {
                    LWLockRelease(LogicalRepWorkerLock());
                }
            } else {
                /*
                 * If there is no sync worker for this table yet, count
                 * running sync workers for this subscription, while we have
                 * the lock.
                 */
                let nsyncworkers: c_int = logicalrep_sync_worker_count((*MyLogicalRepWorker).subid);
                let hentry: *mut tablesync_start_time_mapping;
                /* uninitialized in the C; set by hash_search */
                let mut found: bool = false;

                /* Now safe to release the LWLock */
                LWLockRelease(LogicalRepWorkerLock());

                hentry = hash_search(
                    last_start_times,
                    (&raw const (*rstate).relid).cast(),
                    HASH_ENTER,
                    &raw mut found,
                ) as *mut tablesync_start_time_mapping;
                if !found {
                    (*hentry).last_start_time = 0;
                }

                launch_sync_worker(
                    WORKERTYPE_TABLESYNC,
                    nsyncworkers,
                    (*rstate).relid,
                    &raw mut (*hentry).last_start_time,
                );
            }
        }
    });

    /* Close table if opened */
    if !rel.is_null() {
        table_close(rel, NoLock as LOCKMODE);
    }

    if started_tx {
        /*
         * Even when the two_phase mode is requested by the user, it remains
         * as 'pending' until all tablesyncs have reached READY state.
         *
         * When this happens, we restart the apply worker and (if the
         * conditions are still ok) then the two_phase tri-state will become
         * 'enabled' at that time.
         *
         * Note: If the subscription has no tables then leave the state as
         * PENDING, which allows ALTER SUBSCRIPTION ... REFRESH PUBLICATION to
         * work.
         */
        if (*MySubscription).twophasestate == LOGICALREP_TWOPHASE_STATE_PENDING as c_char {
            CommandCounterIncrement(); /* make updates visible */
            if AllTablesyncsReady() {
                ereport!(
                    LOG,
                    errmsg!(
                        "logical replication apply worker for subscription \"%s\" will restart so that two_phase can be enabled",
                        (*MySubscription).name
                    )
                );
                should_exit = true;
            }
        }

        CommitTransactionCommand();
        pgstat_report_stat(true);
    }

    if should_exit {
        /*
         * Reset the last-start time for this worker so that the launcher will
         * restart it without waiting for wal_retrieve_retry_interval.
         */
        ApplyLauncherForgetWorkerStartTime((*MySubscription).oid);

        proc_exit(0);
    }
}

/*
 * Create list of columns for COPY based on logical relation mapping.
 */
unsafe fn make_copy_attnamelist(rel: *mut LogicalRepRelMapEntry) -> *mut List {
    let mut attnamelist: *mut List = NIL;
    let mut i: c_int;

    i = 0;
    while i < (*rel).remoterel.natts {
        attnamelist = lappend(
            attnamelist,
            makeString(*(*rel).remoterel.attnames.offset(i as isize)).cast(),
        );
        i += 1;
    }

    attnamelist
}

/*
 * Data source callback for the COPY FROM, which reads from the remote
 * connection and passes the data back to our local COPY.
 */
unsafe extern "C" fn copy_read_data(
    mut outbuf: *mut c_void,
    minread: c_int,
    mut maxread: c_int,
) -> c_int {
    let mut bytesread: c_int = 0;
    let mut avail: c_int;

    /* If there are some leftover data from previous read, use it. */
    avail = (*copybuf).len.wrapping_sub((*copybuf).cursor);
    if avail != 0 {
        if avail > maxread {
            avail = maxread;
        }
        memcpy(
            outbuf,
            (*copybuf).data.offset((*copybuf).cursor as isize).cast(),
            avail as Size,
        );
        (*copybuf).cursor = (*copybuf).cursor.wrapping_add(avail);
        maxread = maxread.wrapping_sub(avail);
        bytesread = bytesread.wrapping_add(avail);
    }

    while maxread > 0 && bytesread < minread {
        let mut fd: pgsocket = PGINVALID_SOCKET;
        let mut len: c_int;
        let mut buf: *mut c_char = null_mut();

        loop {
            /* Try read the data. */
            len = walrcv_receive(LogRepWorkerWalRcvConn, &raw mut buf, &raw mut fd);

            CHECK_FOR_INTERRUPTS();

            if len == 0 {
                break;
            } else if len < 0 {
                return bytesread;
            } else {
                /* Process the data */
                (*copybuf).data = buf;
                (*copybuf).len = len;
                (*copybuf).cursor = 0;

                avail = (*copybuf).len.wrapping_sub((*copybuf).cursor);
                if avail > maxread {
                    avail = maxread;
                }
                memcpy(
                    outbuf,
                    (*copybuf).data.offset((*copybuf).cursor as isize).cast(),
                    avail as Size,
                );
                outbuf = outbuf.cast::<c_char>().offset(avail as isize).cast();
                (*copybuf).cursor = (*copybuf).cursor.wrapping_add(avail);
                maxread = maxread.wrapping_sub(avail);
                bytesread = bytesread.wrapping_add(avail);
            }

            if maxread <= 0 || bytesread >= minread {
                return bytesread;
            }
        }

        /*
         * Wait for more data or latch.
         */
        let _ = WaitLatchOrSocket(
            MyLatch,
            WL_SOCKET_READABLE | WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            fd,
            1000,
            WAIT_EVENT_LOGICAL_SYNC_DATA as uint32,
        );

        ResetLatch(MyLatch);
    }

    bytesread
}

/*
 * Get information about remote relation in similar fashion the RELATION
 * message provides during replication.
 *
 * This function also returns (a) the relation qualifications to be used in
 * the COPY command, and (b) whether the remote relation has published any
 * generated column.
 */
unsafe fn fetch_remote_table_info(
    nspname: *mut c_char,
    relname: *mut c_char,
    lrel: *mut LogicalRepRelation,
    qual: *mut *mut List,
    gencol_published: *mut bool,
) {
    pg_func!(fetch_remote_table_info);

    let mut res: *mut WalRcvExecResult;
    let mut cmd = MaybeUninit::<StringInfoData>::uninit();
    let mut slot: *mut TupleTableSlot;
    let tableRow: [Oid; 3] = [OIDOID as Oid, CHAROID as Oid, CHAROID as Oid];
    let attrRow: [Oid; 5] = [
        INT2OID as Oid,
        TEXTOID as Oid,
        OIDOID as Oid,
        BOOLOID as Oid,
        BOOLOID as Oid,
    ];
    let qualRow: [Oid; 1] = [TEXTOID as Oid];
    /* uninitialized in the C; set by slot_getattr */
    let mut isnull: bool = false;
    let mut natt: c_int;
    let mut pub_names: StringInfo = null_mut();
    let mut included_cols: *mut Bitmapset = null_mut();
    let server_version: c_int = walrcv_server_version(LogRepWorkerWalRcvConn);

    (*lrel).nspname = nspname;
    (*lrel).relname = relname;

    /* First fetch Oid and replica identity. */
    initStringInfo(cmd.as_mut_ptr());
    appendStringInfo!(
        cmd.as_mut_ptr(),
        "SELECT c.oid, c.relreplident, c.relkind\
         \x20 FROM pg_catalog.pg_class c\
         \x20 INNER JOIN pg_catalog.pg_namespace n\
         \x20       ON (c.relnamespace = n.oid)\
         \x20WHERE n.nspname = %s\
         \x20  AND c.relname = %s",
        quote_literal_cstr(nspname),
        quote_literal_cstr(relname)
    );
    res = walrcv_exec(
        LogRepWorkerWalRcvConn,
        (*cmd.as_ptr()).data,
        /* lengthof(tableRow), a size_t converted to int */
        (size_of_val(&tableRow) / size_of::<Oid>()) as c_int,
        tableRow.as_ptr(),
    );

    if (*res).status != WALRCV_OK_TUPLES {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not fetch table info for table \"%s.%s\" from publisher: %s",
                nspname,
                relname,
                (*res).err
            )
        );
    }

    slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
    if !tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("table \"%s.%s\" not found on publisher", nspname, relname)
        );
    }

    (*lrel).remoteid = DatumGetObjectId(slot_getattr(slot, 1, &raw mut isnull));
    Assert!(!isnull);
    (*lrel).replident = DatumGetChar(slot_getattr(slot, 2, &raw mut isnull));
    Assert!(!isnull);
    (*lrel).relkind = DatumGetChar(slot_getattr(slot, 3, &raw mut isnull));
    Assert!(!isnull);

    ExecDropSingleTupleTableSlot(slot);
    walrcv_clear_result(res);

    /*
     * Get column lists for each relation.
     *
     * We need to do this before fetching info about column names and types,
     * so that we can skip columns that should not be replicated.
     */
    if server_version >= 150000 {
        let pubres: *mut WalRcvExecResult;
        let tslot: *mut TupleTableSlot;
        let attrsRow: [Oid; 1] = [INT2VECTOROID as Oid];

        /* Build the pub_names comma-separated string. */
        pub_names = makeStringInfo();
        GetPublicationsStr((*MySubscription).publications, pub_names, true);

        /*
         * Fetch info about column lists for the relation (from all the
         * publications).
         */
        resetStringInfo(cmd.as_mut_ptr());

        if server_version >= 190000 {
            /*
             * We can pass both publication names and relid to
             * pg_get_publication_tables() since version 19.
             */
            appendStringInfo!(
                cmd.as_mut_ptr(),
                "SELECT DISTINCT\
                 \x20 (CASE WHEN (array_length(gpt.attrs, 1) = c.relnatts)\
                 \x20  THEN NULL ELSE gpt.attrs END)\
                 \x20 FROM pg_get_publication_tables(ARRAY[%s], %u) gpt,\
                 \x20 pg_class c\
                 \x20WHERE c.oid = gpt.relid",
                (*pub_names).data,
                (*lrel).remoteid
            );
        } else {
            appendStringInfo!(
                cmd.as_mut_ptr(),
                "SELECT DISTINCT\
                 \x20 (CASE WHEN (array_length(gpt.attrs, 1) = c.relnatts)\
                 \x20  THEN NULL ELSE gpt.attrs END)\
                 \x20 FROM pg_publication p,\
                 \x20 LATERAL pg_get_publication_tables(p.pubname) gpt,\
                 \x20 pg_class c\
                 \x20WHERE gpt.relid = %u AND c.oid = gpt.relid\
                 \x20  AND p.pubname IN ( %s )",
                (*lrel).remoteid,
                (*pub_names).data
            );
        }

        pubres = walrcv_exec(
            LogRepWorkerWalRcvConn,
            (*cmd.as_ptr()).data,
            /* lengthof(attrsRow), a size_t converted to int */
            (size_of_val(&attrsRow) / size_of::<Oid>()) as c_int,
            attrsRow.as_ptr(),
        );

        if (*pubres).status != WALRCV_OK_TUPLES {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "could not fetch column list info for table \"%s.%s\" from publisher: %s",
                    nspname,
                    relname,
                    (*pubres).err
                )
            );
        }

        /*
         * We don't support the case where the column list is different for
         * the same table when combining publications. See comments atop
         * fetch_relation_list. So there should be only one row returned.
         * Although we already checked this when creating the subscription, we
         * still need to check here in case the column list was changed after
         * creating the subscription and before the sync worker is started.
         */
        if tuplestore_tuple_count((*pubres).tuplestore) > 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot use different column lists for table \"%s.%s\" in different publications",
                    nspname,
                    relname
                )
            );
        }

        /*
         * Get the column list and build a single bitmap with the attnums.
         *
         * If we find a NULL value, it means all the columns should be
         * replicated.
         */
        tslot = MakeSingleTupleTableSlot((*pubres).tupledesc, &raw const TTSOpsMinimalTuple);
        if tuplestore_gettupleslot((*pubres).tuplestore, true, false, tslot) {
            let cfval: Datum = slot_getattr(tslot, 1, &raw mut isnull);

            if !isnull {
                let arr: *mut ArrayType;
                let nelems: c_int;
                let elems: *mut int16;

                arr = DatumGetArrayTypeP(cfval);
                nelems = *ARR_DIMS(arr);
                elems = ARR_DATA_PTR(arr) as *mut int16;

                natt = 0;
                while natt < nelems {
                    included_cols =
                        bms_add_member(included_cols, *elems.offset(natt as isize) as c_int);
                    natt += 1;
                }
            }

            ExecClearTuple(tslot);
        }
        ExecDropSingleTupleTableSlot(tslot);

        walrcv_clear_result(pubres);
    }

    /*
     * Now fetch column names and types.
     */
    resetStringInfo(cmd.as_mut_ptr());
    appendStringInfoString(
        cmd.as_mut_ptr(),
        c"SELECT a.attnum,\
          \x20      a.attname,\
          \x20      a.atttypid,\
          \x20      a.attnum = ANY(i.indkey)"
            .as_ptr(),
    );

    /* Generated columns can be replicated since version 18. */
    if server_version >= 180000 {
        appendStringInfoString(cmd.as_mut_ptr(), c", a.attgenerated != ''".as_ptr());
    }

    appendStringInfo!(
        cmd.as_mut_ptr(),
        "  FROM pg_catalog.pg_attribute a\
         \x20 LEFT JOIN pg_catalog.pg_index i\
         \x20      ON (i.indexrelid = pg_get_replica_identity_index(%u))\
         \x20WHERE a.attnum > 0::pg_catalog.int2\
         \x20  AND NOT a.attisdropped %s\
         \x20  AND a.attrelid = %u\
         \x20ORDER BY a.attnum",
        (*lrel).remoteid,
        if server_version >= 120000 && server_version < 180000 {
            c"AND a.attgenerated = ''".as_ptr()
        } else {
            c"".as_ptr()
        },
        (*lrel).remoteid
    );
    res = walrcv_exec(
        LogRepWorkerWalRcvConn,
        (*cmd.as_ptr()).data,
        /* lengthof(attrRow) or lengthof(attrRow) - 1, a size_t converted to int */
        (if server_version >= 180000 {
            size_of_val(&attrRow) / size_of::<Oid>()
        } else {
            size_of_val(&attrRow) / size_of::<Oid>() - 1
        }) as c_int,
        attrRow.as_ptr(),
    );

    if (*res).status != WALRCV_OK_TUPLES {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not fetch table info for table \"%s.%s\" from publisher: %s",
                nspname,
                relname,
                (*res).err
            )
        );
    }

    /* We don't know the number of rows coming, so allocate enough space. */
    (*lrel).attnames = palloc0_array::<*mut c_char>(MaxTupleAttributeNumber as Size);
    (*lrel).atttyps = palloc0_array::<Oid>(MaxTupleAttributeNumber as Size);
    (*lrel).attkeys = null_mut();

    /*
     * Store the columns as a list of names.  Ignore those that are not
     * present in the column list, if there is one.
     */
    natt = 0;
    slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
    while tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
        let rel_colname: *mut c_char;
        let attnum: AttrNumber;

        attnum = DatumGetInt16(slot_getattr(slot, 1, &raw mut isnull));
        Assert!(!isnull);

        /* If the column is not in the column list, skip it. */
        if !included_cols.is_null() && !bms_is_member(attnum as c_int, included_cols) {
            ExecClearTuple(slot);
            continue;
        }

        rel_colname = TextDatumGetCString(slot_getattr(slot, 2, &raw mut isnull));
        Assert!(!isnull);

        *(*lrel).attnames.offset(natt as isize) = rel_colname;
        *(*lrel).atttyps.offset(natt as isize) =
            DatumGetObjectId(slot_getattr(slot, 3, &raw mut isnull));
        Assert!(!isnull);

        if DatumGetBool(slot_getattr(slot, 4, &raw mut isnull)) {
            (*lrel).attkeys = bms_add_member((*lrel).attkeys, natt);
        }

        /* Remember if the remote table has published any generated column. */
        if server_version >= 180000 && !(*gencol_published) {
            *gencol_published = DatumGetBool(slot_getattr(slot, 5, &raw mut isnull));
            Assert!(!isnull);
        }

        /* Should never happen. */
        /* (natt < MaxTupleAttributeNumber here: the error below stops it) */
        natt += 1;
        if natt >= MaxTupleAttributeNumber as c_int {
            elog!(
                ERROR,
                "too many columns in remote table \"%s.%s\"",
                nspname,
                relname
            );
        }

        ExecClearTuple(slot);
    }
    ExecDropSingleTupleTableSlot(slot);

    (*lrel).natts = natt;

    walrcv_clear_result(res);

    /*
     * Get relation's row filter expressions. DISTINCT avoids the same
     * expression of a table in multiple publications from being included
     * multiple times in the final expression.
     *
     * We need to copy the row even if it matches just one of the
     * publications, so we later combine all the quals with OR.
     *
     * For initial synchronization, row filtering can be ignored in following
     * cases:
     *
     * 1) one of the subscribed publications for the table hasn't specified
     * any row filter
     *
     * 2) one of the subscribed publications has puballtables set to true
     *
     * 3) one of the subscribed publications is declared as TABLES IN SCHEMA
     * that includes this relation
     */
    if server_version >= 150000 {
        /* Reuse the already-built pub_names. */
        Assert!(!pub_names.is_null());

        /* Check for row filters. */
        resetStringInfo(cmd.as_mut_ptr());

        if server_version >= 190000 {
            /*
             * We can pass both publication names and relid to
             * pg_get_publication_tables() since version 19.
             */
            appendStringInfo!(
                cmd.as_mut_ptr(),
                "SELECT DISTINCT pg_get_expr(gpt.qual, gpt.relid)\
                 \x20 FROM pg_get_publication_tables(ARRAY[%s], %u) gpt",
                (*pub_names).data,
                (*lrel).remoteid
            );
        } else {
            appendStringInfo!(
                cmd.as_mut_ptr(),
                "SELECT DISTINCT pg_get_expr(gpt.qual, gpt.relid)\
                 \x20 FROM pg_publication p,\
                 \x20 LATERAL pg_get_publication_tables(p.pubname) gpt\
                 \x20WHERE gpt.relid = %u\
                 \x20  AND p.pubname IN ( %s )",
                (*lrel).remoteid,
                (*pub_names).data
            );
        }

        res = walrcv_exec(
            LogRepWorkerWalRcvConn,
            (*cmd.as_ptr()).data,
            1,
            qualRow.as_ptr(),
        );

        if (*res).status != WALRCV_OK_TUPLES {
            ereport!(
                ERROR,
                errmsg!(
                    "could not fetch table WHERE clause info for table \"%s.%s\" from publisher: %s",
                    nspname,
                    relname,
                    (*res).err
                )
            );
        }

        /*
         * Multiple row filter expressions for the same table will be combined
         * by COPY using OR. If any of the filter expressions for this table
         * are null, it means the whole table will be copied. In this case it
         * is not necessary to construct a unified row filter expression at
         * all.
         */
        slot = MakeSingleTupleTableSlot((*res).tupledesc, &raw const TTSOpsMinimalTuple);
        while tuplestore_gettupleslot((*res).tuplestore, true, false, slot) {
            let rf: Datum = slot_getattr(slot, 1, &raw mut isnull);

            if !isnull {
                *qual = lappend(*qual, makeString(TextDatumGetCString(rf)).cast());
            } else {
                /* Ignore filters and cleanup as necessary. */
                if !(*qual).is_null() {
                    list_free_deep(*qual);
                    *qual = NIL;
                }
                break;
            }

            ExecClearTuple(slot);
        }
        ExecDropSingleTupleTableSlot(slot);

        walrcv_clear_result(res);
        destroyStringInfo(pub_names);
    }

    pfree((*cmd.as_ptr()).data.cast());
}

/*
 * Copy existing data of a table from publisher.
 *
 * Caller is responsible for locking the local relation.
 */
unsafe fn copy_table(rel: Relation) {
    pg_func!(copy_table);

    let relmapentry: *mut LogicalRepRelMapEntry;
    /* uninitialized in the C; fetch_remote_table_info sets every field */
    let mut lrel: LogicalRepRelation = MaybeUninit::zeroed().assume_init();
    let mut qual: *mut List = NIL;
    let res: *mut WalRcvExecResult;
    let mut cmd = MaybeUninit::<StringInfoData>::uninit();
    let cstate: CopyFromState;
    let attnamelist: *mut List;
    let pstate: *mut ParseState;
    let mut options: *mut List = NIL;
    let mut gencol_published: bool = false;
    let server_version: c_int = walrcv_server_version(LogRepWorkerWalRcvConn);

    /* Get the publisher relation info. */
    fetch_remote_table_info(
        get_namespace_name(RelationGetNamespace(rel)),
        RelationGetRelationName(rel),
        &raw mut lrel,
        &raw mut qual,
        &raw mut gencol_published,
    );

    /* Put the relation into relmap. */
    logicalrep_relmap_update(&raw mut lrel);

    /* Map the publisher relation to local one. */
    relmapentry = logicalrep_rel_open(lrel.remoteid, NoLock as LOCKMODE);
    Assert!(rel == (*relmapentry).localrel);

    /* Start copy on the publisher. */
    initStringInfo(cmd.as_mut_ptr());

    /*
     * Regular or partitioned table with no row filter or generated columns.
     *
     * "COPY table TO" on a partitioned table is supported since v19.
     */
    if (lrel.relkind == RELKIND_RELATION as c_char
        || (lrel.relkind == RELKIND_PARTITIONED_TABLE as c_char && server_version >= 190000))
        && qual == NIL
        && !gencol_published
    {
        appendStringInfo!(
            cmd.as_mut_ptr(),
            "COPY %s",
            quote_qualified_identifier(lrel.nspname, lrel.relname)
        );

        /* If the table has columns, then specify the columns */
        if lrel.natts != 0 {
            appendStringInfoString(cmd.as_mut_ptr(), c" (".as_ptr());

            /*
             * XXX Do we need to list the columns in all cases? Maybe we're
             * replicating all columns?
             */
            let mut i: c_int = 0;
            while i < lrel.natts {
                if i > 0 {
                    appendStringInfoString(cmd.as_mut_ptr(), c", ".as_ptr());
                }

                appendStringInfoString(
                    cmd.as_mut_ptr(),
                    quote_identifier(*lrel.attnames.offset(i as isize)),
                );
                i += 1;
            }

            appendStringInfoChar(cmd.as_mut_ptr(), b')' as c_char);
        }

        appendStringInfoString(cmd.as_mut_ptr(), c" TO STDOUT".as_ptr());
    } else {
        /*
         * For non-tables and tables with row filters, we need to do COPY
         * (SELECT ...), but we can't just do SELECT * because we may need to
         * copy only subset of columns including generated columns. For tables
         * with any row filters, build a SELECT query with OR'ed row filters
         * for COPY.
         *
         * We also need to use this same COPY (SELECT ...) syntax when
         * generated columns are published, because copy of generated columns
         * is not supported by the normal COPY.
         */
        appendStringInfoString(cmd.as_mut_ptr(), c"COPY (SELECT ".as_ptr());
        let mut i: c_int = 0;
        while i < lrel.natts {
            appendStringInfoString(
                cmd.as_mut_ptr(),
                quote_identifier(*lrel.attnames.offset(i as isize)),
            );
            /* (lrel.natts >= 1 here: the loop runs only then) */
            if i < lrel.natts - 1 {
                appendStringInfoString(cmd.as_mut_ptr(), c", ".as_ptr());
            }
            i += 1;
        }

        appendStringInfoString(cmd.as_mut_ptr(), c" FROM ".as_ptr());

        /*
         * For regular tables, make sure we don't copy data from a child that
         * inherits the named table as those will be copied separately.
         */
        if lrel.relkind == RELKIND_RELATION as c_char {
            appendStringInfoString(cmd.as_mut_ptr(), c"ONLY ".as_ptr());
        }

        appendStringInfoString(
            cmd.as_mut_ptr(),
            quote_qualified_identifier(lrel.nspname, lrel.relname),
        );
        /* list of OR'ed filters */
        if qual != NIL {
            let mut lc: *mut ListCell;
            let mut q: *mut c_char = strVal(*linitial(qual));

            appendStringInfo!(cmd.as_mut_ptr(), " WHERE %s", q);
            for_each_from!(lc, qual, 1, {
                q = strVal(*lfirst(lc));
                appendStringInfo!(cmd.as_mut_ptr(), " OR %s", q);
            });
            list_free_deep(qual);
        }

        appendStringInfoString(cmd.as_mut_ptr(), c") TO STDOUT".as_ptr());
    }

    /*
     * Prior to v16, initial table synchronization will use text format even
     * if the binary option is enabled for a subscription.
     */
    if server_version >= 160000 && (*MySubscription).binary {
        appendStringInfoString(cmd.as_mut_ptr(), c" WITH (FORMAT binary)".as_ptr());
        options = list_make1(makeDefElem(
            c"format".as_ptr().cast_mut(),
            makeString(c"binary".as_ptr().cast_mut()) as *mut Node,
            -1,
        ));
    }

    res = walrcv_exec(LogRepWorkerWalRcvConn, (*cmd.as_ptr()).data, 0, null());
    pfree((*cmd.as_ptr()).data.cast());
    if (*res).status != WALRCV_OK_COPY_OUT {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "could not start initial contents copy for table \"%s.%s\": %s",
                lrel.nspname,
                lrel.relname,
                (*res).err
            )
        );
    }
    walrcv_clear_result(res);

    copybuf = makeStringInfo();

    pstate = make_parsestate(null_mut());
    let _ = addRangeTableEntryForRelation(
        pstate,
        rel,
        AccessShareLock as LOCKMODE,
        null_mut(),
        false,
        false,
    );

    attnamelist = make_copy_attnamelist(relmapentry);
    cstate = BeginCopyFrom(
        pstate,
        rel,
        null_mut(),
        null(),
        false,
        Some(copy_read_data),
        attnamelist,
        options,
    );

    /* Do the copy */
    let _ = CopyFrom(cstate);
    EndCopyFrom(cstate);

    logicalrep_rel_close(relmapentry, NoLock as LOCKMODE);
}

/*
 * Determine the tablesync slot name.
 *
 * The name must not exceed NAMEDATALEN - 1 because of remote node constraints
 * on slot name length. We append system_identifier to avoid slot_name
 * collision with subscriptions in other clusters. With the current scheme
 * pg_%u_sync_%u_UINT64_FORMAT (3 + 10 + 6 + 10 + 20 + '\0'), the maximum
 * length of slot_name will be 50.
 *
 * The returned slot name is stored in the supplied buffer (syncslotname) with
 * the given size.
 *
 * Note: We don't use the subscription slot name as part of tablesync slot name
 * because we are responsible for cleaning up these slots and it could become
 * impossible to recalculate what name to cleanup if the subscription slot name
 * had changed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReplicationSlotNameForTablesync(
    suboid: Oid,
    relid: Oid,
    syncslotname: *mut c_char,
    szslot: Size,
) {
    /* "pg_%u_sync_%u_" UINT64_FORMAT; UINT64_FORMAT is "%" PRIu64 */
    snprintf!(
        syncslotname,
        szslot,
        "pg_%u_sync_%u_%llu",
        suboid,
        relid,
        GetSystemIdentifier()
    );
}

/*
 * Start syncing the table in the sync worker.
 *
 * If nothing needs to be done to sync the table, we exit the worker without
 * any further action.
 *
 * The returned slot name is palloc'ed in current memory context.
 */
unsafe fn LogicalRepSyncTableStart(origin_startpos: *mut XLogRecPtr) -> *mut c_char {
    pg_func!(LogicalRepSyncTableStart);

    let slotname: *mut c_char;
    /* uninitialized in the C; set by walrcv_connect on failure */
    let mut err: *mut c_char = null_mut();
    let relstate: c_char;
    /* uninitialized in the C; set by GetSubscriptionRelState */
    let mut relstate_lsn: XLogRecPtr = 0;
    let rel: Relation;
    let aclresult: AclResult;
    let mut res: *mut WalRcvExecResult;
    /* uninitialized in the C; filled in by ReplicationOriginNameForLogicalRep */
    let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut originid: ReplOriginId;
    let mut ucxt = MaybeUninit::<UserContext>::uninit();
    let must_use_password: bool;
    let run_as_owner: bool;

    /* Check the state of the table synchronization. */
    StartTransactionCommand();
    relstate = GetSubscriptionRelState(
        (*MyLogicalRepWorker).subid,
        (*MyLogicalRepWorker).relid,
        &raw mut relstate_lsn,
    );
    CommitTransactionCommand();

    /* Is the use of a password mandatory? */
    must_use_password = (*MySubscription).passwordrequired && !(*MySubscription).ownersuperuser;

    SpinLockAcquire(&raw mut (*MyLogicalRepWorker).relmutex);
    (*MyLogicalRepWorker).relstate = relstate;
    (*MyLogicalRepWorker).relstate_lsn = relstate_lsn;
    SpinLockRelease(&raw mut (*MyLogicalRepWorker).relmutex);

    /*
     * If synchronization is already done or no longer necessary, exit now
     * that we've updated shared memory state.
     */
    match relstate as u8 {
        SUBREL_STATE_SYNCDONE | SUBREL_STATE_READY | SUBREL_STATE_UNKNOWN => {
            FinishSyncWorker(); /* doesn't return */
        }
        _ => {}
    }

    /* Calculate the name of the tablesync slot. */
    slotname = palloc(NAMEDATALEN as Size) as *mut c_char;
    ReplicationSlotNameForTablesync(
        (*MySubscription).oid,
        (*MyLogicalRepWorker).relid,
        slotname,
        NAMEDATALEN as Size,
    );

    /*
     * Here we use the slot name instead of the subscription name as the
     * application_name, so that it is different from the leader apply worker,
     * so that synchronous replication can distinguish them.
     */
    LogRepWorkerWalRcvConn = walrcv_connect(
        MySubscriptionConninfo,
        true,
        true,
        must_use_password,
        slotname,
        &raw mut err,
    );
    if LogRepWorkerWalRcvConn.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "table synchronization worker for subscription \"%s\" could not connect to the publisher: %s",
                (*MySubscription).name,
                err
            )
        );
    }

    Assert!(
        (*MyLogicalRepWorker).relstate == SUBREL_STATE_INIT as c_char
            || (*MyLogicalRepWorker).relstate == SUBREL_STATE_DATASYNC as c_char
            || (*MyLogicalRepWorker).relstate == SUBREL_STATE_FINISHEDCOPY as c_char
    );

    /* Assign the origin tracking record name. */
    ReplicationOriginNameForLogicalRep(
        (*MySubscription).oid,
        (*MyLogicalRepWorker).relid,
        originname.as_mut_ptr(),
        size_of_val(&originname),
    );

    'copy_table_done: {
        if (*MyLogicalRepWorker).relstate == SUBREL_STATE_DATASYNC as c_char {
            /*
             * We have previously errored out before finishing the copy so the
             * replication slot might exist. We want to remove the slot if it
             * already exists and proceed.
             *
             * XXX We could also instead try to drop the slot, last time we failed
             * but for that, we might need to clean up the copy state as it might
             * be in the middle of fetching the rows. Also, if there is a network
             * breakdown then it wouldn't have succeeded so trying it next time
             * seems like a better bet.
             */
            ReplicationSlotDropAtPubNode(LogRepWorkerWalRcvConn, slotname, true);
        } else if (*MyLogicalRepWorker).relstate == SUBREL_STATE_FINISHEDCOPY as c_char {
            /*
             * The COPY phase was previously done, but tablesync then crashed
             * before it was able to finish normally.
             */
            StartTransactionCommand();

            /*
             * The origin tracking name must already exist. It was created first
             * time this tablesync was launched.
             */
            originid = replorigin_by_name(originname.as_ptr(), false);
            replorigin_session_setup(originid, 0);
            replorigin_xact_state.origin = originid;
            *origin_startpos = replorigin_session_get_progress(false);

            CommitTransactionCommand();

            break 'copy_table_done;
        }

        SpinLockAcquire(&raw mut (*MyLogicalRepWorker).relmutex);
        (*MyLogicalRepWorker).relstate = SUBREL_STATE_DATASYNC as c_char;
        (*MyLogicalRepWorker).relstate_lsn = InvalidXLogRecPtr as XLogRecPtr;
        SpinLockRelease(&raw mut (*MyLogicalRepWorker).relmutex);

        /*
         * Update the state, create the replication origin, and make them visible
         * to others.
         */
        StartTransactionCommand();
        UpdateSubscriptionRelState(
            (*MyLogicalRepWorker).subid,
            (*MyLogicalRepWorker).relid,
            (*MyLogicalRepWorker).relstate,
            (*MyLogicalRepWorker).relstate_lsn,
            false,
        );

        /*
         * Create the replication origin in a separate transaction from the one
         * that sets up the origin in shared memory. This prevents the risk that
         * changes to the origin in shared memory cannot be rolled back if the
         * transaction aborts.
         */
        originid = replorigin_by_name(originname.as_ptr(), true);
        if !OidIsValid(originid as Oid) {
            originid = replorigin_create(originname.as_ptr());
        }

        CommitTransactionCommand();
        pgstat_report_stat(true);

        StartTransactionCommand();

        /*
         * Use a standard write lock here. It might be better to disallow access
         * to the table while it's being synchronized. But we don't want to block
         * the main apply process from working and it has to open the relation in
         * RowExclusiveLock when remapping remote relation id to local one.
         */
        rel = table_open((*MyLogicalRepWorker).relid, RowExclusiveLock as LOCKMODE);

        /*
         * Start a transaction in the remote node in REPEATABLE READ mode.  This
         * ensures that both the replication slot we create (see below) and the
         * COPY are consistent with each other.
         */
        res = walrcv_exec(
            LogRepWorkerWalRcvConn,
            c"BEGIN READ ONLY ISOLATION LEVEL REPEATABLE READ".as_ptr(),
            0,
            null(),
        );
        if (*res).status != WALRCV_OK_COMMAND {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "table copy could not start transaction on publisher: %s",
                    (*res).err
                )
            );
        }
        walrcv_clear_result(res);

        /*
         * Create a new permanent logical decoding slot. This slot will be used
         * for the catchup phase after COPY is done, so tell it to use the
         * snapshot to make the final data consistent.
         */
        walrcv_create_slot(
            LogRepWorkerWalRcvConn,
            slotname,
            false, /* permanent */
            false, /* two_phase */
            (*MySubscription).failover,
            CRS_USE_SNAPSHOT,
            origin_startpos,
        );

        /*
         * Advance the origin to the LSN got from walrcv_create_slot and then set
         * up the origin. The advancement is WAL logged for the purpose of
         * recovery. Locks are to prevent the replication origin from vanishing
         * while advancing.
         *
         * The purpose of doing these before the copy is to avoid doing the copy
         * again due to any error in advancing or setting up origin tracking.
         */
        LockRelationOid(
            ReplicationOriginRelationId as Oid,
            RowExclusiveLock as LOCKMODE,
        );
        replorigin_advance(
            originid,
            *origin_startpos,
            InvalidXLogRecPtr as XLogRecPtr,
            true, /* go backward */
            true, /* WAL log */
        );
        UnlockRelationOid(
            ReplicationOriginRelationId as Oid,
            RowExclusiveLock as LOCKMODE,
        );

        replorigin_session_setup(originid, 0);
        replorigin_xact_state.origin = originid;

        /*
         * If the user did not opt to run as the owner of the subscription
         * ('run_as_owner'), then copy the table as the owner of the table.
         */
        run_as_owner = (*MySubscription).runasowner;
        if !run_as_owner {
            SwitchToUntrustedUser((*(*rel).rd_rel).relowner, ucxt.as_mut_ptr());
        }

        /*
         * Check that our table sync worker has permission to insert into the
         * target table.
         */
        aclresult = pg_class_aclcheck(RelationGetRelid(rel), GetUserId(), ACL_INSERT as AclMode);
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                get_relkind_objtype((*(*rel).rd_rel).relkind),
                RelationGetRelationName(rel),
            );
        }

        /*
         * COPY FROM does not honor RLS policies.  That is not a problem for
         * subscriptions owned by roles with BYPASSRLS privilege (or superuser,
         * who has it implicitly), but other roles should not be able to
         * circumvent RLS.  Disallow logical replication into RLS enabled
         * relations for such roles.
         */
        if check_enable_rls(RelationGetRelid(rel), InvalidOid, false) == RLS_ENABLED as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "user \"%s\" cannot replicate into relation with row-level security enabled: \"%s\"",
                    GetUserNameFromId(GetUserId(), true),
                    RelationGetRelationName(rel)
                )
            );
        }

        /* Now do the initial data copy */
        PushActiveSnapshot(GetTransactionSnapshot());
        copy_table(rel);
        PopActiveSnapshot();

        res = walrcv_exec(LogRepWorkerWalRcvConn, c"COMMIT".as_ptr(), 0, null());
        if (*res).status != WALRCV_OK_COMMAND {
            ereport!(
                ERROR,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!(
                    "table copy could not finish transaction on publisher: %s",
                    (*res).err
                )
            );
        }
        walrcv_clear_result(res);

        if !run_as_owner {
            RestoreUserContext(ucxt.as_mut_ptr());
        }

        table_close(rel, NoLock as LOCKMODE);

        /* Make the copy visible. */
        CommandCounterIncrement();

        /*
         * Update the persisted state to indicate the COPY phase is done; make it
         * visible to others.
         */
        UpdateSubscriptionRelState(
            (*MyLogicalRepWorker).subid,
            (*MyLogicalRepWorker).relid,
            SUBREL_STATE_FINISHEDCOPY as c_char,
            (*MyLogicalRepWorker).relstate_lsn,
            false,
        );

        CommitTransactionCommand();
    }

    /* copy_table_done: */

    elog!(
        DEBUG1,
        "LogicalRepSyncTableStart: '%s' origin_startpos lsn %X/%08X",
        originname.as_ptr(),
        /* LSN_FORMAT_ARGS(*origin_startpos) */
        (*origin_startpos >> 32) as uint32,
        *origin_startpos as uint32
    );

    /*
     * We are done with the initial data synchronization, update the state.
     */
    SpinLockAcquire(&raw mut (*MyLogicalRepWorker).relmutex);
    (*MyLogicalRepWorker).relstate = SUBREL_STATE_SYNCWAIT as c_char;
    (*MyLogicalRepWorker).relstate_lsn = *origin_startpos;
    SpinLockRelease(&raw mut (*MyLogicalRepWorker).relmutex);

    /*
     * Finally, wait until the leader apply worker tells us to catch up and
     * then return to let LogicalRepApplyLoop do it.
     */
    wait_for_worker_state_change(SUBREL_STATE_CATCHUP as c_char);
    slotname
}

/*
 * Execute the initial sync with error handling. Disable the subscription,
 * if it's required.
 *
 * Allocate the slot name in long-lived context on return. Note that we don't
 * handle FATAL errors which are probably because of system resource error and
 * are not repeatable.
 */
unsafe fn start_table_sync(origin_startpos: *mut XLogRecPtr, slotname: *mut *mut c_char) {
    pg_func!(start_table_sync);

    /* written in the PG_TRY body: initialized (RULES.md section 7) */
    let mut sync_slotname: *mut c_char = null_mut();

    Assert!(am_tablesync_worker());

    let mut pg_try = PG_TRY(|| {
        /* Call initial sync. */
        sync_slotname = LogicalRepSyncTableStart(origin_startpos);
    });
    if PG_CATCH(&mut pg_try) {
        if (*MySubscription).disableonerr {
            DisableSubscriptionAndExit();
        } else {
            /*
             * Report the worker failed during table synchronization. Abort
             * the current transaction so that the stats message is sent in an
             * idle state.
             */
            AbortOutOfAnyTransaction();
            pgstat_report_subscription_error((*MySubscription).oid);

            PG_RE_THROW();
        }
    }
    PG_END_TRY(pg_try);

    /* allocate slot name in long-lived context */
    *slotname = MemoryContextStrdup(ApplyContext, sync_slotname);
    pfree(sync_slotname.cast());
}

/*
 * Runs the tablesync worker.
 *
 * It starts syncing tables. After a successful sync, sets streaming options
 * and starts streaming to catchup with apply worker.
 */
unsafe fn run_tablesync_worker() {
    /* uninitialized in the C; filled in by ReplicationOriginNameForLogicalRep */
    let mut originname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut origin_startpos: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut slotname: *mut c_char = null_mut();
    let mut options = MaybeUninit::<WalRcvStreamOptions>::uninit();

    start_table_sync(&raw mut origin_startpos, &raw mut slotname);

    ReplicationOriginNameForLogicalRep(
        (*MySubscription).oid,
        (*MyLogicalRepWorker).relid,
        originname.as_mut_ptr(),
        size_of_val(&originname),
    );

    set_apply_error_context_origin(originname.as_mut_ptr());

    set_stream_options(options.as_mut_ptr(), slotname, &raw mut origin_startpos);

    walrcv_startstreaming(LogRepWorkerWalRcvConn, options.as_ptr());

    /* Apply the changes till we catchup with the apply worker. */
    start_apply(origin_startpos);
}

/* Logical Replication Tablesync worker entry point */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TableSyncWorkerMain(main_arg: Datum) {
    let worker_slot: c_int = DatumGetInt32(main_arg);

    SetupApplyOrSyncWorker(worker_slot);

    run_tablesync_worker();

    FinishSyncWorker();
}

/*
 * If the subscription has no tables then return false.
 *
 * Otherwise, are all tablesyncs READY?
 *
 * Note: This function is not suitable to be called from outside of apply or
 * tablesync workers because MySubscription needs to be already initialized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllTablesyncsReady() -> bool {
    /* uninitialized in the C; set by FetchRelationStates */
    let mut started_tx: bool = false;
    /* uninitialized in the C; set by FetchRelationStates */
    let mut has_tables: bool = false;

    /* We need up-to-date sync state info for subscription tables here. */
    FetchRelationStates(&raw mut has_tables, null_mut(), &raw mut started_tx);

    if started_tx {
        CommitTransactionCommand();
        pgstat_report_stat(true);
    }

    /*
     * Return false when there are no tables in subscription or not all tables
     * are in ready state; true otherwise.
     */
    has_tables && (table_states_not_ready == NIL)
}

/*
 * Return whether the subscription currently has any tables.
 *
 * Note: Unlike HasSubscriptionTables(), this function relies on cached
 * information for subscription tables. Additionally, it should not be
 * invoked outside of apply or tablesync workers, as MySubscription must be
 * initialized first.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HasSubscriptionTablesCached() -> bool {
    /* uninitialized in the C; set by FetchRelationStates */
    let mut started_tx: bool = false;
    /* uninitialized in the C; set by FetchRelationStates */
    let mut has_tables: bool = false;

    /* We need up-to-date subscription tables info here */
    FetchRelationStates(&raw mut has_tables, null_mut(), &raw mut started_tx);

    if started_tx {
        CommitTransactionCommand();
        pgstat_report_stat(true);
    }

    has_tables
}

/*
 * Update the two_phase state of the specified subscription in pg_subscription.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateTwoPhaseState(suboid: Oid, new_state: c_char) {
    pg_func!(UpdateTwoPhaseState);

    let rel: Relation;
    let mut tup: HeapTuple;
    /* uninitialized in the C; memset below */
    let mut nulls: [bool; Natts_pg_subscription as usize] = [false; Natts_pg_subscription as usize];
    /* uninitialized in the C; memset below */
    let mut replaces: [bool; Natts_pg_subscription as usize] =
        [false; Natts_pg_subscription as usize];
    /* uninitialized in the C; memset below */
    let mut values: [Datum; Natts_pg_subscription as usize] = [0; Natts_pg_subscription as usize];

    Assert!(
        new_state == LOGICALREP_TWOPHASE_STATE_DISABLED as c_char
            || new_state == LOGICALREP_TWOPHASE_STATE_PENDING as c_char
            || new_state == LOGICALREP_TWOPHASE_STATE_ENABLED as c_char
    );

    rel = table_open(SubscriptionRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tup = SearchSysCacheCopy1(SUBSCRIPTIONOID, ObjectIdGetDatum(suboid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for subscription oid %u", suboid);
    }

    /* Form a new tuple. */
    memset(values.as_mut_ptr().cast(), 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );
    memset(
        replaces.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&replaces),
    );

    /* And update/set two_phase state */
    values[(Anum_pg_subscription_subtwophasestate - 1) as usize] = CharGetDatum(new_state);
    replaces[(Anum_pg_subscription_subtwophasestate - 1) as usize] = true;

    tup = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        values.as_ptr(),
        nulls.as_ptr(),
        replaces.as_ptr(),
    );
    CatalogTupleUpdate(rel, &raw const (*tup).t_self, tup);

    heap_freetuple(tup);
    table_close(rel, RowExclusiveLock as LOCKMODE);
}
