/* -------------------------------------------------------------------------
 *
 * pgstat_bgwriter.rs
 *	  Implementation of bgwriter statistics.
 *
 * This file contains the implementation of bgwriter statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_bgwriter.rs
 *
 * Ported from pgstat_bgwriter.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(pgstat_report_bgwriter());
pg_check_decl!(pgstat_fetch_stat_bgwriter());
pg_check_decl!(pgstat_bgwriter_init_shmem_cb(_));
pg_check_decl!(pgstat_bgwriter_reset_all_cb(_));
pg_check_decl!(pgstat_bgwriter_snapshot_cb());

/* = {0} in the C */
#[unsafe(no_mangle)]
pub static mut PendingBgWriterStats: PgStat_BgWriterStats =
    unsafe { MaybeUninit::zeroed().assume_init() };

/* PendingBgWriterStats has the type pgstat.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut PgStat_BgWriterStats; 2] = [
            &raw mut pg_sys::PendingBgWriterStats,
            &raw mut PendingBgWriterStats,
        ];
    }
};

/*
 * Report bgwriter and IO statistics
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_bgwriter() {
    let stats_shmem: *mut PgStatShared_BgWriter = &raw mut (*pgStatLocal.shmem).bgwriter;

    Assert!(!(*pgStatLocal.shmem).is_shutdown);
    pgstat_assert_is_up();

    /*
     * This function can be called even if nothing at all has happened. In
     * this case, avoid unnecessarily modifying the stats entry.
     */
    if pg_memory_is_all_zeros(
        &raw const PendingBgWriterStats,
        size_of::<PgStat_BgWriterStats>(),
    ) {
        return;
    }

    pgstat_begin_changecount_write(&raw mut (*stats_shmem).changecount);

    /* #define BGWRITER_ACC(fld) stats_shmem->stats.fld += PendingBgWriterStats.fld */
    macro_rules! BGWRITER_ACC {
        ($fld:ident) => {
            (*stats_shmem).stats.$fld = (*stats_shmem)
                .stats
                .$fld
                .wrapping_add(PendingBgWriterStats.$fld)
        };
    }
    BGWRITER_ACC!(buf_written_clean);
    BGWRITER_ACC!(maxwritten_clean);
    BGWRITER_ACC!(buf_alloc);

    pgstat_end_changecount_write(&raw mut (*stats_shmem).changecount);

    /*
     * Clear out the statistics buffer, so it can be re-used.
     */
    MemSet(
        &raw mut PendingBgWriterStats,
        0,
        size_of::<PgStat_BgWriterStats>(),
    );

    /*
     * Report IO statistics
     */
    pgstat_flush_io(false);
}

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * a pointer to the bgwriter statistics struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_bgwriter() -> *mut PgStat_BgWriterStats {
    pgstat_snapshot_fixed(PGSTAT_KIND_BGWRITER as PgStat_Kind);

    &raw mut pgStatLocal.snapshot.bgwriter
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_bgwriter_init_shmem_cb(stats: *mut c_void) {
    let stats_shmem: *mut PgStatShared_BgWriter = stats as *mut PgStatShared_BgWriter;

    LWLockInitialize(
        &raw mut (*stats_shmem).lock,
        LWTRANCHE_PGSTATS_DATA as c_int,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_bgwriter_reset_all_cb(ts: TimestampTz) {
    let stats_shmem: *mut PgStatShared_BgWriter = &raw mut (*pgStatLocal.shmem).bgwriter;

    /* see explanation above PgStatShared_BgWriter for the reset protocol */
    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE);
    pgstat_copy_changecounted_stats(
        &raw mut (*stats_shmem).reset_offset,
        &raw mut (*stats_shmem).stats,
        size_of::<PgStat_BgWriterStats>(),
        &raw mut (*stats_shmem).changecount,
    );
    (*stats_shmem).stats.stat_reset_timestamp = ts;
    LWLockRelease(&raw mut (*stats_shmem).lock);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_bgwriter_snapshot_cb() {
    let stats_shmem: *mut PgStatShared_BgWriter = &raw mut (*pgStatLocal.shmem).bgwriter;
    let reset_offset: *mut PgStat_BgWriterStats = &raw mut (*stats_shmem).reset_offset;
    let mut reset = MaybeUninit::<PgStat_BgWriterStats>::uninit();

    pgstat_copy_changecounted_stats(
        &raw mut pgStatLocal.snapshot.bgwriter,
        &raw mut (*stats_shmem).stats,
        size_of::<PgStat_BgWriterStats>(),
        &raw mut (*stats_shmem).changecount,
    );

    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_SHARED);
    memcpy(
        reset.as_mut_ptr().cast(),
        reset_offset.cast(),
        size_of::<PgStat_BgWriterStats>(),
    );
    LWLockRelease(&raw mut (*stats_shmem).lock);
    let reset: *const PgStat_BgWriterStats = reset.as_ptr();

    /* compensate by reset offsets */
    /* #define BGWRITER_COMP(fld) pgStatLocal.snapshot.bgwriter.fld -= reset.fld; */
    macro_rules! BGWRITER_COMP {
        ($fld:ident) => {
            pgStatLocal.snapshot.bgwriter.$fld = pgStatLocal
                .snapshot
                .bgwriter
                .$fld
                .wrapping_sub((*reset).$fld)
        };
    }
    BGWRITER_COMP!(buf_written_clean);
    BGWRITER_COMP!(maxwritten_clean);
    BGWRITER_COMP!(buf_alloc);
}
