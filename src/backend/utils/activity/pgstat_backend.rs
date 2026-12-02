/* -------------------------------------------------------------------------
 *
 * pgstat_backend.rs
 *	  Implementation of backend statistics.
 *
 * This file contains the implementation of backend statistics.  It is kept
 * separate from pgstat.c to enforce the line between the statistics access /
 * storage implementation and the details about individual types of
 * statistics.
 *
 * This statistics kind uses a proc number as object ID for the hash table
 * of pgstats.  Entries are created each time a process is spawned, and are
 * dropped when the process exits.  These are not written to the pgstats file
 * on disk.  Pending statistics are managed without direct interactions with
 * PgStat_EntryRef->pending, relying on PendingBackendStats instead so as it
 * is possible to report data within critical sections.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_backend.rs
 *
 * Ported from pgstat_backend.c.
 * -------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::{size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pgstat_count_backend_io_op_time(_, _, _, _));
pg_check_decl!(pgstat_count_backend_io_op(_, _, _, _, _));
pg_check_decl!(pgstat_fetch_stat_backend(_));
pg_check_decl!(pgstat_fetch_stat_backend_by_pid(_, _));
pg_check_decl!(pgstat_flush_backend(_, _));
pg_check_decl!(pgstat_backend_flush_cb(_));
pg_check_decl!(pgstat_create_backend(_));
pg_check_decl!(pgstat_tracks_backend_bktype(_));
pg_check_decl!(pgstat_backend_reset_timestamp_cb(_, _));

/*
 * Backend statistics counts waiting to be flushed out. These counters may be
 * reported within critical sections so we use static memory in order to avoid
 * memory allocation.
 */
static mut PendingBackendStats: PgStat_BackendPending = unsafe { zeroed() };
static mut backend_has_iostats: bool = false;

/*
 * WAL usage counters saved from pgWalUsage at the previous call to
 * pgstat_flush_backend().  This is used to calculate how much WAL usage
 * happens between pgstat_flush_backend() calls, by subtracting the
 * previous counters from the current ones.
 */
static mut prevBackendWalUsage: WalUsage = unsafe { zeroed() };

/*
 * &arr[i][j][k] for the [IOOBJECT_NUM_TYPES][IOCONTEXT_NUM_TYPES]
 * [IOOP_NUM_TYPES] arrays of the I/O stats, indexed without a bounds
 * check, as the C indexes them.
 */
#[inline(always)]
unsafe fn io_elem<T, const A: usize, const B: usize, const C: usize>(
    arr: *mut [[[T; C]; B]; A],
    i: usize,
    j: usize,
    k: usize,
) -> *mut T {
    arr.cast::<[[T; C]; B]>()
        .add(i)
        .cast::<[T; C]>()
        .add(j)
        .cast::<T>()
        .add(k)
}

/*
 * Utility routines to report I/O stats for backends, kept here to avoid
 * exposing PendingBackendStats to the outside world.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_backend_io_op_time(
    io_object: IOObject,
    io_context: IOContext,
    io_op: IOOp,
    io_time: instr_time,
) {
    Assert!(track_io_timing || track_wal_io_timing);

    if !pgstat_tracks_backend_bktype(MyBackendType) {
        return;
    }

    Assert!(pgstat_tracks_io_op(
        MyBackendType,
        io_object,
        io_context,
        io_op
    ));

    INSTR_TIME_ADD(
        io_elem(
            &raw mut PendingBackendStats.pending_io.pending_times,
            io_object as usize,
            io_context as usize,
            io_op as usize,
        ),
        io_time,
    );

    backend_has_iostats = true;
    pgstat_report_fixed = true;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_backend_io_op(
    io_object: IOObject,
    io_context: IOContext,
    io_op: IOOp,
    cnt: uint32,
    bytes: uint64,
) {
    let counts: *mut PgStat_Counter;
    let bytes_: *mut uint64;

    if !pgstat_tracks_backend_bktype(MyBackendType) {
        return;
    }

    Assert!(pgstat_tracks_io_op(
        MyBackendType,
        io_object,
        io_context,
        io_op
    ));

    /* PendingBackendStats.pending_io.counts[io_object][io_context][io_op] += cnt; */
    counts = io_elem(
        &raw mut PendingBackendStats.pending_io.counts,
        io_object as usize,
        io_context as usize,
        io_op as usize,
    );
    *counts = (*counts).wrapping_add(cnt as PgStat_Counter);
    /* PendingBackendStats.pending_io.bytes[io_object][io_context][io_op] += bytes; */
    bytes_ = io_elem(
        &raw mut PendingBackendStats.pending_io.bytes,
        io_object as usize,
        io_context as usize,
        io_op as usize,
    );
    *bytes_ = (*bytes_).wrapping_add(bytes);

    backend_has_iostats = true;
    pgstat_report_fixed = true;
}

/*
 * Returns statistics of a backend by proc number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_backend(procNumber: ProcNumber) -> *mut PgStat_Backend {
    let backend_entry: *mut PgStat_Backend;

    backend_entry = pgstat_fetch_entry(
        PGSTAT_KIND_BACKEND as PgStat_Kind,
        InvalidOid,
        procNumber as uint64,
        null_mut(),
    )
    .cast::<PgStat_Backend>();

    backend_entry
}

/*
 * Returns statistics of a backend by pid.
 *
 * This routine includes sanity checks to ensure that the backend exists and
 * is running.  "bktype" can be optionally defined to return the BackendType
 * of the backend whose statistics are returned.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_backend_by_pid(
    pid: c_int,
    bktype: *mut BackendType,
) -> *mut PgStat_Backend {
    let mut proc_: *mut PGPROC;
    let beentry: *mut PgBackendStatus;
    let procNumber: ProcNumber;
    let backend_stats: *mut PgStat_Backend;

    proc_ = BackendPidGetProc(pid);
    if !bktype.is_null() {
        *bktype = B_INVALID;
    }

    /* this could be an auxiliary process */
    if proc_.is_null() {
        proc_ = AuxiliaryPidGetProc(pid);
    }

    if proc_.is_null() {
        return null_mut();
    }

    procNumber = GetNumberFromPGProc(proc_) as ProcNumber;

    beentry = pgstat_get_beentry_by_proc_number(procNumber);
    if beentry.is_null() {
        return null_mut();
    }

    /* check if the backend type tracks statistics */
    if !pgstat_tracks_backend_bktype((*beentry).st_backendType) {
        return null_mut();
    }

    /* if PID does not match, leave */
    if (*beentry).st_procpid != pid {
        return null_mut();
    }

    if !bktype.is_null() {
        *bktype = (*beentry).st_backendType;
    }

    /*
     * Retrieve the entry.  Note that "beentry" may be freed depending on the
     * value of stats_fetch_consistency, so do not access it from this point.
     */
    backend_stats = pgstat_fetch_stat_backend(procNumber);
    if backend_stats.is_null() {
        if !bktype.is_null() {
            *bktype = B_INVALID;
        }
        return null_mut();
    }

    backend_stats
}

/*
 * Flush out locally pending backend IO statistics.  Locking is managed
 * by the caller.
 */
unsafe fn pgstat_flush_backend_entry_io(entry_ref: *mut PgStat_EntryRef) {
    let shbackendent: *mut PgStatShared_Backend;
    let bktype_shstats: *mut PgStat_BktypeIO;
    let mut pending_io: PgStat_PendingIO;

    /*
     * This function can be called even if nothing at all has happened for IO
     * statistics.  In this case, avoid unnecessarily modifying the stats
     * entry.
     */
    if !backend_has_iostats {
        return;
    }

    shbackendent = (*entry_ref).shared_stats.cast::<PgStatShared_Backend>();
    bktype_shstats = &raw mut (*shbackendent).stats.io_stats;
    pending_io = PendingBackendStats.pending_io;

    let mut io_object: c_int = 0;
    while io_object < IOOBJECT_NUM_TYPES as c_int {
        let mut io_context: c_int = 0;
        while io_context < IOCONTEXT_NUM_TYPES as c_int {
            let mut io_op: c_int = 0;
            while io_op < IOOP_NUM_TYPES as c_int {
                let time: instr_time;
                let (i, j, k) = (io_object as usize, io_context as usize, io_op as usize);
                let sh_counts = io_elem(&raw mut (*bktype_shstats).counts, i, j, k);
                let sh_bytes = io_elem(&raw mut (*bktype_shstats).bytes, i, j, k);
                let sh_times = io_elem(&raw mut (*bktype_shstats).times, i, j, k);

                *sh_counts =
                    (*sh_counts).wrapping_add(*io_elem(&raw mut pending_io.counts, i, j, k));
                *sh_bytes = (*sh_bytes).wrapping_add(*io_elem(&raw mut pending_io.bytes, i, j, k));
                time = *io_elem(&raw mut pending_io.pending_times, i, j, k);

                *sh_times = (*sh_times).wrapping_add(INSTR_TIME_GET_MICROSEC(time));
                io_op += 1;
            }
            io_context += 1;
        }
        io_object += 1;
    }

    /*
     * Clear out the statistics buffer, so it can be re-used.
     */
    MemSet(
        &raw mut PendingBackendStats.pending_io,
        0,
        size_of::<PgStat_PendingIO>(),
    );

    backend_has_iostats = false;
}

/*
 * To determine whether WAL usage happened.
 */
#[inline(always)]
unsafe fn pgstat_backend_wal_have_pending() -> bool {
    pgWalUsage.wal_records != prevBackendWalUsage.wal_records
}

/*
 * Flush out locally pending backend WAL statistics.  Locking is managed
 * by the caller.
 */
unsafe fn pgstat_flush_backend_entry_wal(entry_ref: *mut PgStat_EntryRef) {
    let shbackendent: *mut PgStatShared_Backend;
    let bktype_shstats: *mut PgStat_WalCounters;
    let mut wal_usage_diff: WalUsage = zeroed();

    /*
     * This function can be called even if nothing at all has happened for WAL
     * statistics.  In this case, avoid unnecessarily modifying the stats
     * entry.
     */
    if !pgstat_backend_wal_have_pending() {
        return;
    }

    shbackendent = (*entry_ref).shared_stats.cast::<PgStatShared_Backend>();
    bktype_shstats = &raw mut (*shbackendent).stats.wal_counters;

    /*
     * Calculate how much WAL usage counters were increased by subtracting the
     * previous counters from the current ones.
     */
    WalUsageAccumDiff(
        &raw mut wal_usage_diff,
        &raw const pgWalUsage,
        &raw const prevBackendWalUsage,
    );

    /*
     * #define WALSTAT_ACC(fld, var_to_add) \
     *     (bktype_shstats->fld += var_to_add.fld)
     */
    macro_rules! WALSTAT_ACC {
        ($fld:ident, $var_to_add:ident) => {
            (*bktype_shstats).$fld = (*bktype_shstats).$fld.wrapping_add($var_to_add.$fld)
        };
    }
    WALSTAT_ACC!(wal_buffers_full, wal_usage_diff);
    WALSTAT_ACC!(wal_records, wal_usage_diff);
    WALSTAT_ACC!(wal_fpi, wal_usage_diff);
    WALSTAT_ACC!(wal_bytes, wal_usage_diff);
    WALSTAT_ACC!(wal_fpi_bytes, wal_usage_diff);
    /* #undef WALSTAT_ACC */

    /*
     * Save the current counters for the subsequent calculation of WAL usage.
     */
    prevBackendWalUsage = pgWalUsage;
}

/*
 * Flush out locally pending backend statistics
 *
 * "flags" parameter controls which statistics to flush.  Returns true
 * if some statistics could not be flushed due to lock contention.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_flush_backend(nowait: bool, flags: uint32) -> bool {
    let entry_ref: *mut PgStat_EntryRef;
    let mut has_pending_data: bool = false;

    if !pgstat_tracks_backend_bktype(MyBackendType) {
        return false;
    }

    /* Some IO data pending? */
    if (flags & PGSTAT_BACKEND_FLUSH_IO as uint32) != 0 && backend_has_iostats {
        has_pending_data = true;
    }

    /* Some WAL data pending? */
    if (flags & PGSTAT_BACKEND_FLUSH_WAL as uint32) != 0 && pgstat_backend_wal_have_pending() {
        has_pending_data = true;
    }

    if !has_pending_data {
        return false;
    }

    entry_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_BACKEND as PgStat_Kind,
        InvalidOid,
        MyProcNumber as uint64,
        nowait,
    );
    if entry_ref.is_null() {
        return true;
    }

    /* Flush requested statistics */
    if (flags & PGSTAT_BACKEND_FLUSH_IO as uint32) != 0 {
        pgstat_flush_backend_entry_io(entry_ref);
    }

    if (flags & PGSTAT_BACKEND_FLUSH_WAL as uint32) != 0 {
        pgstat_flush_backend_entry_wal(entry_ref);
    }

    pgstat_unlock_entry(entry_ref);

    false
}

/*
 * Callback to flush out locally pending backend statistics.
 *
 * If some stats could not be flushed due to lock contention, return true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_backend_flush_cb(nowait: bool) -> bool {
    pgstat_flush_backend(nowait, PGSTAT_BACKEND_FLUSH_ALL as uint32)
}

/*
 * Create backend statistics entry for proc number.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_create_backend(procnum: ProcNumber) {
    let entry_ref: *mut PgStat_EntryRef;
    let shstatent: *mut PgStatShared_Backend;

    entry_ref = pgstat_get_entry_ref_locked(
        PGSTAT_KIND_BACKEND as PgStat_Kind,
        InvalidOid,
        procnum as uint64,
        false,
    );
    shstatent = (*entry_ref).shared_stats.cast::<PgStatShared_Backend>();

    /*
     * NB: need to accept that there might be stats from an older backend,
     * e.g. if we previously used this proc number.
     */
    memset(
        (&raw mut (*shstatent).stats).cast(),
        0,
        size_of::<PgStat_Backend>() as _,
    );
    pgstat_unlock_entry(entry_ref);

    MemSet(
        &raw mut PendingBackendStats,
        0,
        size_of::<PgStat_BackendPending>(),
    );
    backend_has_iostats = false;

    /*
     * Initialize prevBackendWalUsage with pgWalUsage so that
     * pgstat_backend_flush_cb() can calculate how much pgWalUsage counters
     * are increased by subtracting prevBackendWalUsage from pgWalUsage.
     */
    prevBackendWalUsage = pgWalUsage;
}

/*
 * Backend statistics are not collected for all BackendTypes.
 *
 * The following BackendTypes do not participate in the backend stats
 * subsystem:
 * - The same and for the same reasons as in pgstat_tracks_io_bktype().
 * - B_BG_WRITER, B_CHECKPOINTER, B_STARTUP and B_AUTOVAC_LAUNCHER because their
 * I/O stats are already visible in pg_stat_io and there is only one of those.
 *
 * Function returns true if BackendType participates in the backend stats
 * subsystem and false if it does not.
 *
 * When adding a new BackendType, also consider adding relevant restrictions to
 * pgstat_tracks_io_object() and pgstat_tracks_io_op().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_tracks_backend_bktype(bktype: BackendType) -> bool {
    /*
     * List every type so that new backend types trigger a warning about
     * needing to adjust this switch.
     */
    match bktype {
        B_INVALID | B_AUTOVAC_LAUNCHER | B_DEAD_END_BACKEND | B_ARCHIVER | B_LOGGER
        | B_BG_WRITER | B_CHECKPOINTER | B_IO_WORKER | B_STARTUP => return false,

        B_AUTOVAC_WORKER | B_BACKEND | B_BG_WORKER | B_STANDALONE_BACKEND | B_SLOTSYNC_WORKER
        | B_WAL_RECEIVER | B_WAL_SENDER | B_WAL_SUMMARIZER | B_WAL_WRITER => return true,

        _ => {}
    }

    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_backend_reset_timestamp_cb(
    header: *mut PgStatShared_Common,
    ts: TimestampTz,
) {
    (*header.cast::<PgStatShared_Backend>())
        .stats
        .stat_reset_timestamp = ts;
}
