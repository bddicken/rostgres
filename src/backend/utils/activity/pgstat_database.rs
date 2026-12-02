/* -------------------------------------------------------------------------
 *
 * pgstat_database.rs
 *	  Implementation of database statistics.
 *
 * This file contains the implementation of database statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_database.rs
 *
 * Ported from pgstat_database.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_long};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pgstat_drop_database(_));
pg_check_decl!(pgstat_report_autovac(_));
pg_check_decl!(pgstat_report_recovery_conflict(_));
pg_check_decl!(pgstat_report_deadlock());
pg_check_decl!(pgstat_prepare_report_checksum_failure(_));
pg_check_decl!(pgstat_report_checksum_failures_in_db(_, _));
pg_check_decl!(pgstat_report_tempfile(_));
pg_check_decl!(pgstat_report_connect(_));
pg_check_decl!(pgstat_report_disconnect(_));
pg_check_decl!(pgstat_fetch_stat_dbentry(_));
pg_check_decl!(AtEOXact_PgStat_Database(_, _));
pg_check_decl!(pgstat_update_parallel_workers_stats(_, _));
pg_check_decl!(pgstat_update_dbstats(_));
pg_check_decl!(pgstat_prep_database_pending(_));
pg_check_decl!(pgstat_reset_database_timestamp(_, _));
pg_check_decl!(pgstat_database_flush_cb(_, _));
pg_check_decl!(pgstat_database_reset_timestamp_cb(_, _));

/* static bool pgstat_should_report_connstat(void); */

#[unsafe(no_mangle)]
pub static mut pgStatBlockReadTime: PgStat_Counter = 0;
#[unsafe(no_mangle)]
pub static mut pgStatBlockWriteTime: PgStat_Counter = 0;
#[unsafe(no_mangle)]
pub static mut pgStatActiveTime: PgStat_Counter = 0;
#[unsafe(no_mangle)]
pub static mut pgStatTransactionIdleTime: PgStat_Counter = 0;
#[unsafe(no_mangle)]
pub static mut pgStatSessionEndCause: SessionEndType = DISCONNECT_NORMAL;

/* the exported variables have the types pgstat.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut PgStat_Counter; 2] = [
            &raw mut pg_sys::pgStatBlockReadTime,
            &raw mut pgStatBlockReadTime,
        ];
        let _: [*mut PgStat_Counter; 2] = [
            &raw mut pg_sys::pgStatBlockWriteTime,
            &raw mut pgStatBlockWriteTime,
        ];
        let _: [*mut PgStat_Counter; 2] =
            [&raw mut pg_sys::pgStatActiveTime, &raw mut pgStatActiveTime];
        let _: [*mut PgStat_Counter; 2] = [
            &raw mut pg_sys::pgStatTransactionIdleTime,
            &raw mut pgStatTransactionIdleTime,
        ];
        let _: [*mut SessionEndType; 2] = [
            &raw mut pg_sys::pgStatSessionEndCause,
            &raw mut pgStatSessionEndCause,
        ];
    }
};

static mut pgStatXactCommit: c_int = 0;
static mut pgStatXactRollback: c_int = 0;
static mut pgLastSessionReportTime: PgStat_Counter = 0;

/*
 * Remove entry for the database being dropped.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_database(databaseid: Oid) {
    pgstat_drop_transactional(
        PGSTAT_KIND_DATABASE as PgStat_Kind,
        databaseid,
        InvalidOid as uint64,
    );
}

/*
 * Called from autovacuum.c to report startup of an autovacuum process.
 * We are called before InitPostgres is done, so can't rely on MyDatabaseId;
 * the db OID must be passed in, instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_autovac(dboid: Oid) {
    let entry_ref: *mut PgStat_EntryRef;
    let dbentry: *mut PgStatShared_Database;

    /* can't get here in single user mode */
    Assert!(IsUnderPostmaster);

    /*
     * End-of-vacuum is reported instantly. Report the start the same way for
     * consistency. Vacuum doesn't run frequently and is a long-lasting
     * operation so it doesn't matter if we get blocked here a little.
     */
    entry_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_DATABASE as PgStat_Kind,
        dboid,
        InvalidOid as uint64,
        false,
    );

    dbentry = (*entry_ref).shared_stats.cast::<PgStatShared_Database>();
    (*dbentry).stats.last_autovac_time = GetCurrentTimestamp();

    pgstat_unlock_entry(entry_ref);
}

/*
 * Report a Hot Standby recovery conflict.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_recovery_conflict(reason: c_int) {
    let dbentry: *mut PgStat_StatDBEntry;

    Assert!(IsUnderPostmaster);
    if !pgstat_track_counts {
        return;
    }

    dbentry = pgstat_prep_database_pending(MyDatabaseId);

    /* the C's switch has no default case */
    match reason as RecoveryConflictReason {
        RECOVERY_CONFLICT_DATABASE => {
            /*
             * Since we drop the information about the database as soon as it
             * replicates, there is no point in counting these conflicts.
             */
        }
        RECOVERY_CONFLICT_TABLESPACE => {
            (*dbentry).conflict_tablespace = (*dbentry).conflict_tablespace.wrapping_add(1);
        }
        RECOVERY_CONFLICT_LOCK => {
            (*dbentry).conflict_lock = (*dbentry).conflict_lock.wrapping_add(1);
        }
        RECOVERY_CONFLICT_SNAPSHOT => {
            (*dbentry).conflict_snapshot = (*dbentry).conflict_snapshot.wrapping_add(1);
        }
        RECOVERY_CONFLICT_BUFFERPIN => {
            (*dbentry).conflict_bufferpin = (*dbentry).conflict_bufferpin.wrapping_add(1);
        }
        RECOVERY_CONFLICT_LOGICALSLOT => {
            (*dbentry).conflict_logicalslot = (*dbentry).conflict_logicalslot.wrapping_add(1);
        }
        RECOVERY_CONFLICT_STARTUP_DEADLOCK => {
            (*dbentry).conflict_startup_deadlock =
                (*dbentry).conflict_startup_deadlock.wrapping_add(1);
        }
        RECOVERY_CONFLICT_BUFFERPIN_DEADLOCK => {
            /*
             * The difference between RECOVERY_CONFLICT_STARTUP_DEADLOCK and
             * RECOVERY_CONFLICT_BUFFERPIN_DEADLOCK is merely whether a buffer
             * pin was part of the deadlock. We use the same counter for both
             * reasons.
             */
            (*dbentry).conflict_startup_deadlock =
                (*dbentry).conflict_startup_deadlock.wrapping_add(1);
        }
        _ => {}
    }
}

/*
 * Report a detected deadlock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_deadlock() {
    let dbent: *mut PgStat_StatDBEntry;

    if !pgstat_track_counts {
        return;
    }

    dbent = pgstat_prep_database_pending(MyDatabaseId);
    (*dbent).deadlocks = (*dbent).deadlocks.wrapping_add(1);
}

/*
 * Allow this backend to later report checksum failures for dboid, even if in
 * a critical section at the time of the report.
 *
 * Without this function having been called first, the backend might need to
 * allocate an EntryRef or might need to map in DSM segments. Neither should
 * happen in a critical section.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_prepare_report_checksum_failure(dboid: Oid) {
    Assert!(CritSectionCount == 0);

    /*
     * Just need to ensure this backend has an entry ref for the database.
     * That will allows us to report checksum failures without e.g. needing to
     * map in DSM segments.
     */
    pgstat_get_entry_ref(
        PGSTAT_KIND_DATABASE as PgStat_Kind,
        dboid,
        InvalidOid as uint64,
        true,
        null_mut(),
    );
}

/*
 * Report one or more checksum failures.
 *
 * To be allowed to report checksum failures in critical sections, we require
 * pgstat_prepare_report_checksum_failure() to have been called before this
 * function is called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_checksum_failures_in_db(dboid: Oid, failurecount: c_int) {
    pg_func!(pgstat_report_checksum_failures_in_db);

    let entry_ref: *mut PgStat_EntryRef;
    let sharedent: *mut PgStatShared_Database;

    if !pgstat_track_counts {
        return;
    }

    /*
     * Update the shared stats directly - checksum failures should never be
     * common enough for that to be a problem. Note that we pass create=false
     * here, as we want to be sure to not require memory allocations, so this
     * can be called in critical sections.
     */
    entry_ref = pgstat_get_entry_ref(
        PGSTAT_KIND_DATABASE as PgStat_Kind,
        dboid,
        InvalidOid as uint64,
        false,
        null_mut(),
    );

    /*
     * Should always have been created by
     * pgstat_prepare_report_checksum_failure().
     *
     * When not using assertions, we don't want to crash should something have
     * gone wrong, so just return.
     */
    Assert!(!entry_ref.is_null());
    if entry_ref.is_null() {
        elog!(
            WARNING,
            "could not report %d checksum failures for database %u",
            failurecount,
            dboid
        );
        return;
    }

    let _ = pgstat_lock_entry(entry_ref, false);

    sharedent = (*entry_ref).shared_stats.cast::<PgStatShared_Database>();
    (*sharedent).stats.checksum_failures = (*sharedent)
        .stats
        .checksum_failures
        .wrapping_add(failurecount as PgStat_Counter);
    (*sharedent).stats.last_checksum_failure = GetCurrentTimestamp();

    pgstat_unlock_entry(entry_ref);
}

/*
 * Report creation of temporary file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_tempfile(filesize: usize) {
    let dbent: *mut PgStat_StatDBEntry;

    if !pgstat_track_counts {
        return;
    }

    dbent = pgstat_prep_database_pending(MyDatabaseId);
    /* int64 += size_t: computed in size_t, converted back on assignment */
    (*dbent).temp_bytes = ((*dbent).temp_bytes as usize).wrapping_add(filesize) as PgStat_Counter;
    (*dbent).temp_files = (*dbent).temp_files.wrapping_add(1);
}

/*
 * Notify stats system of a new connection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_connect(dboid: Oid) {
    let dbentry: *mut PgStat_StatDBEntry;

    if !pgstat_should_report_connstat() {
        return;
    }

    pgLastSessionReportTime = MyStartTimestamp;

    dbentry = pgstat_prep_database_pending(dboid);
    (*dbentry).sessions = (*dbentry).sessions.wrapping_add(1);
}

/*
 * Notify the stats system of a disconnect.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_disconnect(dboid: Oid) {
    let dbentry: *mut PgStat_StatDBEntry;

    if !pgstat_should_report_connstat() {
        return;
    }

    dbentry = pgstat_prep_database_pending(dboid);

    /* the C's switch has no default case */
    match pgStatSessionEndCause {
        DISCONNECT_NOT_YET | DISCONNECT_NORMAL => { /* we don't collect these */ }
        DISCONNECT_CLIENT_EOF => {
            (*dbentry).sessions_abandoned = (*dbentry).sessions_abandoned.wrapping_add(1);
        }
        DISCONNECT_FATAL => {
            (*dbentry).sessions_fatal = (*dbentry).sessions_fatal.wrapping_add(1);
        }
        DISCONNECT_KILLED => {
            (*dbentry).sessions_killed = (*dbentry).sessions_killed.wrapping_add(1);
        }
        _ => {}
    }
}

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * the collected statistics for one database or NULL. NULL doesn't mean
 * that the database doesn't exist, just that there are no statistics, so the
 * caller is better off to report ZERO instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_dbentry(dboid: Oid) -> *mut PgStat_StatDBEntry {
    pgstat_fetch_entry(
        PGSTAT_KIND_DATABASE as PgStat_Kind,
        dboid,
        InvalidOid as uint64,
        null_mut(),
    )
    .cast::<PgStat_StatDBEntry>()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_PgStat_Database(isCommit: bool, parallel: bool) {
    /* Don't count parallel worker transaction stats */
    if !parallel {
        /*
         * Count transaction commit or abort.  (We use counters, not just
         * bools, in case the reporting message isn't sent right away.)
         */
        if isCommit {
            pgStatXactCommit = pgStatXactCommit.wrapping_add(1);
        } else {
            pgStatXactRollback = pgStatXactRollback.wrapping_add(1);
        }
    }
}

/*
 * Notify the stats system about parallel worker information.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_update_parallel_workers_stats(
    workers_to_launch: PgStat_Counter,
    workers_launched: PgStat_Counter,
) {
    let dbentry: *mut PgStat_StatDBEntry;

    if !OidIsValid(MyDatabaseId) {
        return;
    }

    dbentry = pgstat_prep_database_pending(MyDatabaseId);
    (*dbentry).parallel_workers_to_launch = (*dbentry)
        .parallel_workers_to_launch
        .wrapping_add(workers_to_launch);
    (*dbentry).parallel_workers_launched = (*dbentry)
        .parallel_workers_launched
        .wrapping_add(workers_launched);
}

/*
 * Subroutine for pgstat_report_stat(): Handle xact commit/rollback and I/O
 * timings.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_update_dbstats(ts: TimestampTz) {
    let dbentry: *mut PgStat_StatDBEntry;

    /*
     * If not connected to a database yet, don't attribute time to "shared
     * state" (InvalidOid is used to track stats for shared relations, etc.).
     */
    if !OidIsValid(MyDatabaseId) {
        return;
    }

    dbentry = pgstat_prep_database_pending(MyDatabaseId);

    /*
     * Accumulate xact commit/rollback and I/O timings to stats entry of the
     * current database.
     */
    (*dbentry).xact_commit = (*dbentry)
        .xact_commit
        .wrapping_add(pgStatXactCommit as PgStat_Counter);
    (*dbentry).xact_rollback = (*dbentry)
        .xact_rollback
        .wrapping_add(pgStatXactRollback as PgStat_Counter);
    (*dbentry).blk_read_time = (*dbentry).blk_read_time.wrapping_add(pgStatBlockReadTime);
    (*dbentry).blk_write_time = (*dbentry).blk_write_time.wrapping_add(pgStatBlockWriteTime);

    if pgstat_should_report_connstat() {
        let mut secs: c_long = 0;
        let mut usecs: c_int = 0;

        /*
         * pgLastSessionReportTime is initialized to MyStartTimestamp by
         * pgstat_report_connect().
         */
        TimestampDifference(pgLastSessionReportTime, ts, &raw mut secs, &raw mut usecs);
        pgLastSessionReportTime = ts;
        (*dbentry).session_time = (*dbentry).session_time.wrapping_add(
            (secs as PgStat_Counter)
                .wrapping_mul(1000000)
                .wrapping_add(usecs as PgStat_Counter),
        );
        (*dbentry).active_time = (*dbentry).active_time.wrapping_add(pgStatActiveTime);
        (*dbentry).idle_in_transaction_time = (*dbentry)
            .idle_in_transaction_time
            .wrapping_add(pgStatTransactionIdleTime);
    }

    pgStatXactCommit = 0;
    pgStatXactRollback = 0;
    pgStatBlockReadTime = 0;
    pgStatBlockWriteTime = 0;
    pgStatActiveTime = 0;
    pgStatTransactionIdleTime = 0;
}

/*
 * We report session statistics only for normal backend processes.  Parallel
 * workers run in parallel, so they don't contribute to session times, even
 * though they use CPU time. Walsender processes could be considered here,
 * but they have different session characteristics from normal backends (for
 * example, they are always "active"), so they would skew session statistics.
 */
unsafe fn pgstat_should_report_connstat() -> bool {
    MyBackendType == B_BACKEND
}

/*
 * Find or create a local PgStat_StatDBEntry entry for dboid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_prep_database_pending(dboid: Oid) -> *mut PgStat_StatDBEntry {
    let entry_ref: *mut PgStat_EntryRef;

    /*
     * This should not report stats on database objects before having
     * connected to a database.
     */
    Assert!(!OidIsValid(dboid) || OidIsValid(MyDatabaseId));

    entry_ref = pgstat_prep_pending_entry(
        PGSTAT_KIND_DATABASE as PgStat_Kind,
        dboid,
        InvalidOid as uint64,
        null_mut(),
    );

    (*entry_ref).pending.cast::<PgStat_StatDBEntry>()
}

/*
 * Reset the database's reset timestamp, without resetting the contents of the
 * database stats.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_database_timestamp(dboid: Oid, ts: TimestampTz) {
    let dbref: *mut PgStat_EntryRef;
    let dbentry: *mut PgStatShared_Database;

    dbref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_DATABASE as PgStat_Kind,
        dboid,
        InvalidOid as uint64,
        false,
    );

    dbentry = (*dbref).shared_stats.cast::<PgStatShared_Database>();
    (*dbentry).stats.stat_reset_timestamp = ts;

    pgstat_unlock_entry(dbref);
}

/*
 * Flush out pending stats for the entry
 *
 * If nowait is true and the lock could not be immediately acquired, returns
 * false without flushing the entry.  Otherwise returns true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_database_flush_cb(
    entry_ref: *mut PgStat_EntryRef,
    nowait: bool,
) -> bool {
    let sharedent: *mut PgStatShared_Database;
    let pendingent: *mut PgStat_StatDBEntry;

    pendingent = (*entry_ref).pending.cast::<PgStat_StatDBEntry>();
    sharedent = (*entry_ref).shared_stats.cast::<PgStatShared_Database>();

    if !pgstat_lock_entry(entry_ref, nowait) {
        return false;
    }

    /*
     * #define PGSTAT_ACCUM_DBCOUNT(item)		\
     *     (sharedent)->stats.item += (pendingent)->item
     */
    macro_rules! PGSTAT_ACCUM_DBCOUNT {
        ($item:ident) => {
            (*sharedent).stats.$item = (*sharedent).stats.$item.wrapping_add((*pendingent).$item)
        };
    }

    PGSTAT_ACCUM_DBCOUNT!(xact_commit);
    PGSTAT_ACCUM_DBCOUNT!(xact_rollback);
    PGSTAT_ACCUM_DBCOUNT!(blocks_fetched);
    PGSTAT_ACCUM_DBCOUNT!(blocks_hit);

    PGSTAT_ACCUM_DBCOUNT!(tuples_returned);
    PGSTAT_ACCUM_DBCOUNT!(tuples_fetched);
    PGSTAT_ACCUM_DBCOUNT!(tuples_inserted);
    PGSTAT_ACCUM_DBCOUNT!(tuples_updated);
    PGSTAT_ACCUM_DBCOUNT!(tuples_deleted);

    /* last_autovac_time is reported immediately */
    Assert!((*pendingent).last_autovac_time == 0);

    PGSTAT_ACCUM_DBCOUNT!(conflict_tablespace);
    PGSTAT_ACCUM_DBCOUNT!(conflict_lock);
    PGSTAT_ACCUM_DBCOUNT!(conflict_snapshot);
    PGSTAT_ACCUM_DBCOUNT!(conflict_logicalslot);
    PGSTAT_ACCUM_DBCOUNT!(conflict_bufferpin);
    PGSTAT_ACCUM_DBCOUNT!(conflict_startup_deadlock);

    PGSTAT_ACCUM_DBCOUNT!(temp_bytes);
    PGSTAT_ACCUM_DBCOUNT!(temp_files);
    PGSTAT_ACCUM_DBCOUNT!(deadlocks);

    /* checksum failures are reported immediately */
    Assert!((*pendingent).checksum_failures == 0);
    Assert!((*pendingent).last_checksum_failure == 0);

    PGSTAT_ACCUM_DBCOUNT!(blk_read_time);
    PGSTAT_ACCUM_DBCOUNT!(blk_write_time);

    PGSTAT_ACCUM_DBCOUNT!(sessions);
    PGSTAT_ACCUM_DBCOUNT!(session_time);
    PGSTAT_ACCUM_DBCOUNT!(active_time);
    PGSTAT_ACCUM_DBCOUNT!(idle_in_transaction_time);
    PGSTAT_ACCUM_DBCOUNT!(sessions_abandoned);
    PGSTAT_ACCUM_DBCOUNT!(sessions_fatal);
    PGSTAT_ACCUM_DBCOUNT!(sessions_killed);
    PGSTAT_ACCUM_DBCOUNT!(parallel_workers_to_launch);
    PGSTAT_ACCUM_DBCOUNT!(parallel_workers_launched);
    /* #undef PGSTAT_ACCUM_DBCOUNT */

    pgstat_unlock_entry(entry_ref);

    memset(pendingent.cast(), 0, size_of::<PgStat_StatDBEntry>() as _);

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_database_reset_timestamp_cb(
    header: *mut PgStatShared_Common,
    ts: TimestampTz,
) {
    (*header.cast::<PgStatShared_Database>())
        .stats
        .stat_reset_timestamp = ts;
}
