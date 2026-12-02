/* -------------------------------------------------------------------------
 *
 * pgstat_wal.rs
 *	  Implementation of WAL statistics.
 *
 * This file contains the implementation of WAL statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_wal.rs
 *
 * Ported from pgstat_wal.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(pgstat_report_wal(_));
pg_check_decl!(pgstat_fetch_stat_wal());
pg_check_decl!(pgstat_wal_flush_cb(_));
pg_check_decl!(pgstat_wal_init_backend_cb());
pg_check_decl!(pgstat_wal_init_shmem_cb(_));
pg_check_decl!(pgstat_wal_reset_all_cb(_));
pg_check_decl!(pgstat_wal_snapshot_cb());

/*
 * WAL usage counters saved from pgWalUsage at the previous call to
 * pgstat_report_wal(). This is used to calculate how much WAL usage
 * happens between pgstat_report_wal() calls, by subtracting
 * the previous counters from the current ones.
 */
/* uninitialized in the C: a static, so zero */
static mut prevWalUsage: WalUsage = unsafe { MaybeUninit::zeroed().assume_init() };

/*
 * Calculate how much WAL usage counters have increased and update
 * shared WAL and IO statistics.
 *
 * Must be called by processes that generate WAL, that do not call
 * pgstat_report_stat(), like walwriter.
 *
 * "force" set to true ensures that the statistics are flushed; note that
 * this needs to acquire the pgstat shmem LWLock, waiting on it.  When
 * set to false, the statistics may not be flushed if the lock could not
 * be acquired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_wal(force: bool) {
    let nowait: bool;

    /* like in pgstat.c, don't wait for lock acquisition when !force */
    nowait = !force;

    /* flush wal stats */
    let _ = pgstat_wal_flush_cb(nowait);
    pgstat_flush_backend(nowait, PGSTAT_BACKEND_FLUSH_WAL as uint32);

    /* flush IO stats */
    pgstat_flush_io(nowait);
    let _ = pgstat_flush_backend(nowait, PGSTAT_BACKEND_FLUSH_IO as uint32);
}

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * a pointer to the WAL statistics struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_wal() -> *mut PgStat_WalStats {
    pgstat_snapshot_fixed(PGSTAT_KIND_WAL as PgStat_Kind);

    &raw mut pgStatLocal.snapshot.wal
}

/*
 * To determine whether WAL usage happened.
 */
#[inline]
unsafe fn pgstat_wal_have_pending() -> bool {
    pgWalUsage.wal_records != prevWalUsage.wal_records
}

/*
 * Calculate how much WAL usage counters have increased by subtracting the
 * previous counters from the current ones.
 *
 * If nowait is true, this function returns true if the lock could not be
 * acquired. Otherwise return false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_wal_flush_cb(nowait: bool) -> bool {
    let stats_shmem: *mut PgStatShared_Wal = &raw mut (*pgStatLocal.shmem).wal;
    /* = {0} in the C */
    let mut wal_usage_diff: WalUsage = MaybeUninit::zeroed().assume_init();

    Assert!(IsUnderPostmaster || !IsPostmasterEnvironment);
    Assert!(!pgStatLocal.shmem.is_null() && !(*pgStatLocal.shmem).is_shutdown);

    /*
     * This function can be called even if nothing at all has happened. Avoid
     * taking lock for nothing in that case.
     */
    if !pgstat_wal_have_pending() {
        return false;
    }

    /*
     * We don't update the WAL usage portion of the local WalStats elsewhere.
     * Calculate how much WAL usage counters were increased by subtracting the
     * previous counters from the current ones.
     */
    WalUsageAccumDiff(
        &raw mut wal_usage_diff,
        &raw const pgWalUsage,
        &raw const prevWalUsage,
    );

    if !nowait {
        LWLockAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE);
    } else if !LWLockConditionalAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE) {
        return true;
    }

    /*
     * #define WALSTAT_ACC(fld, var_to_add) \
     *     (stats_shmem->stats.wal_counters.fld += var_to_add.fld)
     */
    macro_rules! WALSTAT_ACC {
        ($fld:ident, $var_to_add:ident) => {
            (*stats_shmem).stats.wal_counters.$fld = (*stats_shmem)
                .stats
                .wal_counters
                .$fld
                .wrapping_add($var_to_add.$fld)
        };
    }
    WALSTAT_ACC!(wal_records, wal_usage_diff);
    WALSTAT_ACC!(wal_fpi, wal_usage_diff);
    WALSTAT_ACC!(wal_bytes, wal_usage_diff);
    WALSTAT_ACC!(wal_fpi_bytes, wal_usage_diff);
    WALSTAT_ACC!(wal_buffers_full, wal_usage_diff);

    LWLockRelease(&raw mut (*stats_shmem).lock);

    /*
     * Save the current counters for the subsequent calculation of WAL usage.
     */
    prevWalUsage = pgWalUsage;

    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_wal_init_backend_cb() {
    /*
     * Initialize prevWalUsage with pgWalUsage so that pgstat_wal_flush_cb()
     * can calculate how much pgWalUsage counters are increased by subtracting
     * prevWalUsage from pgWalUsage.
     */
    prevWalUsage = pgWalUsage;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_wal_init_shmem_cb(stats: *mut c_void) {
    let stats_shmem: *mut PgStatShared_Wal = stats as *mut PgStatShared_Wal;

    LWLockInitialize(
        &raw mut (*stats_shmem).lock,
        LWTRANCHE_PGSTATS_DATA as c_int,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_wal_reset_all_cb(ts: TimestampTz) {
    let stats_shmem: *mut PgStatShared_Wal = &raw mut (*pgStatLocal.shmem).wal;

    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE);
    memset(
        (&raw mut (*stats_shmem).stats).cast(),
        0,
        size_of::<PgStat_WalStats>(),
    );
    (*stats_shmem).stats.stat_reset_timestamp = ts;
    LWLockRelease(&raw mut (*stats_shmem).lock);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_wal_snapshot_cb() {
    let stats_shmem: *mut PgStatShared_Wal = &raw mut (*pgStatLocal.shmem).wal;

    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_SHARED);
    memcpy(
        (&raw mut pgStatLocal.snapshot.wal).cast(),
        (&raw const (*stats_shmem).stats).cast(),
        size_of::<PgStat_WalStats>(),
    );
    LWLockRelease(&raw mut (*stats_shmem).lock);
}
