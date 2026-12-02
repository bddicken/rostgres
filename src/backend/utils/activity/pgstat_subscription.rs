/* -------------------------------------------------------------------------
 *
 * pgstat_subscription.rs
 *	  Implementation of subscription statistics.
 *
 * This file contains the implementation of subscription statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_subscription.rs
 *
 * Ported from pgstat_subscription.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pgstat_report_subscription_error(_));
pg_check_decl!(pgstat_report_subscription_conflict(_, _));
pg_check_decl!(pgstat_create_subscription(_));
pg_check_decl!(pgstat_drop_subscription(_));
pg_check_decl!(pgstat_fetch_stat_subscription(_));
pg_check_decl!(pgstat_subscription_flush_cb(_, _));
pg_check_decl!(pgstat_subscription_reset_timestamp_cb(_, _));

/*
 * Report a subscription error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_subscription_error(subid: Oid) {
    let entry_ref: *mut PgStat_EntryRef;
    let pending: *mut PgStat_BackendSubEntry;
    let wtype: LogicalRepWorkerType = get_logical_worker_type();

    entry_ref = pgstat_prep_pending_entry(
        PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind,
        InvalidOid,
        subid as uint64,
        null_mut(),
    );
    pending = (*entry_ref).pending as *mut PgStat_BackendSubEntry;

    match wtype {
        WORKERTYPE_APPLY => {
            (*pending).apply_error_count = (*pending).apply_error_count.wrapping_add(1);
        }

        WORKERTYPE_SEQUENCESYNC => {
            (*pending).sync_seq_error_count = (*pending).sync_seq_error_count.wrapping_add(1);
        }

        WORKERTYPE_TABLESYNC => {
            (*pending).sync_table_error_count = (*pending).sync_table_error_count.wrapping_add(1);
        }

        _ => {
            /* Should never happen. */
            Assert!(false);
        }
    }
}

/*
 * Report a subscription conflict.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_subscription_conflict(subid: Oid, type_: ConflictType) {
    let entry_ref: *mut PgStat_EntryRef;
    let pending: *mut PgStat_BackendSubEntry;

    entry_ref = pgstat_prep_pending_entry(
        PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind,
        InvalidOid,
        subid as uint64,
        null_mut(),
    );
    pending = (*entry_ref).pending as *mut PgStat_BackendSubEntry;
    /* pending->conflict_count[type]: unchecked, as in the C */
    let count: *mut PgStat_Counter = (&raw mut (*pending).conflict_count)
        .cast::<PgStat_Counter>()
        .add(type_ as usize);
    *count = (*count).wrapping_add(1);
}

/*
 * Report creating the subscription.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_create_subscription(subid: Oid) {
    /* Ensures that stats are dropped if transaction rolls back */
    pgstat_create_transactional(
        PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind,
        InvalidOid,
        subid as uint64,
    );

    /* Create and initialize the subscription stats entry */
    pgstat_get_entry_ref(
        PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind,
        InvalidOid,
        subid as uint64,
        true,
        null_mut(),
    );
    pgstat_reset_entry(
        PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind,
        InvalidOid,
        subid as uint64,
        0,
    );
}

/*
 * Report dropping the subscription.
 *
 * Ensures that stats are dropped if transaction commits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_subscription(subid: Oid) {
    pgstat_drop_transactional(
        PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind,
        InvalidOid,
        subid as uint64,
    );
}

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * the collected statistics for one subscription or NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_subscription(subid: Oid) -> *mut PgStat_StatSubEntry {
    pgstat_fetch_entry(
        PGSTAT_KIND_SUBSCRIPTION as PgStat_Kind,
        InvalidOid,
        subid as uint64,
        null_mut(),
    ) as *mut PgStat_StatSubEntry
}

/*
 * Flush out pending stats for the entry
 *
 * If nowait is true and the lock could not be immediately acquired, returns
 * false without flushing the entry.  Otherwise returns true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_subscription_flush_cb(
    entry_ref: *mut PgStat_EntryRef,
    nowait: bool,
) -> bool {
    let localent: *mut PgStat_BackendSubEntry;
    let shsubent: *mut PgStatShared_Subscription;

    localent = (*entry_ref).pending as *mut PgStat_BackendSubEntry;
    shsubent = (*entry_ref).shared_stats as *mut PgStatShared_Subscription;

    /* localent always has non-zero content */

    if !pgstat_lock_entry(entry_ref, nowait) {
        return false;
    }

    /* #define SUB_ACC(fld) shsubent->stats.fld += localent->fld */
    macro_rules! SUB_ACC {
        ($($fld:tt)+) => {
            (*shsubent).stats.$($fld)+ = (*shsubent).stats.$($fld)+.wrapping_add((*localent).$($fld)+)
        };
    }
    SUB_ACC!(apply_error_count);
    SUB_ACC!(sync_seq_error_count);
    SUB_ACC!(sync_table_error_count);
    let mut i: c_int = 0;
    while i < CONFLICT_NUM_TYPES {
        SUB_ACC!(conflict_count[i as usize]);
        i += 1;
    }

    pgstat_unlock_entry(entry_ref);
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_subscription_reset_timestamp_cb(
    header: *mut PgStatShared_Common,
    ts: TimestampTz,
) {
    (*(header as *mut PgStatShared_Subscription))
        .stats
        .stat_reset_timestamp = ts;
}
