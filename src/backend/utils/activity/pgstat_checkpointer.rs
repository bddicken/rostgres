/* -------------------------------------------------------------------------
 *
 * pgstat_checkpointer.rs
 *	  Implementation of checkpoint statistics.
 *
 * This file contains the implementation of checkpoint statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_checkpointer.rs
 *
 * Ported from pgstat_checkpointer.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(pgstat_report_checkpointer());
pg_check_decl!(pgstat_fetch_stat_checkpointer());
pg_check_decl!(pgstat_checkpointer_init_shmem_cb(_));
pg_check_decl!(pgstat_checkpointer_reset_all_cb(_));
pg_check_decl!(pgstat_checkpointer_snapshot_cb());

/* = {0} in the C */
#[unsafe(no_mangle)]
pub static mut PendingCheckpointerStats: PgStat_CheckpointerStats =
    unsafe { MaybeUninit::zeroed().assume_init() };

/* PendingCheckpointerStats has the type pgstat.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut PgStat_CheckpointerStats; 2] = [
            &raw mut pg_sys::PendingCheckpointerStats,
            &raw mut PendingCheckpointerStats,
        ];
    }
};

/*
 * Report checkpointer and IO statistics
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_checkpointer() {
    let stats_shmem: *mut PgStatShared_Checkpointer = &raw mut (*pgStatLocal.shmem).checkpointer;

    Assert!(!(*pgStatLocal.shmem).is_shutdown);
    pgstat_assert_is_up();

    /*
     * This function can be called even if nothing at all has happened. In
     * this case, avoid unnecessarily modifying the stats entry.
     */
    if pg_memory_is_all_zeros(
        &raw const PendingCheckpointerStats,
        size_of::<PgStat_CheckpointerStats>(),
    ) {
        return;
    }

    pgstat_begin_changecount_write(&raw mut (*stats_shmem).changecount);

    /* #define CHECKPOINTER_ACC(fld) stats_shmem->stats.fld += PendingCheckpointerStats.fld */
    macro_rules! CHECKPOINTER_ACC {
        ($fld:ident) => {
            (*stats_shmem).stats.$fld = (*stats_shmem)
                .stats
                .$fld
                .wrapping_add(PendingCheckpointerStats.$fld)
        };
    }
    CHECKPOINTER_ACC!(num_timed);
    CHECKPOINTER_ACC!(num_requested);
    CHECKPOINTER_ACC!(num_performed);
    CHECKPOINTER_ACC!(restartpoints_timed);
    CHECKPOINTER_ACC!(restartpoints_requested);
    CHECKPOINTER_ACC!(restartpoints_performed);
    CHECKPOINTER_ACC!(write_time);
    CHECKPOINTER_ACC!(sync_time);
    CHECKPOINTER_ACC!(buffers_written);
    CHECKPOINTER_ACC!(slru_written);

    pgstat_end_changecount_write(&raw mut (*stats_shmem).changecount);

    /*
     * Clear out the statistics buffer, so it can be re-used.
     */
    MemSet(
        &raw mut PendingCheckpointerStats,
        0,
        size_of::<PgStat_CheckpointerStats>(),
    );

    /*
     * Report IO statistics
     */
    pgstat_flush_io(false);
}

/*
 * pgstat_fetch_stat_checkpointer() -
 *
 * Support function for the SQL-callable pgstat* functions. Returns
 * a pointer to the checkpointer statistics struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_checkpointer() -> *mut PgStat_CheckpointerStats {
    pgstat_snapshot_fixed(PGSTAT_KIND_CHECKPOINTER as PgStat_Kind);

    &raw mut pgStatLocal.snapshot.checkpointer
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_checkpointer_init_shmem_cb(stats: *mut c_void) {
    let stats_shmem: *mut PgStatShared_Checkpointer = stats as *mut PgStatShared_Checkpointer;

    LWLockInitialize(
        &raw mut (*stats_shmem).lock,
        LWTRANCHE_PGSTATS_DATA as c_int,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_checkpointer_reset_all_cb(ts: TimestampTz) {
    let stats_shmem: *mut PgStatShared_Checkpointer = &raw mut (*pgStatLocal.shmem).checkpointer;

    /* see explanation above PgStatShared_Checkpointer for the reset protocol */
    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE);
    pgstat_copy_changecounted_stats(
        &raw mut (*stats_shmem).reset_offset,
        &raw mut (*stats_shmem).stats,
        size_of::<PgStat_CheckpointerStats>(),
        &raw mut (*stats_shmem).changecount,
    );
    (*stats_shmem).stats.stat_reset_timestamp = ts;
    LWLockRelease(&raw mut (*stats_shmem).lock);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_checkpointer_snapshot_cb() {
    let stats_shmem: *mut PgStatShared_Checkpointer = &raw mut (*pgStatLocal.shmem).checkpointer;
    let reset_offset: *mut PgStat_CheckpointerStats = &raw mut (*stats_shmem).reset_offset;
    let mut reset = MaybeUninit::<PgStat_CheckpointerStats>::uninit();

    pgstat_copy_changecounted_stats(
        &raw mut pgStatLocal.snapshot.checkpointer,
        &raw mut (*stats_shmem).stats,
        size_of::<PgStat_CheckpointerStats>(),
        &raw mut (*stats_shmem).changecount,
    );

    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_SHARED);
    memcpy(
        reset.as_mut_ptr().cast(),
        reset_offset.cast(),
        size_of::<PgStat_CheckpointerStats>(),
    );
    LWLockRelease(&raw mut (*stats_shmem).lock);
    let reset: *const PgStat_CheckpointerStats = reset.as_ptr();

    /* compensate by reset offsets */
    /* #define CHECKPOINTER_COMP(fld) pgStatLocal.snapshot.checkpointer.fld -= reset.fld; */
    macro_rules! CHECKPOINTER_COMP {
        ($fld:ident) => {
            pgStatLocal.snapshot.checkpointer.$fld = pgStatLocal
                .snapshot
                .checkpointer
                .$fld
                .wrapping_sub((*reset).$fld)
        };
    }
    CHECKPOINTER_COMP!(num_timed);
    CHECKPOINTER_COMP!(num_requested);
    CHECKPOINTER_COMP!(num_performed);
    CHECKPOINTER_COMP!(restartpoints_timed);
    CHECKPOINTER_COMP!(restartpoints_requested);
    CHECKPOINTER_COMP!(restartpoints_performed);
    CHECKPOINTER_COMP!(write_time);
    CHECKPOINTER_COMP!(sync_time);
    CHECKPOINTER_COMP!(buffers_written);
    CHECKPOINTER_COMP!(slru_written);
}
