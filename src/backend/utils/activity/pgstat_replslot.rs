/* -------------------------------------------------------------------------
 *
 * pgstat_replslot.rs
 *	  Implementation of replication slot statistics.
 *
 * This file contains the implementation of replication slot statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Replication slot stats work a bit different than other variable-numbered
 * stats. Slots do not have oids (so they can be created on physical
 * replicas). Use the slot index as object id while running. However, the slot
 * index can change when restarting. That is addressed by using the name when
 * (de-)serializing. After a restart it is possible for slots to have been
 * dropped while shut down, which is addressed by not restoring stats for
 * slots that cannot be found by name when starting up.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_replslot.rs
 *
 * Ported from pgstat_replslot.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pgstat_reset_replslot(_));
pg_check_decl!(pgstat_report_replslot(_, _));
pg_check_decl!(pgstat_report_replslotsync(_));
pg_check_decl!(pgstat_create_replslot(_));
pg_check_decl!(pgstat_acquire_replslot(_));
pg_check_decl!(pgstat_drop_replslot(_));
pg_check_decl!(pgstat_fetch_replslot(_));
pg_check_decl!(pgstat_replslot_to_serialized_name_cb(_, _, _));
pg_check_decl!(pgstat_replslot_from_serialized_name_cb(_, _));
pg_check_decl!(pgstat_replslot_reset_timestamp_cb(_, _));

/* static int get_replslot_index(const char *name, bool need_lock); */

/*
 * Reset counters for a single replication slot.
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_replslot(name: *const c_char) {
    pg_func!(pgstat_reset_replslot);

    let slot: *mut ReplicationSlot;

    Assert!(!name.is_null());

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);

    /* Check if the slot exists with the given name. */
    slot = SearchNamedReplicationSlot(name, false);
    if slot.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("replication slot \"%s\" does not exist", name)
        );
    }

    /*
     * Reset stats if it is a logical slot. Nothing to do for physical slots
     * as we collect stats only for logical slots.
     */
    if SlotIsLogical(slot) {
        pgstat_reset(
            PGSTAT_KIND_REPLSLOT as PgStat_Kind,
            InvalidOid,
            ReplicationSlotIndex(slot) as uint64,
        );
    }

    LWLockRelease(ReplicationSlotControlLock());
}

/*
 * Report replication slot statistics.
 *
 * We can rely on the stats for the slot to exist and to belong to this
 * slot. We can only get here if pgstat_create_replslot() or
 * pgstat_acquire_replslot() have already been called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_replslot(
    slot: *mut ReplicationSlot,
    repSlotStat: *const PgStat_StatReplSlotEntry,
) {
    let entry_ref: *mut PgStat_EntryRef;
    let shstatent: *mut PgStatShared_ReplSlot;
    let statent: *mut PgStat_StatReplSlotEntry;

    entry_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_REPLSLOT as PgStat_Kind,
        InvalidOid,
        ReplicationSlotIndex(slot) as uint64,
        false,
    );
    shstatent = (*entry_ref).shared_stats.cast::<PgStatShared_ReplSlot>();
    statent = &raw mut (*shstatent).stats;

    /* Update the replication slot statistics */
    /* #define REPLSLOT_ACC(fld) statent->fld += repSlotStat->fld */
    macro_rules! REPLSLOT_ACC {
        ($fld:ident) => {
            (*statent).$fld = (*statent).$fld.wrapping_add((*repSlotStat).$fld)
        };
    }
    REPLSLOT_ACC!(spill_txns);
    REPLSLOT_ACC!(spill_count);
    REPLSLOT_ACC!(spill_bytes);
    REPLSLOT_ACC!(stream_txns);
    REPLSLOT_ACC!(stream_count);
    REPLSLOT_ACC!(stream_bytes);
    REPLSLOT_ACC!(mem_exceeded_count);
    REPLSLOT_ACC!(total_txns);
    REPLSLOT_ACC!(total_bytes);
    /* #undef REPLSLOT_ACC */

    pgstat_unlock_entry(entry_ref);
}

/*
 * Report replication slot sync skip statistics.
 *
 * Similar to pgstat_report_replslot(), we can rely on the stats for the
 * slot to exist and to belong to this slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_replslotsync(slot: *mut ReplicationSlot) {
    let entry_ref: *mut PgStat_EntryRef;
    let shstatent: *mut PgStatShared_ReplSlot;
    let statent: *mut PgStat_StatReplSlotEntry;

    /* Slot sync stats are valid only for synced logical slots on standby. */
    Assert!((*slot).data.synced);
    Assert!(RecoveryInProgress());

    entry_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_REPLSLOT as PgStat_Kind,
        InvalidOid,
        ReplicationSlotIndex(slot) as uint64,
        false,
    );
    Assert!(!entry_ref.is_null());

    shstatent = (*entry_ref).shared_stats.cast::<PgStatShared_ReplSlot>();
    statent = &raw mut (*shstatent).stats;

    (*statent).slotsync_skip_count = (*statent).slotsync_skip_count.wrapping_add(1);
    (*statent).slotsync_last_skip = GetCurrentTimestamp();

    pgstat_unlock_entry(entry_ref);
}

/*
 * Report replication slot creation.
 *
 * NB: This gets called with ReplicationSlotAllocationLock already held, be
 * careful about calling back into slot.c.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_create_replslot(slot: *mut ReplicationSlot) {
    let entry_ref: *mut PgStat_EntryRef;
    let shstatent: *mut PgStatShared_ReplSlot;

    Assert!(LWLockHeldByMeInMode(
        ReplicationSlotAllocationLock(),
        LW_EXCLUSIVE
    ));

    entry_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_REPLSLOT as PgStat_Kind,
        InvalidOid,
        ReplicationSlotIndex(slot) as uint64,
        false,
    );
    shstatent = (*entry_ref).shared_stats.cast::<PgStatShared_ReplSlot>();

    /*
     * NB: need to accept that there might be stats from an older slot, e.g.
     * if we previously crashed after dropping a slot.
     */
    memset(
        (&raw mut (*shstatent).stats).cast(),
        0,
        size_of::<PgStat_StatReplSlotEntry>() as _,
    );

    pgstat_unlock_entry(entry_ref);
}

/*
 * Report replication slot has been acquired.
 *
 * This guarantees that a stats entry exists during later
 * pgstat_report_replslot() or pgstat_report_replslotsync() calls.
 *
 * If we previously crashed, no stats data exists. But if we did not crash,
 * the stats do belong to this slot:
 * - the stats cannot belong to a dropped slot, pgstat_drop_replslot() would
 *   have been called
 * - if the slot was removed while shut down,
 *   pgstat_replslot_from_serialized_name_cb() returning false would have
 *   caused the stats to be dropped
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_acquire_replslot(slot: *mut ReplicationSlot) {
    pgstat_get_entry_ref(
        PGSTAT_KIND_REPLSLOT as PgStat_Kind,
        InvalidOid,
        ReplicationSlotIndex(slot) as uint64,
        true,
        null_mut(),
    );
}

/*
 * Report replication slot drop.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_drop_replslot(slot: *mut ReplicationSlot) {
    Assert!(LWLockHeldByMeInMode(
        ReplicationSlotAllocationLock(),
        LW_EXCLUSIVE
    ));

    if !pgstat_drop_entry(
        PGSTAT_KIND_REPLSLOT as PgStat_Kind,
        InvalidOid,
        ReplicationSlotIndex(slot) as uint64,
        false,
    ) {
        pgstat_request_entry_refs_gc();
    }
}

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * a pointer to the replication slot statistics struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_replslot(
    slotname: NameData,
) -> *mut PgStat_StatReplSlotEntry {
    let idx: c_int;
    let mut slotentry: *mut PgStat_StatReplSlotEntry = null_mut();

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);

    idx = get_replslot_index(NameStr(&raw const slotname), false);

    if idx != -1 {
        slotentry = pgstat_fetch_entry(
            PGSTAT_KIND_REPLSLOT as PgStat_Kind,
            InvalidOid,
            idx as uint64,
            null_mut(),
        )
        .cast::<PgStat_StatReplSlotEntry>();
    }

    LWLockRelease(ReplicationSlotControlLock());

    slotentry
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_replslot_to_serialized_name_cb(
    key: *const PgStat_HashKey,
    _header: *const PgStatShared_Common,
    name: *mut NameData,
) {
    pg_func!(pgstat_replslot_to_serialized_name_cb);

    /*
     * This is only called late during shutdown. The set of existing slots
     * isn't allowed to change at this point, we can assume that a slot exists
     * at the offset.
     */
    if !ReplicationSlotName((*key).objid as c_int, name) {
        elog!(
            ERROR,
            "could not find name for replication slot index %llu",
            (*key).objid
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_replslot_from_serialized_name_cb(
    name: *const NameData,
    key: *mut PgStat_HashKey,
) -> bool {
    let idx: c_int = get_replslot_index(NameStr(name), true);

    /* slot might have been deleted */
    if idx == -1 {
        return false;
    }

    (*key).kind = PGSTAT_KIND_REPLSLOT as PgStat_Kind;
    (*key).dboid = InvalidOid;
    (*key).objid = idx as uint64;

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_replslot_reset_timestamp_cb(
    header: *mut PgStatShared_Common,
    ts: TimestampTz,
) {
    (*header.cast::<PgStatShared_ReplSlot>())
        .stats
        .stat_reset_timestamp = ts;
}

unsafe fn get_replslot_index(name: *const c_char, need_lock: bool) -> c_int {
    let slot: *mut ReplicationSlot;

    Assert!(!name.is_null());

    slot = SearchNamedReplicationSlot(name, need_lock);

    if slot.is_null() {
        return -1;
    }

    ReplicationSlotIndex(slot)
}
