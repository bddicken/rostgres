/* -------------------------------------------------------------------------
 *
 * pgstat_slru.rs
 *	  Implementation of SLRU statistics.
 *
 * This file contains the implementation of SLRU statistics. It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_slru.rs
 *
 * Ported from pgstat_slru.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};
use core::ptr::null;

use pg_sys::libc::{memcpy, memset, strcmp};
use pg_sys::*;

pg_check_decl!(pgstat_reset_slru(_));
pg_check_decl!(pgstat_count_slru_blocks_zeroed(_));
pg_check_decl!(pgstat_count_slru_blocks_hit(_));
pg_check_decl!(pgstat_count_slru_blocks_exists(_));
pg_check_decl!(pgstat_count_slru_blocks_read(_));
pg_check_decl!(pgstat_count_slru_blocks_written(_));
pg_check_decl!(pgstat_count_slru_flush(_));
pg_check_decl!(pgstat_count_slru_truncate(_));
pg_check_decl!(pgstat_fetch_slru());
pg_check_decl!(pgstat_get_slru_name(_));
pg_check_decl!(pgstat_get_slru_index(_));
pg_check_decl!(pgstat_slru_flush_cb(_));
pg_check_decl!(pgstat_slru_init_shmem_cb(_));
pg_check_decl!(pgstat_slru_reset_all_cb(_));
pg_check_decl!(pgstat_slru_snapshot_cb());

/*
 * SLRU statistics counts waiting to be flushed out.  We assume this variable
 * inits to zeroes.  Entries are one-to-one with slru_names[].  Changes of
 * SLRU counters are reported within critical sections so we use static memory
 * in order to avoid memory allocation.
 */
/* uninitialized in the C: a static, so zero */
static mut pending_SLRUStats: [PgStat_SLRUStats; SLRU_NUM_ELEMENTS] =
    unsafe { MaybeUninit::zeroed().assume_init() };
static mut have_slrustats: bool = false;

/*
 * Reset counters for a single SLRU.
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_slru(name: *const c_char) {
    let ts: TimestampTz = GetCurrentTimestamp();

    Assert!(!name.is_null());

    pgstat_reset_slru_counter_internal(pgstat_get_slru_index(name), ts);
}

/*
 * SLRU statistics count accumulation functions --- called from slru.c
 */

/*
 * #define PGSTAT_COUNT_SLRU(stat)                      \
 * void                                                 \
 * CppConcat(pgstat_count_slru_,stat)(int slru_idx)     \
 * {                                                    \
 *     get_slru_entry(slru_idx)->stat += 1;             \
 * }
 */
macro_rules! PGSTAT_COUNT_SLRU {
    ($name:ident, $stat:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(slru_idx: c_int) {
            let entry: *mut PgStat_SLRUStats = get_slru_entry(slru_idx);
            (*entry).$stat = (*entry).$stat.wrapping_add(1);
        }
    };
}

/* pgstat_count_slru_blocks_zeroed */
PGSTAT_COUNT_SLRU!(pgstat_count_slru_blocks_zeroed, blocks_zeroed);

/* pgstat_count_slru_blocks_hit */
PGSTAT_COUNT_SLRU!(pgstat_count_slru_blocks_hit, blocks_hit);

/* pgstat_count_slru_blocks_exists */
PGSTAT_COUNT_SLRU!(pgstat_count_slru_blocks_exists, blocks_exists);

/* pgstat_count_slru_blocks_read */
PGSTAT_COUNT_SLRU!(pgstat_count_slru_blocks_read, blocks_read);

/* pgstat_count_slru_blocks_written */
PGSTAT_COUNT_SLRU!(pgstat_count_slru_blocks_written, blocks_written);

/* pgstat_count_slru_flush */
PGSTAT_COUNT_SLRU!(pgstat_count_slru_flush, flush);

/* pgstat_count_slru_truncate */
PGSTAT_COUNT_SLRU!(pgstat_count_slru_truncate, truncate);

/*
 * Support function for the SQL-callable pgstat* functions. Returns
 * a pointer to the slru statistics struct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_slru() -> *mut PgStat_SLRUStats {
    pgstat_snapshot_fixed(PGSTAT_KIND_SLRU as PgStat_Kind);

    (&raw mut pgStatLocal.snapshot.slru).cast::<PgStat_SLRUStats>()
}

/*
 * Returns SLRU name for an index. The index may be above SLRU_NUM_ELEMENTS,
 * in which case this returns NULL. This allows writing code that does not
 * know the number of entries in advance.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_slru_name(slru_idx: c_int) -> *const c_char {
    if slru_idx < 0 || slru_idx as usize >= SLRU_NUM_ELEMENTS {
        return null();
    }

    /* in range: tested just above */
    slru_names[slru_idx as usize].as_ptr()
}

/*
 * Determine index of entry for a SLRU with a given name. If there's no exact
 * match, returns index of the last "other" entry used for SLRUs defined in
 * external projects.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_slru_index(name: *const c_char) -> c_int {
    let mut i: c_int;

    Assert!(!name.is_null());
    i = 0;
    while (i as usize) < SLRU_NUM_ELEMENTS {
        if strcmp(slru_names[i as usize].as_ptr(), name) == 0 {
            return i;
        }
        i += 1;
    }

    /* return index of the last entry (which is the "other" one) */
    (SLRU_NUM_ELEMENTS - 1) as c_int
}

/*
 * Flush out locally pending SLRU stats entries
 *
 * If nowait is true, this function returns true if the lock could not be
 * acquired. Otherwise return false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_slru_flush_cb(nowait: bool) -> bool {
    let stats_shmem: *mut PgStatShared_SLRU = &raw mut (*pgStatLocal.shmem).slru;
    let mut i: c_int;

    if !have_slrustats {
        return false;
    }

    if !nowait {
        LWLockAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE);
    } else if !LWLockConditionalAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE) {
        return true;
    }

    i = 0;
    while (i as usize) < SLRU_NUM_ELEMENTS {
        let sharedent: *mut PgStat_SLRUStats = &raw mut (*stats_shmem).stats[i as usize];
        let pendingent: *mut PgStat_SLRUStats = &raw mut pending_SLRUStats[i as usize];

        /* #define SLRU_ACC(fld) sharedent->fld += pendingent->fld */
        macro_rules! SLRU_ACC {
            ($fld:ident) => {
                (*sharedent).$fld = (*sharedent).$fld.wrapping_add((*pendingent).$fld)
            };
        }
        SLRU_ACC!(blocks_zeroed);
        SLRU_ACC!(blocks_hit);
        SLRU_ACC!(blocks_read);
        SLRU_ACC!(blocks_written);
        SLRU_ACC!(blocks_exists);
        SLRU_ACC!(flush);
        SLRU_ACC!(truncate);

        i += 1;
    }

    /* done, clear the pending entry */
    MemSet(
        &raw mut pending_SLRUStats,
        0,
        size_of::<[PgStat_SLRUStats; SLRU_NUM_ELEMENTS]>(),
    );

    LWLockRelease(&raw mut (*stats_shmem).lock);

    have_slrustats = false;

    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_slru_init_shmem_cb(stats: *mut c_void) {
    let stats_shmem: *mut PgStatShared_SLRU = stats as *mut PgStatShared_SLRU;

    LWLockInitialize(
        &raw mut (*stats_shmem).lock,
        LWTRANCHE_PGSTATS_DATA as c_int,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_slru_reset_all_cb(ts: TimestampTz) {
    let mut i: c_int = 0;
    while (i as usize) < SLRU_NUM_ELEMENTS {
        pgstat_reset_slru_counter_internal(i, ts);
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_slru_snapshot_cb() {
    let stats_shmem: *mut PgStatShared_SLRU = &raw mut (*pgStatLocal.shmem).slru;

    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_SHARED);

    memcpy(
        (&raw mut pgStatLocal.snapshot.slru).cast(),
        (&raw const (*stats_shmem).stats).cast(),
        size_of::<[PgStat_SLRUStats; SLRU_NUM_ELEMENTS]>(),
    );

    LWLockRelease(&raw mut (*stats_shmem).lock);
}

/*
 * Returns pointer to entry with counters for given SLRU (based on the name
 * stored in SlruCtl as lwlock tranche name).
 */
#[inline]
unsafe fn get_slru_entry(slru_idx: c_int) -> *mut PgStat_SLRUStats {
    pgstat_assert_is_up();

    /*
     * The postmaster should never register any SLRU statistics counts; if it
     * did, the counts would be duplicated into child processes via fork().
     */
    Assert!(IsUnderPostmaster || !IsPostmasterEnvironment);

    Assert!((slru_idx >= 0) && ((slru_idx as usize) < SLRU_NUM_ELEMENTS));

    have_slrustats = true;
    pgstat_report_fixed = true;

    /* &pending_SLRUStats[slru_idx]: the address, unchecked as in the C */
    (&raw mut pending_SLRUStats)
        .cast::<PgStat_SLRUStats>()
        .offset(slru_idx as isize)
}

unsafe fn pgstat_reset_slru_counter_internal(index: c_int, ts: TimestampTz) {
    let stats_shmem: *mut PgStatShared_SLRU = &raw mut (*pgStatLocal.shmem).slru;
    /* &stats_shmem->stats[index]: the address, unchecked as in the C */
    let entry: *mut PgStat_SLRUStats = (&raw mut (*stats_shmem).stats)
        .cast::<PgStat_SLRUStats>()
        .offset(index as isize);

    LWLockAcquire(&raw mut (*stats_shmem).lock, LW_EXCLUSIVE);

    memset(entry.cast(), 0, size_of::<PgStat_SLRUStats>());
    (*entry).stat_reset_timestamp = ts;

    LWLockRelease(&raw mut (*stats_shmem).lock);
}
