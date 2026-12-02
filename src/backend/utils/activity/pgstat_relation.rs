/* -------------------------------------------------------------------------
 *
 * pgstat_relation.rs
 *	  Implementation of relation statistics.
 *
 * This file contains the implementation of relation statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_relation.rs
 *
 * Ported from pgstat_relation.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pgstat_copy_relation_stats(_, _));
pg_check_decl!(pgstat_init_relation(_));
pg_check_decl!(pgstat_assoc_relation(_));
pg_check_decl!(pgstat_unlink_relation(_));
pg_check_decl!(pgstat_create_relation(_));
pg_check_decl!(pgstat_drop_relation(_));
pg_check_decl!(pgstat_report_vacuum(_, _, _, _));
pg_check_decl!(pgstat_report_analyze(_, _, _, _, _));
pg_check_decl!(pgstat_count_heap_insert(_, _));
pg_check_decl!(pgstat_count_heap_update(_, _, _));
pg_check_decl!(pgstat_count_heap_delete(_));
pg_check_decl!(pgstat_count_truncate(_));
pg_check_decl!(pgstat_update_heap_dead_tuples(_, _));
pg_check_decl!(pgstat_fetch_stat_tabentry(_));
pg_check_decl!(pgstat_fetch_stat_tabentry_ext(_, _, _));
pg_check_decl!(find_tabstat_entry(_));
pg_check_decl!(AtEOXact_PgStat_Relations(_, _));
pg_check_decl!(AtEOSubXact_PgStat_Relations(_, _, _));
pg_check_decl!(AtPrepare_PgStat_Relations(_));
pg_check_decl!(PostPrepare_PgStat_Relations(_));
pg_check_decl!(pgstat_twophase_postcommit(_, _, _, _));
pg_check_decl!(pgstat_twophase_postabort(_, _, _, _));
pg_check_decl!(pgstat_relation_flush_cb(_, _));
pg_check_decl!(pgstat_relation_delete_pending_cb(_));
pg_check_decl!(pgstat_relation_reset_timestamp_cb(_, _));

/* Record that's written to 2PC state file when pgstat state is persisted */
#[repr(C)]
struct TwoPhasePgStatRecord {
    tuples_inserted: PgStat_Counter, /* tuples inserted in xact */
    tuples_updated: PgStat_Counter,  /* tuples updated in xact */
    tuples_deleted: PgStat_Counter,  /* tuples deleted in xact */
    /* tuples i/u/d prior to truncate/drop */
    inserted_pre_truncdrop: PgStat_Counter,
    updated_pre_truncdrop: PgStat_Counter,
    deleted_pre_truncdrop: PgStat_Counter,
    id: Oid,            /* table's OID */
    shared: bool,       /* is it a shared catalog? */
    truncdropped: bool, /* was the relation truncated/dropped? */
}

/*
 * The record is written to the two-phase state file and read back, so its
 * layout is the C's: sizes and offsets from sizeof/offsetof on the C struct.
 */
const _: () = {
    assert!(size_of::<TwoPhasePgStatRecord>() == 56);
    assert!(align_of::<TwoPhasePgStatRecord>() == 8);
    assert!(offset_of!(TwoPhasePgStatRecord, tuples_inserted) == 0);
    assert!(offset_of!(TwoPhasePgStatRecord, tuples_updated) == 8);
    assert!(offset_of!(TwoPhasePgStatRecord, tuples_deleted) == 16);
    assert!(offset_of!(TwoPhasePgStatRecord, inserted_pre_truncdrop) == 24);
    assert!(offset_of!(TwoPhasePgStatRecord, updated_pre_truncdrop) == 32);
    assert!(offset_of!(TwoPhasePgStatRecord, deleted_pre_truncdrop) == 40);
    assert!(offset_of!(TwoPhasePgStatRecord, id) == 48);
    assert!(offset_of!(TwoPhasePgStatRecord, shared) == 52);
    assert!(offset_of!(TwoPhasePgStatRecord, truncdropped) == 53);
};

/*
 * Copy stats between relations. This is used for things like REINDEX
 * CONCURRENTLY.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_copy_relation_stats(dst: Relation, src: Relation) {
    let srcstats: *mut PgStat_StatTabEntry;
    let dstshstats: *mut PgStatShared_Relation;
    let dst_ref: *mut PgStat_EntryRef;

    srcstats = pgstat_fetch_stat_tabentry_ext(
        (*(*src).rd_rel).relisshared,
        RelationGetRelid(src),
        null_mut(),
    );
    if srcstats.is_null() {
        return;
    }

    dst_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_RELATION as PgStat_Kind,
        if (*(*dst).rd_rel).relisshared {
            InvalidOid
        } else {
            MyDatabaseId
        },
        RelationGetRelid(dst) as uint64,
        false,
    );

    dstshstats = (*dst_ref).shared_stats as *mut PgStatShared_Relation;
    (*dstshstats).stats = *srcstats;

    pgstat_unlock_entry(dst_ref);
}

/*
 * Initialize a relcache entry to count access statistics.  Called whenever a
 * relation is opened.
 *
 * We assume that a relcache entry's pgstat_info field is zeroed by relcache.c
 * when the relcache entry is made; thereafter it is long-lived data.
 *
 * This does not create a reference to a stats entry in shared memory, nor
 * allocate memory for the pending stats. That happens in
 * pgstat_assoc_relation().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_init_relation(rel: Relation) {
    let relkind: c_char = (*(*rel).rd_rel).relkind;

    /*
     * We only count stats for relations with storage and partitioned tables
     */
    if !RELKIND_HAS_STORAGE(relkind) && relkind != RELKIND_PARTITIONED_TABLE as c_char {
        (*rel).pgstat_enabled = false;
        (*rel).pgstat_info = null_mut();
        return;
    }

    if !pgstat_track_counts {
        if !(*rel).pgstat_info.is_null() {
            pgstat_unlink_relation(rel);
        }

        /* We're not counting at all */
        (*rel).pgstat_enabled = false;
        (*rel).pgstat_info = null_mut();
        return;
    }

    (*rel).pgstat_enabled = true;
}

/*
 * Prepare for statistics for this relation to be collected.
 *
 * This ensures we have a reference to the stats entry before stats can be
 * generated. That is important because a relation drop in another connection
 * could otherwise lead to the stats entry being dropped, which then later
 * would get recreated when flushing stats.
 *
 * This is separate from pgstat_init_relation() as it is not uncommon for
 * relcache entries to be opened without ever getting stats reported.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_assoc_relation(rel: Relation) {
    Assert!((*rel).pgstat_enabled);
    Assert!((*rel).pgstat_info.is_null());

    /* find or make the PgStat_TableStatus entry, and update link */
    (*rel).pgstat_info =
        pgstat_prep_relation_pending(RelationGetRelid(rel), (*(*rel).rd_rel).relisshared);

    /* don't allow link a stats to multiple relcache entries */
    Assert!((*(*rel).pgstat_info).relation.is_null());

    /* mark this relation as the owner */
    (*(*rel).pgstat_info).relation = rel;
}

/*
 * Break the mutual link between a relcache entry and pending stats entry.
 * This must be called whenever one end of the link is removed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_unlink_relation(rel: Relation) {
    /* remove the link to stats info if any */
    if (*rel).pgstat_info.is_null() {
        return;
    }

    /* link sanity check */
    Assert!((*(*rel).pgstat_info).relation == rel);
    (*(*rel).pgstat_info).relation = null_mut();
    (*rel).pgstat_info = null_mut();
}

/*
 * Ensure that stats are dropped if transaction aborts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_create_relation(rel: Relation) {
    pgstat_create_transactional(
        PGSTAT_KIND_RELATION as PgStat_Kind,
        if (*(*rel).rd_rel).relisshared {
            InvalidOid
        } else {
            MyDatabaseId
        },
        RelationGetRelid(rel) as uint64,
    );
}

/*
 * Ensure that stats are dropped if transaction commits.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_relation(rel: Relation) {
    let nest_level: c_int = GetCurrentTransactionNestLevel();
    let pgstat_info: *mut PgStat_TableStatus;

    pgstat_drop_transactional(
        PGSTAT_KIND_RELATION as PgStat_Kind,
        if (*(*rel).rd_rel).relisshared {
            InvalidOid
        } else {
            MyDatabaseId
        },
        RelationGetRelid(rel) as uint64,
    );

    if !pgstat_should_count_relation(rel) {
        return;
    }

    /*
     * Transactionally set counters to 0. That ensures that accesses to
     * pg_stat_xact_all_tables inside the transaction show 0.
     */
    pgstat_info = (*rel).pgstat_info;
    if !(*pgstat_info).trans.is_null() && (*(*pgstat_info).trans).nest_level == nest_level {
        save_truncdrop_counters((*pgstat_info).trans, true);
        (*(*pgstat_info).trans).tuples_inserted = 0;
        (*(*pgstat_info).trans).tuples_updated = 0;
        (*(*pgstat_info).trans).tuples_deleted = 0;
    }
}

/*
 * Report that the table was just vacuumed and flush IO statistics.
 * livetuples is -1 if VACUUM could not produce a new estimate.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_vacuum(
    rel: Relation,
    livetuples: PgStat_Counter,
    deadtuples: PgStat_Counter,
    starttime: TimestampTz,
) {
    let entry_ref: *mut PgStat_EntryRef;
    let shtabentry: *mut PgStatShared_Relation;
    let tabentry: *mut PgStat_StatTabEntry;
    let dboid: Oid = if (*(*rel).rd_rel).relisshared {
        InvalidOid
    } else {
        MyDatabaseId
    };
    let ts: TimestampTz;
    let elapsedtime: PgStat_Counter;

    if !pgstat_track_counts {
        return;
    }

    /* Store the data in the table's hash table entry. */
    ts = GetCurrentTimestamp();
    elapsedtime = TimestampDifferenceMilliseconds(starttime, ts) as PgStat_Counter;

    /* block acquiring lock for the same reason as pgstat_report_autovac() */
    entry_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_RELATION as PgStat_Kind,
        dboid,
        RelationGetRelid(rel) as uint64,
        false,
    );

    shtabentry = (*entry_ref).shared_stats as *mut PgStatShared_Relation;
    tabentry = &raw mut (*shtabentry).stats;

    Assert!(livetuples >= -1);

    if livetuples >= 0 {
        (*tabentry).live_tuples = livetuples;
    }
    (*tabentry).dead_tuples = deadtuples;

    /*
     * It is quite possible that a non-aggressive VACUUM ended up skipping
     * various pages, however, we'll zero the insert counter here regardless.
     * It's currently used only to track when we need to perform an "insert"
     * autovacuum, which are mainly intended to freeze newly inserted tuples.
     * Zeroing this may just mean we'll not try to vacuum the table again
     * until enough tuples have been inserted to trigger another insert
     * autovacuum.  An anti-wraparound autovacuum will catch any persistent
     * stragglers.
     */
    (*tabentry).ins_since_vacuum = 0;

    if AmAutoVacuumWorkerProcess() {
        (*tabentry).last_autovacuum_time = ts;
        (*tabentry).autovacuum_count = (*tabentry).autovacuum_count.wrapping_add(1);
        (*tabentry).total_autovacuum_time =
            (*tabentry).total_autovacuum_time.wrapping_add(elapsedtime);
    } else {
        (*tabentry).last_vacuum_time = ts;
        (*tabentry).vacuum_count = (*tabentry).vacuum_count.wrapping_add(1);
        (*tabentry).total_vacuum_time = (*tabentry).total_vacuum_time.wrapping_add(elapsedtime);
    }

    pgstat_unlock_entry(entry_ref);

    /*
     * Flush IO statistics now. pgstat_report_stat() will flush IO stats,
     * however this will not be called until after an entire autovacuum cycle
     * is done -- which will likely vacuum many relations -- or until the
     * VACUUM command has processed all tables and committed.
     */
    pgstat_flush_io(false);
    let _ = pgstat_flush_backend(false, PGSTAT_BACKEND_FLUSH_IO as uint32);
}

/*
 * Report that the table was just analyzed and flush IO statistics.
 *
 * Caller must provide new live- and dead-tuples estimates, as well as a
 * flag indicating whether to reset the mod_since_analyze counter.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_analyze(
    rel: Relation,
    mut livetuples: PgStat_Counter,
    mut deadtuples: PgStat_Counter,
    resetcounter: bool,
    starttime: TimestampTz,
) {
    let entry_ref: *mut PgStat_EntryRef;
    let shtabentry: *mut PgStatShared_Relation;
    let tabentry: *mut PgStat_StatTabEntry;
    let dboid: Oid = if (*(*rel).rd_rel).relisshared {
        InvalidOid
    } else {
        MyDatabaseId
    };
    let ts: TimestampTz;
    let elapsedtime: PgStat_Counter;

    if !pgstat_track_counts {
        return;
    }

    /*
     * Unlike VACUUM, ANALYZE might be running inside a transaction that has
     * already inserted and/or deleted rows in the target table. ANALYZE will
     * have counted such rows as live or dead respectively. Because we will
     * report our counts of such rows at transaction end, we should subtract
     * off these counts from the update we're making now, else they'll be
     * double-counted after commit.  (This approach also ensures that the
     * shared stats entry ends up with the right numbers if we abort instead
     * of committing.)
     *
     * Waste no time on partitioned tables, though.
     */
    if pgstat_should_count_relation(rel)
        && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
    {
        let mut trans: *mut PgStat_TableXactStatus;

        trans = (*(*rel).pgstat_info).trans;
        while !trans.is_null() {
            livetuples = livetuples.wrapping_sub(
                (*trans)
                    .tuples_inserted
                    .wrapping_sub((*trans).tuples_deleted),
            );
            deadtuples = deadtuples.wrapping_sub(
                (*trans)
                    .tuples_updated
                    .wrapping_add((*trans).tuples_deleted),
            );
            trans = (*trans).upper;
        }
        /* count stuff inserted by already-aborted subxacts, too */
        deadtuples = deadtuples.wrapping_sub((*(*rel).pgstat_info).counts.delta_dead_tuples);
        /* Since ANALYZE's counts are estimates, we could have underflowed */
        livetuples = Max(livetuples, 0);
        deadtuples = Max(deadtuples, 0);
    }

    /* Store the data in the table's hash table entry. */
    ts = GetCurrentTimestamp();
    elapsedtime = TimestampDifferenceMilliseconds(starttime, ts) as PgStat_Counter;

    /* block acquiring lock for the same reason as pgstat_report_autovac() */
    entry_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_RELATION as PgStat_Kind,
        dboid,
        RelationGetRelid(rel) as uint64,
        false,
    );
    /* can't get dropped while accessed */
    Assert!(!entry_ref.is_null() && !(*entry_ref).shared_stats.is_null());

    shtabentry = (*entry_ref).shared_stats as *mut PgStatShared_Relation;
    tabentry = &raw mut (*shtabentry).stats;

    (*tabentry).live_tuples = livetuples;
    (*tabentry).dead_tuples = deadtuples;

    /*
     * If commanded, reset mod_since_analyze to zero.  This forgets any
     * changes that were committed while the ANALYZE was in progress, but we
     * have no good way to estimate how many of those there were.
     */
    if resetcounter {
        (*tabentry).mod_since_analyze = 0;
    }

    if AmAutoVacuumWorkerProcess() {
        (*tabentry).last_autoanalyze_time = ts;
        (*tabentry).autoanalyze_count = (*tabentry).autoanalyze_count.wrapping_add(1);
        (*tabentry).total_autoanalyze_time =
            (*tabentry).total_autoanalyze_time.wrapping_add(elapsedtime);
    } else {
        (*tabentry).last_analyze_time = ts;
        (*tabentry).analyze_count = (*tabentry).analyze_count.wrapping_add(1);
        (*tabentry).total_analyze_time = (*tabentry).total_analyze_time.wrapping_add(elapsedtime);
    }

    pgstat_unlock_entry(entry_ref);

    /* see pgstat_report_vacuum() */
    pgstat_flush_io(false);
    let _ = pgstat_flush_backend(false, PGSTAT_BACKEND_FLUSH_IO as uint32);
}

/*
 * count a tuple insertion of n tuples
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_heap_insert(rel: Relation, n: PgStat_Counter) {
    if pgstat_should_count_relation(rel) {
        let pgstat_info: *mut PgStat_TableStatus = (*rel).pgstat_info;

        ensure_tabstat_xact_level(pgstat_info);
        (*(*pgstat_info).trans).tuples_inserted =
            (*(*pgstat_info).trans).tuples_inserted.wrapping_add(n);
    }
}

/*
 * count a tuple update
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_heap_update(rel: Relation, hot: bool, newpage: bool) {
    Assert!(!(hot && newpage));

    if pgstat_should_count_relation(rel) {
        let pgstat_info: *mut PgStat_TableStatus = (*rel).pgstat_info;

        ensure_tabstat_xact_level(pgstat_info);
        (*(*pgstat_info).trans).tuples_updated =
            (*(*pgstat_info).trans).tuples_updated.wrapping_add(1);

        /*
         * tuples_hot_updated and tuples_newpage_updated counters are
         * nontransactional, so just advance them
         */
        if hot {
            (*pgstat_info).counts.tuples_hot_updated =
                (*pgstat_info).counts.tuples_hot_updated.wrapping_add(1);
        } else if newpage {
            (*pgstat_info).counts.tuples_newpage_updated =
                (*pgstat_info).counts.tuples_newpage_updated.wrapping_add(1);
        }
    }
}

/*
 * count a tuple deletion
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_heap_delete(rel: Relation) {
    if pgstat_should_count_relation(rel) {
        let pgstat_info: *mut PgStat_TableStatus = (*rel).pgstat_info;

        ensure_tabstat_xact_level(pgstat_info);
        (*(*pgstat_info).trans).tuples_deleted =
            (*(*pgstat_info).trans).tuples_deleted.wrapping_add(1);
    }
}

/*
 * update tuple counters due to truncate
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_truncate(rel: Relation) {
    if pgstat_should_count_relation(rel) {
        let pgstat_info: *mut PgStat_TableStatus = (*rel).pgstat_info;

        ensure_tabstat_xact_level(pgstat_info);
        save_truncdrop_counters((*pgstat_info).trans, false);
        (*(*pgstat_info).trans).tuples_inserted = 0;
        (*(*pgstat_info).trans).tuples_updated = 0;
        (*(*pgstat_info).trans).tuples_deleted = 0;
    }
}

/*
 * update dead-tuples count
 *
 * The semantics of this are that we are reporting the nontransactional
 * recovery of "delta" dead tuples; so delta_dead_tuples decreases
 * rather than increasing, and the change goes straight into the per-table
 * counter, not into transactional state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_update_heap_dead_tuples(rel: Relation, delta: c_int) {
    if pgstat_should_count_relation(rel) {
        let pgstat_info: *mut PgStat_TableStatus = (*rel).pgstat_info;

        (*pgstat_info).counts.delta_dead_tuples = (*pgstat_info)
            .counts
            .delta_dead_tuples
            .wrapping_sub(delta as PgStat_Counter);
    }
}

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * the collected statistics for one table or NULL. NULL doesn't mean
 * that the table doesn't exist, just that there are no statistics, so the
 * caller is better off to report ZERO instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_tabentry(relid: Oid) -> *mut PgStat_StatTabEntry {
    pgstat_fetch_stat_tabentry_ext(IsSharedRelation(relid), relid, null_mut())
}

/*
 * More efficient version of pgstat_fetch_stat_tabentry(), allowing to specify
 * whether the to-be-accessed table is a shared relation or not.  This version
 * also returns whether the caller can pfree() the result if desired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_tabentry_ext(
    shared: bool,
    reloid: Oid,
    may_free: *mut bool,
) -> *mut PgStat_StatTabEntry {
    let dboid: Oid = if shared { InvalidOid } else { MyDatabaseId };

    pgstat_fetch_entry(
        PGSTAT_KIND_RELATION as PgStat_Kind,
        dboid,
        reloid as uint64,
        may_free,
    ) as *mut PgStat_StatTabEntry
}

/*
 * find any existing PgStat_TableStatus entry for rel
 *
 * Find any existing PgStat_TableStatus entry for rel_id in the current
 * database. If not found, try finding from shared tables.
 *
 * If an entry is found, copy it and increment the copy's counters with their
 * subtransaction counterparts, then return the copy.  The caller may need to
 * pfree() the copy.
 *
 * If no entry found, return NULL, don't create a new one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_tabstat_entry(rel_id: Oid) -> *mut PgStat_TableStatus {
    let mut entry_ref: *mut PgStat_EntryRef;
    let mut trans: *mut PgStat_TableXactStatus;
    let tabentry: *mut PgStat_TableStatus;
    let mut tablestatus: *mut PgStat_TableStatus = null_mut();

    entry_ref = pgstat_fetch_pending_entry(
        PGSTAT_KIND_RELATION as PgStat_Kind,
        MyDatabaseId,
        rel_id as uint64,
    );
    if entry_ref.is_null() {
        entry_ref = pgstat_fetch_pending_entry(
            PGSTAT_KIND_RELATION as PgStat_Kind,
            InvalidOid,
            rel_id as uint64,
        );
        if entry_ref.is_null() {
            return tablestatus;
        }
    }

    tabentry = (*entry_ref).pending as *mut PgStat_TableStatus;
    tablestatus = palloc_object::<PgStat_TableStatus>();
    *tablestatus = *tabentry;

    /*
     * Reset tablestatus->trans in the copy of PgStat_TableStatus as it may
     * point to a shared memory area.  Its data is saved below, so removing it
     * does not matter.
     */
    (*tablestatus).trans = null_mut();

    /*
     * Live subtransaction counts are not included yet.  This is not a hot
     * code path so reconcile tuples_inserted, tuples_updated and
     * tuples_deleted even if the caller may not be interested in this data.
     */
    trans = (*tabentry).trans;
    while !trans.is_null() {
        (*tablestatus).counts.tuples_inserted = (*tablestatus)
            .counts
            .tuples_inserted
            .wrapping_add((*trans).tuples_inserted);
        (*tablestatus).counts.tuples_updated = (*tablestatus)
            .counts
            .tuples_updated
            .wrapping_add((*trans).tuples_updated);
        (*tablestatus).counts.tuples_deleted = (*tablestatus)
            .counts
            .tuples_deleted
            .wrapping_add((*trans).tuples_deleted);
        trans = (*trans).upper;
    }

    tablestatus
}

/*
 * Perform relation stats specific end-of-transaction work. Helper for
 * AtEOXact_PgStat.
 *
 * Transfer transactional insert/update counts into the base tabstat entries.
 * We don't bother to free any of the transactional state, since it's all in
 * TopTransactionContext and will go away anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_PgStat_Relations(
    xact_state: *mut PgStat_SubXactStatus,
    isCommit: bool,
) {
    let mut trans: *mut PgStat_TableXactStatus;

    trans = (*xact_state).first;
    while !trans.is_null() {
        let tabstat: *mut PgStat_TableStatus;

        Assert!((*trans).nest_level == 1);
        Assert!((*trans).upper.is_null());
        tabstat = (*trans).parent;
        Assert!((*tabstat).trans == trans);
        /* restore pre-truncate/drop stats (if any) in case of aborted xact */
        if !isCommit {
            restore_truncdrop_counters(trans);
        }
        /* count attempted actions regardless of commit/abort */
        (*tabstat).counts.tuples_inserted = (*tabstat)
            .counts
            .tuples_inserted
            .wrapping_add((*trans).tuples_inserted);
        (*tabstat).counts.tuples_updated = (*tabstat)
            .counts
            .tuples_updated
            .wrapping_add((*trans).tuples_updated);
        (*tabstat).counts.tuples_deleted = (*tabstat)
            .counts
            .tuples_deleted
            .wrapping_add((*trans).tuples_deleted);
        if isCommit {
            (*tabstat).counts.truncdropped = (*trans).truncdropped;
            if (*trans).truncdropped {
                /* forget live/dead stats seen by backend thus far */
                (*tabstat).counts.delta_live_tuples = 0;
                (*tabstat).counts.delta_dead_tuples = 0;
            }
            /* insert adds a live tuple, delete removes one */
            (*tabstat).counts.delta_live_tuples = (*tabstat).counts.delta_live_tuples.wrapping_add(
                (*trans)
                    .tuples_inserted
                    .wrapping_sub((*trans).tuples_deleted),
            );
            /* update and delete each create a dead tuple */
            (*tabstat).counts.delta_dead_tuples = (*tabstat).counts.delta_dead_tuples.wrapping_add(
                (*trans)
                    .tuples_updated
                    .wrapping_add((*trans).tuples_deleted),
            );
            /* insert, update, delete each count as one change event */
            (*tabstat).counts.changed_tuples = (*tabstat).counts.changed_tuples.wrapping_add(
                (*trans)
                    .tuples_inserted
                    .wrapping_add((*trans).tuples_updated)
                    .wrapping_add((*trans).tuples_deleted),
            );
        } else {
            /* inserted tuples are dead, deleted tuples are unaffected */
            (*tabstat).counts.delta_dead_tuples = (*tabstat).counts.delta_dead_tuples.wrapping_add(
                (*trans)
                    .tuples_inserted
                    .wrapping_add((*trans).tuples_updated),
            );
            /* an aborted xact generates no changed_tuple events */
        }
        (*tabstat).trans = null_mut();
        trans = (*trans).next;
    }
}

/*
 * Perform relation stats specific end-of-sub-transaction work. Helper for
 * AtEOSubXact_PgStat.
 *
 * Transfer transactional insert/update counts into the next higher
 * subtransaction state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_PgStat_Relations(
    xact_state: *mut PgStat_SubXactStatus,
    isCommit: bool,
    nestDepth: c_int,
) {
    let mut trans: *mut PgStat_TableXactStatus;
    let mut next_trans: *mut PgStat_TableXactStatus;

    trans = (*xact_state).first;
    while !trans.is_null() {
        let tabstat: *mut PgStat_TableStatus;

        next_trans = (*trans).next;
        Assert!((*trans).nest_level == nestDepth);
        tabstat = (*trans).parent;
        Assert!((*tabstat).trans == trans);

        if isCommit {
            if !(*trans).upper.is_null() && (*(*trans).upper).nest_level == nestDepth - 1 {
                if (*trans).truncdropped {
                    /* propagate the truncate/drop status one level up */
                    save_truncdrop_counters((*trans).upper, false);
                    /* replace upper xact stats with ours */
                    (*(*trans).upper).tuples_inserted = (*trans).tuples_inserted;
                    (*(*trans).upper).tuples_updated = (*trans).tuples_updated;
                    (*(*trans).upper).tuples_deleted = (*trans).tuples_deleted;
                } else {
                    (*(*trans).upper).tuples_inserted = (*(*trans).upper)
                        .tuples_inserted
                        .wrapping_add((*trans).tuples_inserted);
                    (*(*trans).upper).tuples_updated = (*(*trans).upper)
                        .tuples_updated
                        .wrapping_add((*trans).tuples_updated);
                    (*(*trans).upper).tuples_deleted = (*(*trans).upper)
                        .tuples_deleted
                        .wrapping_add((*trans).tuples_deleted);
                }
                (*tabstat).trans = (*trans).upper;
                pfree(trans.cast());
            } else {
                /*
                 * When there isn't an immediate parent state, we can just
                 * reuse the record instead of going through a palloc/pfree
                 * pushup (this works since it's all in TopTransactionContext
                 * anyway).  We have to re-link it into the parent level,
                 * though, and that might mean pushing a new entry into the
                 * pgStatXactStack.
                 */
                let upper_xact_state: *mut PgStat_SubXactStatus;

                upper_xact_state = pgstat_get_xact_stack_level(nestDepth - 1);
                (*trans).next = (*upper_xact_state).first;
                (*upper_xact_state).first = trans;
                (*trans).nest_level = nestDepth - 1;
            }
        } else {
            /*
             * On abort, update top-level tabstat counts, then forget the
             * subtransaction
             */

            /* first restore values obliterated by truncate/drop */
            restore_truncdrop_counters(trans);
            /* count attempted actions regardless of commit/abort */
            (*tabstat).counts.tuples_inserted = (*tabstat)
                .counts
                .tuples_inserted
                .wrapping_add((*trans).tuples_inserted);
            (*tabstat).counts.tuples_updated = (*tabstat)
                .counts
                .tuples_updated
                .wrapping_add((*trans).tuples_updated);
            (*tabstat).counts.tuples_deleted = (*tabstat)
                .counts
                .tuples_deleted
                .wrapping_add((*trans).tuples_deleted);
            /* inserted tuples are dead, deleted tuples are unaffected */
            (*tabstat).counts.delta_dead_tuples = (*tabstat).counts.delta_dead_tuples.wrapping_add(
                (*trans)
                    .tuples_inserted
                    .wrapping_add((*trans).tuples_updated),
            );
            (*tabstat).trans = (*trans).upper;
            pfree(trans.cast());
        }
        trans = next_trans;
    }
}

/*
 * Generate 2PC records for all the pending transaction-dependent relation
 * stats.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtPrepare_PgStat_Relations(xact_state: *mut PgStat_SubXactStatus) {
    let mut trans: *mut PgStat_TableXactStatus;

    trans = (*xact_state).first;
    while !trans.is_null() {
        let tabstat: *mut PgStat_TableStatus; /* PG_USED_FOR_ASSERTS_ONLY */
        /* uninitialized in the C; every field is assigned below */
        let mut record = MaybeUninit::<TwoPhasePgStatRecord>::uninit();
        let r: *mut TwoPhasePgStatRecord = record.as_mut_ptr();

        Assert!((*trans).nest_level == 1);
        Assert!((*trans).upper.is_null());
        tabstat = (*trans).parent;
        Assert!((*tabstat).trans == trans);

        (*r).tuples_inserted = (*trans).tuples_inserted;
        (*r).tuples_updated = (*trans).tuples_updated;
        (*r).tuples_deleted = (*trans).tuples_deleted;
        (*r).inserted_pre_truncdrop = (*trans).inserted_pre_truncdrop;
        (*r).updated_pre_truncdrop = (*trans).updated_pre_truncdrop;
        (*r).deleted_pre_truncdrop = (*trans).deleted_pre_truncdrop;
        (*r).id = (*tabstat).id;
        (*r).shared = (*tabstat).shared;
        (*r).truncdropped = (*trans).truncdropped;

        RegisterTwoPhaseRecord(
            TWOPHASE_RM_PGSTAT_ID as TwoPhaseRmgrId,
            0,
            r as *const c_void,
            size_of::<TwoPhasePgStatRecord>() as uint32,
        );
        trans = (*trans).next;
    }
}

/*
 * All we need do here is unlink the transaction stats state from the
 * nontransactional state.  The nontransactional action counts will be
 * reported to the stats system immediately, while the effects on live and
 * dead tuple counts are preserved in the 2PC state file.
 *
 * Note: AtEOXact_PgStat_Relations is not called during PREPARE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostPrepare_PgStat_Relations(xact_state: *mut PgStat_SubXactStatus) {
    let mut trans: *mut PgStat_TableXactStatus;

    trans = (*xact_state).first;
    while !trans.is_null() {
        let tabstat: *mut PgStat_TableStatus;

        tabstat = (*trans).parent;
        (*tabstat).trans = null_mut();
        trans = (*trans).next;
    }
}

/*
 * 2PC processing routine for COMMIT PREPARED case.
 *
 * Load the saved counts into our local pgstats state.
 */
/* fxid, info and len are unused, as in the C */
#[allow(unused_variables)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_twophase_postcommit(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    let rec: *mut TwoPhasePgStatRecord = recdata as *mut TwoPhasePgStatRecord;
    let pgstat_info: *mut PgStat_TableStatus;

    /* Find or create a tabstat entry for the rel */
    pgstat_info = pgstat_prep_relation_pending((*rec).id, (*rec).shared);

    /* Same math as in AtEOXact_PgStat, commit case */
    (*pgstat_info).counts.tuples_inserted = (*pgstat_info)
        .counts
        .tuples_inserted
        .wrapping_add((*rec).tuples_inserted);
    (*pgstat_info).counts.tuples_updated = (*pgstat_info)
        .counts
        .tuples_updated
        .wrapping_add((*rec).tuples_updated);
    (*pgstat_info).counts.tuples_deleted = (*pgstat_info)
        .counts
        .tuples_deleted
        .wrapping_add((*rec).tuples_deleted);
    (*pgstat_info).counts.truncdropped = (*rec).truncdropped;
    if (*rec).truncdropped {
        /* forget live/dead stats seen by backend thus far */
        (*pgstat_info).counts.delta_live_tuples = 0;
        (*pgstat_info).counts.delta_dead_tuples = 0;
    }
    (*pgstat_info).counts.delta_live_tuples = (*pgstat_info)
        .counts
        .delta_live_tuples
        .wrapping_add((*rec).tuples_inserted.wrapping_sub((*rec).tuples_deleted));
    (*pgstat_info).counts.delta_dead_tuples = (*pgstat_info)
        .counts
        .delta_dead_tuples
        .wrapping_add((*rec).tuples_updated.wrapping_add((*rec).tuples_deleted));
    (*pgstat_info).counts.changed_tuples = (*pgstat_info).counts.changed_tuples.wrapping_add(
        (*rec)
            .tuples_inserted
            .wrapping_add((*rec).tuples_updated)
            .wrapping_add((*rec).tuples_deleted),
    );
}

/*
 * 2PC processing routine for ROLLBACK PREPARED case.
 *
 * Load the saved counts into our local pgstats state, but treat them
 * as aborted.
 */
/* fxid, info and len are unused, as in the C */
#[allow(unused_variables)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_twophase_postabort(
    fxid: FullTransactionId,
    info: uint16,
    recdata: *mut c_void,
    len: uint32,
) {
    let rec: *mut TwoPhasePgStatRecord = recdata as *mut TwoPhasePgStatRecord;
    let pgstat_info: *mut PgStat_TableStatus;

    /* Find or create a tabstat entry for the rel */
    pgstat_info = pgstat_prep_relation_pending((*rec).id, (*rec).shared);

    /* Same math as in AtEOXact_PgStat, abort case */
    if (*rec).truncdropped {
        (*rec).tuples_inserted = (*rec).inserted_pre_truncdrop;
        (*rec).tuples_updated = (*rec).updated_pre_truncdrop;
        (*rec).tuples_deleted = (*rec).deleted_pre_truncdrop;
    }
    (*pgstat_info).counts.tuples_inserted = (*pgstat_info)
        .counts
        .tuples_inserted
        .wrapping_add((*rec).tuples_inserted);
    (*pgstat_info).counts.tuples_updated = (*pgstat_info)
        .counts
        .tuples_updated
        .wrapping_add((*rec).tuples_updated);
    (*pgstat_info).counts.tuples_deleted = (*pgstat_info)
        .counts
        .tuples_deleted
        .wrapping_add((*rec).tuples_deleted);
    (*pgstat_info).counts.delta_dead_tuples = (*pgstat_info)
        .counts
        .delta_dead_tuples
        .wrapping_add((*rec).tuples_inserted.wrapping_add((*rec).tuples_updated));
}

/*
 * Flush out pending stats for the entry
 *
 * If nowait is true and the lock could not be immediately acquired, returns
 * false without flushing the entry.  Otherwise returns true.
 *
 * Some of the stats are copied to the corresponding pending database stats
 * entry when successfully flushing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_relation_flush_cb(
    entry_ref: *mut PgStat_EntryRef,
    nowait: bool,
) -> bool {
    let dboid: Oid;
    let lstats: *mut PgStat_TableStatus; /* pending stats entry  */
    let shtabstats: *mut PgStatShared_Relation;
    let tabentry: *mut PgStat_StatTabEntry; /* table entry of shared stats */
    let dbentry: *mut PgStat_StatDBEntry; /* pending database entry */

    dboid = (*(*entry_ref).shared_entry).key.dboid;
    lstats = (*entry_ref).pending as *mut PgStat_TableStatus;
    shtabstats = (*entry_ref).shared_stats as *mut PgStatShared_Relation;

    /*
     * Ignore entries that didn't accumulate any actual counts, such as
     * indexes that were opened by the planner but not used.
     */
    if pg_memory_is_all_zeros(&raw const (*lstats).counts, size_of::<PgStat_TableCounts>()) {
        return true;
    }

    if !pgstat_lock_entry(entry_ref, nowait) {
        return false;
    }

    /* add the values to the shared entry. */
    tabentry = &raw mut (*shtabstats).stats;

    (*tabentry).numscans = (*tabentry).numscans.wrapping_add((*lstats).counts.numscans);
    if (*lstats).counts.numscans != 0 {
        let t: TimestampTz = GetCurrentTransactionStopTimestamp();

        if t > (*tabentry).lastscan {
            (*tabentry).lastscan = t;
        }
    }
    (*tabentry).tuples_returned = (*tabentry)
        .tuples_returned
        .wrapping_add((*lstats).counts.tuples_returned);
    (*tabentry).tuples_fetched = (*tabentry)
        .tuples_fetched
        .wrapping_add((*lstats).counts.tuples_fetched);
    (*tabentry).tuples_inserted = (*tabentry)
        .tuples_inserted
        .wrapping_add((*lstats).counts.tuples_inserted);
    (*tabentry).tuples_updated = (*tabentry)
        .tuples_updated
        .wrapping_add((*lstats).counts.tuples_updated);
    (*tabentry).tuples_deleted = (*tabentry)
        .tuples_deleted
        .wrapping_add((*lstats).counts.tuples_deleted);
    (*tabentry).tuples_hot_updated = (*tabentry)
        .tuples_hot_updated
        .wrapping_add((*lstats).counts.tuples_hot_updated);
    (*tabentry).tuples_newpage_updated = (*tabentry)
        .tuples_newpage_updated
        .wrapping_add((*lstats).counts.tuples_newpage_updated);

    /*
     * If table was truncated/dropped, first reset the live/dead counters.
     */
    if (*lstats).counts.truncdropped {
        (*tabentry).live_tuples = 0;
        (*tabentry).dead_tuples = 0;
        (*tabentry).ins_since_vacuum = 0;
    }

    (*tabentry).live_tuples = (*tabentry)
        .live_tuples
        .wrapping_add((*lstats).counts.delta_live_tuples);
    (*tabentry).dead_tuples = (*tabentry)
        .dead_tuples
        .wrapping_add((*lstats).counts.delta_dead_tuples);
    (*tabentry).mod_since_analyze = (*tabentry)
        .mod_since_analyze
        .wrapping_add((*lstats).counts.changed_tuples);

    /*
     * Using tuples_inserted to update ins_since_vacuum does mean that we'll
     * track aborted inserts too.  This isn't ideal, but otherwise probably
     * not worth adding an extra field for.  It may just amount to autovacuums
     * triggering for inserts more often than they maybe should, which is
     * probably not going to be common enough to be too concerned about here.
     */
    (*tabentry).ins_since_vacuum = (*tabentry)
        .ins_since_vacuum
        .wrapping_add((*lstats).counts.tuples_inserted);

    (*tabentry).blocks_fetched = (*tabentry)
        .blocks_fetched
        .wrapping_add((*lstats).counts.blocks_fetched);
    (*tabentry).blocks_hit = (*tabentry)
        .blocks_hit
        .wrapping_add((*lstats).counts.blocks_hit);

    /* Clamp live_tuples in case of negative delta_live_tuples */
    (*tabentry).live_tuples = Max((*tabentry).live_tuples, 0);
    /* Likewise for dead_tuples */
    (*tabentry).dead_tuples = Max((*tabentry).dead_tuples, 0);

    pgstat_unlock_entry(entry_ref);

    /* The entry was successfully flushed, add the same to database stats */
    dbentry = pgstat_prep_database_pending(dboid);
    (*dbentry).tuples_returned = (*dbentry)
        .tuples_returned
        .wrapping_add((*lstats).counts.tuples_returned);
    (*dbentry).tuples_fetched = (*dbentry)
        .tuples_fetched
        .wrapping_add((*lstats).counts.tuples_fetched);
    (*dbentry).tuples_inserted = (*dbentry)
        .tuples_inserted
        .wrapping_add((*lstats).counts.tuples_inserted);
    (*dbentry).tuples_updated = (*dbentry)
        .tuples_updated
        .wrapping_add((*lstats).counts.tuples_updated);
    (*dbentry).tuples_deleted = (*dbentry)
        .tuples_deleted
        .wrapping_add((*lstats).counts.tuples_deleted);
    (*dbentry).blocks_fetched = (*dbentry)
        .blocks_fetched
        .wrapping_add((*lstats).counts.blocks_fetched);
    (*dbentry).blocks_hit = (*dbentry)
        .blocks_hit
        .wrapping_add((*lstats).counts.blocks_hit);

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_relation_delete_pending_cb(entry_ref: *mut PgStat_EntryRef) {
    let pending: *mut PgStat_TableStatus = (*entry_ref).pending as *mut PgStat_TableStatus;

    if !(*pending).relation.is_null() {
        pgstat_unlink_relation((*pending).relation);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_relation_reset_timestamp_cb(
    header: *mut PgStatShared_Common,
    ts: TimestampTz,
) {
    (*(header as *mut PgStatShared_Relation))
        .stats
        .stat_reset_time = ts;
}

/*
 * Find or create a PgStat_TableStatus entry for rel. New entry is created and
 * initialized if not exists.
 */
unsafe fn pgstat_prep_relation_pending(rel_id: Oid, isshared: bool) -> *mut PgStat_TableStatus {
    let entry_ref: *mut PgStat_EntryRef;
    let pending: *mut PgStat_TableStatus;

    entry_ref = pgstat_prep_pending_entry(
        PGSTAT_KIND_RELATION as PgStat_Kind,
        if isshared { InvalidOid } else { MyDatabaseId },
        rel_id as uint64,
        null_mut(),
    );
    pending = (*entry_ref).pending as *mut PgStat_TableStatus;
    (*pending).id = rel_id;
    (*pending).shared = isshared;

    pending
}

/*
 * add a new (sub)transaction state record
 */
unsafe fn add_tabstat_xact_level(pgstat_info: *mut PgStat_TableStatus, nest_level: c_int) {
    let xact_state: *mut PgStat_SubXactStatus;
    let trans: *mut PgStat_TableXactStatus;

    /*
     * If this is the first rel to be modified at the current nest level, we
     * first have to push a transaction stack entry.
     */
    xact_state = pgstat_get_xact_stack_level(nest_level);

    /* Now make a per-table stack entry */
    trans = MemoryContextAllocZero(TopTransactionContext, size_of::<PgStat_TableXactStatus>())
        as *mut PgStat_TableXactStatus;
    (*trans).nest_level = nest_level;
    (*trans).upper = (*pgstat_info).trans;
    (*trans).parent = pgstat_info;
    (*trans).next = (*xact_state).first;
    (*xact_state).first = trans;
    (*pgstat_info).trans = trans;
}

/*
 * Add a new (sub)transaction record if needed.
 */
unsafe fn ensure_tabstat_xact_level(pgstat_info: *mut PgStat_TableStatus) {
    let nest_level: c_int = GetCurrentTransactionNestLevel();

    if (*pgstat_info).trans.is_null() || (*(*pgstat_info).trans).nest_level != nest_level {
        add_tabstat_xact_level(pgstat_info, nest_level);
    }
}

/*
 * Whenever a table is truncated/dropped, we save its i/u/d counters so that
 * they can be cleared, and if the (sub)xact that executed the truncate/drop
 * later aborts, the counters can be restored to the saved (pre-truncate/drop)
 * values.
 *
 * Note that for truncate we do this on the first truncate in any particular
 * subxact level only.
 */
unsafe fn save_truncdrop_counters(trans: *mut PgStat_TableXactStatus, is_drop: bool) {
    if !(*trans).truncdropped || is_drop {
        (*trans).inserted_pre_truncdrop = (*trans).tuples_inserted;
        (*trans).updated_pre_truncdrop = (*trans).tuples_updated;
        (*trans).deleted_pre_truncdrop = (*trans).tuples_deleted;
        (*trans).truncdropped = true;
    }
}

/*
 * restore counters when a truncate aborts
 */
unsafe fn restore_truncdrop_counters(trans: *mut PgStat_TableXactStatus) {
    if (*trans).truncdropped {
        (*trans).tuples_inserted = (*trans).inserted_pre_truncdrop;
        (*trans).tuples_updated = (*trans).updated_pre_truncdrop;
        (*trans).tuples_deleted = (*trans).deleted_pre_truncdrop;
    }
}
