/* -------------------------------------------------------------------------
 *
 * pgstat_lock.rs
 *	  Implementation of lock statistics.
 *
 * This file contains the implementation of lock statistics.  It is kept
 * separate from pgstat.c to enforce the line between the statistics
 * access / storage implementation and the details about individual types
 * of statistics.
 *
 * Copyright (c) 2021-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_lock.rs
 *
 * Ported from pgstat_lock.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pgstat_fetch_stat_lock());
pg_check_decl!(pgstat_lock_flush(_));
pg_check_decl!(pgstat_lock_flush_cb(_));
pg_check_decl!(pgstat_lock_init_shmem_cb(_));
pg_check_decl!(pgstat_lock_reset_all_cb(_));
pg_check_decl!(pgstat_lock_snapshot_cb());
pg_check_decl!(pgstat_count_lock_fastpath_exceeded(_));
pg_check_decl!(pgstat_count_lock_waits(_, _));

/* uninitialized in the C: a static, so zero */
static mut PendingLockStats: PgStat_PendingLock = unsafe { MaybeUninit::zeroed().assume_init() };
static mut have_lockstats: bool = false;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_lock() -> *mut PgStat_Lock {
    pgstat_snapshot_fixed(PGSTAT_KIND_LOCK as PgStat_Kind);

    &raw mut pgStatLocal.snapshot.lock
}

/*
 * Simpler wrapper of pgstat_lock_flush_cb()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_lock_flush(nowait: bool) {
    let _ = pgstat_lock_flush_cb(nowait);
}

/*
 * Flush out locally pending lock statistics
 *
 * If no stats have been recorded, this function returns false.
 *
 * If nowait is true, this function returns true if the lock could not be
 * acquired. Otherwise, return false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_lock_flush_cb(nowait: bool) -> bool {
    let lckstat_lock: *mut LWLock;
    let shstats: *mut PgStatShared_Lock;

    if !have_lockstats {
        return false;
    }

    shstats = &raw mut (*pgStatLocal.shmem).lock;
    lckstat_lock = &raw mut (*shstats).lock;

    if !nowait {
        LWLockAcquire(lckstat_lock, LW_EXCLUSIVE);
    } else if !LWLockConditionalAcquire(lckstat_lock, LW_EXCLUSIVE) {
        return true;
    }

    let mut i: c_int = 0;
    while i <= LOCKTAG_LAST_TYPE {
        /*
         * #define LOCKSTAT_ACC(fld) \
         *     (shstats->stats.stats[i].fld += PendingLockStats.stats[i].fld)
         */
        macro_rules! LOCKSTAT_ACC {
            ($fld:ident) => {
                (*shstats).stats.stats[i as usize].$fld = (*shstats).stats.stats[i as usize]
                    .$fld
                    .wrapping_add(PendingLockStats.stats[i as usize].$fld)
            };
        }
        LOCKSTAT_ACC!(waits);
        LOCKSTAT_ACC!(wait_time);
        LOCKSTAT_ACC!(fastpath_exceeded);
        i += 1;
    }

    LWLockRelease(lckstat_lock);

    memset(
        (&raw mut PendingLockStats).cast(),
        0,
        size_of::<PgStat_PendingLock>(),
    );
    have_lockstats = false;

    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_lock_init_shmem_cb(stats: *mut c_void) {
    let stat_shmem: *mut PgStatShared_Lock = stats as *mut PgStatShared_Lock;

    LWLockInitialize(&raw mut (*stat_shmem).lock, LWTRANCHE_PGSTATS_DATA as c_int);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_lock_reset_all_cb(ts: TimestampTz) {
    let lckstat_lock: *mut LWLock = &raw mut (*pgStatLocal.shmem).lock.lock;

    LWLockAcquire(lckstat_lock, LW_EXCLUSIVE);

    (*pgStatLocal.shmem).lock.stats.stat_reset_timestamp = ts;

    memset(
        (&raw mut (*pgStatLocal.shmem).lock.stats.stats).cast(),
        0,
        size_of::<[PgStat_LockEntry; (LOCKTAG_LAST_TYPE + 1) as usize]>(),
    );

    LWLockRelease(lckstat_lock);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_lock_snapshot_cb() {
    let lckstat_lock: *mut LWLock = &raw mut (*pgStatLocal.shmem).lock.lock;

    LWLockAcquire(lckstat_lock, LW_SHARED);

    pgStatLocal.snapshot.lock = (*pgStatLocal.shmem).lock.stats;

    LWLockRelease(lckstat_lock);
}

/*
 * Increment counter for lock not acquired with the fast-path, per lock
 * type, due to the fast-path slot limit reached.
 *
 * Note: This function should not be called in performance-sensitive paths,
 * like lock acquisitions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_lock_fastpath_exceeded(locktag_type: uint8) {
    Assert!(locktag_type as c_int <= LOCKTAG_LAST_TYPE);
    /* PendingLockStats.stats[locktag_type]: unchecked, as in the C */
    let entry: *mut PgStat_LockEntry = (&raw mut PendingLockStats.stats)
        .cast::<PgStat_LockEntry>()
        .add(locktag_type as usize);
    (*entry).fastpath_exceeded = (*entry).fastpath_exceeded.wrapping_add(1);
    have_lockstats = true;
    pgstat_report_fixed = true;
}

/*
 * Increment the number of waits and wait time, per lock type.
 *
 * Note: This function should not be called in performance-sensitive paths,
 * like lock acquisitions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_lock_waits(locktag_type: uint8, usecs: PgStat_Counter) {
    Assert!(locktag_type as c_int <= LOCKTAG_LAST_TYPE);
    /* PendingLockStats.stats[locktag_type]: unchecked, as in the C */
    let entry: *mut PgStat_LockEntry = (&raw mut PendingLockStats.stats)
        .cast::<PgStat_LockEntry>()
        .add(locktag_type as usize);
    (*entry).waits = (*entry).waits.wrapping_add(1);
    (*entry).wait_time = (*entry).wait_time.wrapping_add(usecs);
    have_lockstats = true;
    pgstat_report_fixed = true;
}
