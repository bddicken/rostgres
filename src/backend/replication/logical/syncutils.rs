/*-------------------------------------------------------------------------
 * syncutils.rs
 *	  PostgreSQL logical replication: common synchronization code
 *
 * Copyright (c) 2025-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/syncutils.rs
 *
 * NOTES
 *	  This file contains code common for synchronization workers.
 *
 * Ported from syncutils.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::mem::size_of;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(FinishSyncWorker());
pg_check_decl!(InvalidateSyncingRelStates(_, _, _));
pg_check_decl!(launch_sync_worker(_, _, _, _));
pg_check_decl!(ProcessSyncingRelations(_));
pg_check_decl!(FetchRelationStates(_, _, _));

/*
 * Enum for phases of the subscription relations state.
 *
 * SYNC_RELATIONS_STATE_NEEDS_REBUILD indicates that the subscription relations
 * state is no longer valid, and the subscription relations should be rebuilt.
 *
 * SYNC_RELATIONS_STATE_REBUILD_STARTED indicates that the subscription
 * relations state is being rebuilt.
 *
 * SYNC_RELATIONS_STATE_VALID indicates that the subscription relation state is
 * up-to-date and valid.
 *
 * (A C enum whose values are all nonnegative: its type is unsigned int, as
 * the compilers Postgres supports choose.)
 */
type SyncingRelationsState = c_uint;
const SYNC_RELATIONS_STATE_NEEDS_REBUILD: SyncingRelationsState = 0;
const SYNC_RELATIONS_STATE_REBUILD_STARTED: SyncingRelationsState = 1;
const SYNC_RELATIONS_STATE_VALID: SyncingRelationsState = 2;

static mut relation_states_validity: SyncingRelationsState = SYNC_RELATIONS_STATE_NEEDS_REBUILD;

/*
 * Exit routine for synchronization worker.
 *
 * pg_noreturn in the C; the bindings give it no result, and so does the port
 * (it ends in proc_exit(), which does not return).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FinishSyncWorker() {
    pg_func!(FinishSyncWorker);
    Assert!(am_sequencesync_worker() || am_tablesync_worker());

    /*
     * Commit any outstanding transaction. This is the usual case, unless
     * there was nothing to do for the table.
     */
    if IsTransactionState() {
        CommitTransactionCommand();
        pgstat_report_stat(true);
    }

    /* And flush all writes. */
    XLogFlush(GetXLogWriteRecPtr());

    if am_sequencesync_worker() {
        ereport!(
            LOG,
            errmsg!(
                "logical replication sequence synchronization worker for subscription \"%s\" has finished",
                (*MySubscription).name
            )
        );

        /*
         * Reset last_seqsync_start_time, so that next time a sequencesync
         * worker is needed it can be started promptly.
         */
        logicalrep_reset_seqsync_start_time();
    } else {
        StartTransactionCommand();
        ereport!(
            LOG,
            errmsg!(
                "logical replication table synchronization worker for subscription \"%s\", table \"%s\" has finished",
                (*MySubscription).name,
                get_rel_name((*MyLogicalRepWorker).relid)
            )
        );
        CommitTransactionCommand();

        /* Find the leader apply worker and signal it. */
        logicalrep_worker_wakeup(WORKERTYPE_APPLY, (*MyLogicalRepWorker).subid, InvalidOid);
    }

    /* Stop gracefully */
    proc_exit(0);
}

/*
 * Callback from syscache invalidation.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* the arguments are unused, as in the C */
pub unsafe extern "C" fn InvalidateSyncingRelStates(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    relation_states_validity = SYNC_RELATIONS_STATE_NEEDS_REBUILD;
}

/*
 * Attempt to launch a sync worker for one or more sequences or a table, if
 * a worker slot is available and the retry interval has elapsed.
 *
 * wtype: sync worker type.
 * nsyncworkers: Number of currently running sync workers for the subscription.
 * relid:  InvalidOid for sequencesync worker, actual relid for tablesync
 * worker.
 * last_start_time: Pointer to the last start time of the worker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn launch_sync_worker(
    wtype: LogicalRepWorkerType,
    nsyncworkers: c_int,
    relid: Oid,
    last_start_time: *mut TimestampTz,
) {
    pg_func!(launch_sync_worker);
    let now: TimestampTz;

    Assert!(
        (wtype == WORKERTYPE_TABLESYNC && OidIsValid(relid))
            || (wtype == WORKERTYPE_SEQUENCESYNC && !OidIsValid(relid))
    );

    /* If there is a free sync worker slot, start a new sync worker */
    if nsyncworkers >= max_sync_workers_per_subscription {
        return;
    }

    now = GetCurrentTimestamp();

    if (*last_start_time) == 0
        || TimestampDifferenceExceeds(*last_start_time, now, wal_retrieve_retry_interval)
    {
        /*
         * Set the last_start_time even if we fail to start the worker, so
         * that we won't retry until wal_retrieve_retry_interval has elapsed.
         */
        *last_start_time = now;
        let _ = logicalrep_worker_launch(
            wtype,
            (*MyLogicalRepWorker).dbid,
            (*MySubscription).oid,
            (*MySubscription).name,
            (*MyLogicalRepWorker).userid,
            relid,
            DSM_HANDLE_INVALID as dsm_handle,
            false,
        );
    }
}

/*
 * Process possible state change(s) of relations that are being synchronized
 * and start new tablesync workers for the newly added tables. Also, start a
 * new sequencesync worker for the newly added sequences.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessSyncingRelations(current_lsn: XLogRecPtr) {
    pg_func!(ProcessSyncingRelations);
    match (*MyLogicalRepWorker).type_ {
        WORKERTYPE_PARALLEL_APPLY => {
            /*
             * Skip for parallel apply workers because they only operate on
             * tables that are in a READY state. See pa_can_start() and
             * should_apply_changes_for_rel().
             */
        }

        WORKERTYPE_TABLESYNC => {
            ProcessSyncingTablesForSync(current_lsn);
        }

        WORKERTYPE_APPLY => {
            ProcessSyncingTablesForApply(current_lsn);
            ProcessSequencesForSync();
        }

        WORKERTYPE_SEQUENCESYNC => {
            /* Should never happen. */
            elog!(
                ERROR,
                "sequence synchronization worker is not expected to process relations"
            );
        }

        WORKERTYPE_UNKNOWN => {
            /* Should never happen. */
            elog!(ERROR, "Unknown worker type");
        }

        /* the C's switch names every value and has no default */
        _ => {}
    }
}

/*
 * Common code to fetch the up-to-date sync state info for tables and sequences.
 *
 * The pg_subscription_rel catalog is shared by tables and sequences. Changes
 * to either sequences or tables can affect the validity of relation states, so
 * we identify non-READY tables and non-READY sequences together to ensure
 * consistency.
 *
 * has_pending_subtables: true if the subscription has one or more tables that
 * are not in READY state, otherwise false.
 * has_pending_subsequences: true if the subscription has one or more sequences
 * that are not in READY state, otherwise false.
 */
/*
 * has_subtables and has_subsequences_non_ready are declared as static,
 * since the same value can be used until the system table is invalidated.
 *
 * (Static locals of FetchRelationStates in the C.)
 */
static mut has_subtables: bool = false;
static mut has_subsequences_non_ready: bool = false;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FetchRelationStates(
    has_pending_subtables: *mut bool,
    has_pending_subsequences: *mut bool,
    started_tx: *mut bool,
) {
    *started_tx = false;

    if relation_states_validity != SYNC_RELATIONS_STATE_VALID {
        let oldctx: MemoryContext;
        let rstates: *mut List;
        let mut rstate: *mut SubscriptionRelState;

        relation_states_validity = SYNC_RELATIONS_STATE_REBUILD_STARTED;
        has_subsequences_non_ready = false;

        /* Clean the old lists. */
        list_free_deep(table_states_not_ready);
        table_states_not_ready = NIL;

        if !IsTransactionState() {
            StartTransactionCommand();
            *started_tx = true;
        }

        /* Fetch tables and sequences that are in non-READY state. */
        rstates = GetSubscriptionRelations((*MySubscription).oid, true, true, true);

        /* Allocate the tracking info in a permanent memory context. */
        oldctx = MemoryContextSwitchTo(CacheMemoryContext);
        foreach_ptr!(SubscriptionRelState, subrel, subrel__state, rstates, {
            if get_rel_relkind((*subrel).relid) == RELKIND_SEQUENCE as c_char {
                has_subsequences_non_ready = true;
            } else {
                rstate = palloc_object::<SubscriptionRelState>();
                memcpy(
                    rstate.cast(),
                    subrel.cast_const().cast(),
                    size_of::<SubscriptionRelState>(),
                );
                table_states_not_ready = lappend(table_states_not_ready, rstate.cast());
            }
        });
        MemoryContextSwitchTo(oldctx);

        /*
         * Does the subscription have tables?
         *
         * If there were not-READY tables found then we know it does. But if
         * table_states_not_ready was empty we still need to check again to
         * see if there are 0 tables.
         */
        has_subtables =
            (table_states_not_ready != NIL) || HasSubscriptionTables((*MySubscription).oid);

        /*
         * If the subscription relation cache has been invalidated since we
         * entered this routine, we still use and return the relations we just
         * finished constructing, to avoid infinite loops, but we leave the
         * table states marked as stale so that we'll rebuild it again on next
         * access. Otherwise, we mark the table states as valid.
         */
        if relation_states_validity == SYNC_RELATIONS_STATE_REBUILD_STARTED {
            relation_states_validity = SYNC_RELATIONS_STATE_VALID;
        }
    }

    if !has_pending_subtables.is_null() {
        *has_pending_subtables = has_subtables;
    }

    if !has_pending_subsequences.is_null() {
        *has_pending_subsequences = has_subsequences_non_ready;
    }
}
