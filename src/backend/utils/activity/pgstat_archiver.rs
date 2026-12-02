/* -------------------------------------------------------------------------
 *
 * pgstat_archiver.rs
 *	  Implementation of archiver statistics.
 *
 * This file contains the implementation of archiver statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_archiver.rs
 *
 * Ported from pgstat_archiver.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(pgstat_report_archiver(_, _));
pg_check_decl!(pgstat_fetch_stat_archiver());
pg_check_decl!(pgstat_archiver_init_shmem_cb(_));
pg_check_decl!(pgstat_archiver_reset_all_cb(_));
pg_check_decl!(pgstat_archiver_snapshot_cb());

/* sizeof(stats_shmem->stats.last_archived_wal) and last_failed_wal */
const _: () = {
    #[allow(dead_code)]
    fn check(s: PgStat_ArchiverStats) {
        let _: [c_char; (MAX_XFN_CHARS + 1) as usize] = s.last_archived_wal;
        let _: [c_char; (MAX_XFN_CHARS + 1) as usize] = s.last_failed_wal;
    }
};

/*
 * Report archiver statistics
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_archiver(xlog: *const c_char, failed: bool) {
    let stats_shmem: *mut PgStatShared_Archiver = &raw mut (*pgStatLocal.shmem).archiver;
    let now: TimestampTz = GetCurrentTimestamp();

    pgstat_begin_changecount_write(&raw mut (*stats_shmem).changecount);

    if failed {
        (*stats_shmem).stats.failed_count = (*stats_shmem).stats.failed_count.wrapping_add(1);
        memcpy(
            (&raw mut (*stats_shmem).stats.last_failed_wal).cast(),
            xlog.cast(),
            size_of::<[c_char; (MAX_XFN_CHARS + 1) as usize]>(),
        );
        (*stats_shmem).stats.last_failed_timestamp = now;
    } else {
        (*stats_shmem).stats.archived_count = (*stats_shmem).stats.archived_count.wrapping_add(1);
        memcpy(
            (&raw mut (*stats_shmem).stats.last_archived_wal).cast(),
            xlog.cast(),
            size_of::<[c_char; (MAX_XFN_CHARS + 1) as usize]>(),
        );
        (*stats_shmem).stats.last_archived_timestamp = now;
    }

    pgstat_end_changecount_write(&raw mut (*stats_shmem).changecount);
}

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * a pointer to the archiver statistics struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_archiver() -> *mut PgStat_ArchiverStats {
    pgstat_snapshot_fixed(PGSTAT_KIND_ARCHIVER as PgStat_Kind);

    &raw mut pgStatLocal.snapshot.archiver
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_archiver_init_shmem_cb(stats: *mut c_void) {
    let stats_shmem: *mut PgStatShared_Archiver = stats as *mut PgStatShared_Archiver;

    LWLockInitialize(
        &raw mut (*stats_shmem).lock,
        LWTRANCHE_PGSTATS_DATA as c_int,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_archiver_reset_all_cb(ts: TimestampTz) {
    let stats_shmem: *mut PgStatShared_Archiver = &raw mut (*pgStatLocal.shmem).archiver;

    /* see explanation above PgStatShared_Archiver for the reset protocol */
    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE);
    pgstat_copy_changecounted_stats(
        &raw mut (*stats_shmem).reset_offset,
        &raw mut (*stats_shmem).stats,
        size_of::<PgStat_ArchiverStats>(),
        &raw mut (*stats_shmem).changecount,
    );
    (*stats_shmem).stats.stat_reset_timestamp = ts;
    LWLockRelease(&raw mut (*stats_shmem).lock);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_archiver_snapshot_cb() {
    let stats_shmem: *mut PgStatShared_Archiver = &raw mut (*pgStatLocal.shmem).archiver;
    let stat_snap: *mut PgStat_ArchiverStats = &raw mut pgStatLocal.snapshot.archiver;
    let reset_offset: *mut PgStat_ArchiverStats = &raw mut (*stats_shmem).reset_offset;
    let mut reset = MaybeUninit::<PgStat_ArchiverStats>::uninit();

    pgstat_copy_changecounted_stats(
        stat_snap,
        &raw mut (*stats_shmem).stats,
        size_of::<PgStat_ArchiverStats>(),
        &raw mut (*stats_shmem).changecount,
    );

    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_SHARED);
    memcpy(
        reset.as_mut_ptr().cast(),
        reset_offset.cast(),
        size_of::<PgStat_ArchiverStats>(),
    );
    LWLockRelease(&raw mut (*stats_shmem).lock);
    let reset: *const PgStat_ArchiverStats = reset.as_ptr();

    /* compensate by reset offsets */
    if (*stat_snap).archived_count == (*reset).archived_count {
        (*stat_snap).last_archived_wal[0] = 0;
        (*stat_snap).last_archived_timestamp = 0;
    }
    (*stat_snap).archived_count = (*stat_snap)
        .archived_count
        .wrapping_sub((*reset).archived_count);

    if (*stat_snap).failed_count == (*reset).failed_count {
        (*stat_snap).last_failed_wal[0] = 0;
        (*stat_snap).last_failed_timestamp = 0;
    }
    (*stat_snap).failed_count = (*stat_snap)
        .failed_count
        .wrapping_sub((*reset).failed_count);
}
