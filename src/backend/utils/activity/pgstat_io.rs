/* -------------------------------------------------------------------------
 *
 * pgstat_io.rs
 *	  Implementation of IO statistics.
 *
 * This file contains the implementation of IO statistics. It is kept separate
 * from pgstat.c to enforce the line between the statistics access / storage
 * implementation and the details about individual types of statistics.
 *
 * Copyright (c) 2021-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/pgstat_io.rs
 *
 * Ported from pgstat_io.c.
 * -------------------------------------------------------------------------
 */

/*
 * The C indexes its [IOOBJECT_NUM_TYPES][IOCONTEXT_NUM_TYPES][IOOP_NUM_TYPES]
 * arrays, and the per-BackendType arrays, with values it checks only with
 * Assert.  Those accesses go through io_elem() and bktype_elem(), which
 * compute the element's address as the C does, without a bounds check.
 * The loops index with their counters, bounded by the array lengths.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pgstat_bktype_io_stats_valid(_, _));
pg_check_decl!(pgstat_count_io_op(_, _, _, _, _));
pg_check_decl!(pgstat_prepare_io_time(_));
pg_check_decl!(pgstat_count_io_op_time(_, _, _, _, _, _));
pg_check_decl!(pgstat_fetch_stat_io());
pg_check_decl!(pgstat_flush_io(_));
pg_check_decl!(pgstat_io_flush_cb(_));
pg_check_decl!(pgstat_get_io_context_name(_));
pg_check_decl!(pgstat_get_io_object_name(_));
pg_check_decl!(pgstat_io_init_shmem_cb(_));
pg_check_decl!(pgstat_io_reset_all_cb(_));
pg_check_decl!(pgstat_io_snapshot_cb());
pg_check_decl!(pgstat_tracks_io_bktype(_));
pg_check_decl!(pgstat_tracks_io_object(_, _, _));
pg_check_decl!(pgstat_tracks_io_op(_, _, _, _));

/* uninitialized in the C: a static, so zero */
static mut PendingIOStats: PgStat_PendingIO = unsafe { MaybeUninit::zeroed().assume_init() };
static mut have_iostats: bool = false;

/// `&arr[io_object][io_context][io_op]`, unchecked as in the C.
#[inline(always)]
unsafe fn io_elem<T>(
    arr: *mut [[[T; IOOP_NUM_TYPES as usize]; IOCONTEXT_NUM_TYPES as usize];
        IOOBJECT_NUM_TYPES as usize],
    io_object: IOObject,
    io_context: IOContext,
    io_op: IOOp,
) -> *mut T {
    arr.cast::<[[T; IOOP_NUM_TYPES as usize]; IOCONTEXT_NUM_TYPES as usize]>()
        .add(io_object as usize)
        .cast::<[T; IOOP_NUM_TYPES as usize]>()
        .add(io_context as usize)
        .cast::<T>()
        .add(io_op as usize)
}

/// `&arr[bktype]`, unchecked as in the C.
#[inline(always)]
unsafe fn bktype_elem<T>(arr: *mut [T; BACKEND_NUM_TYPES as usize], bktype: BackendType) -> *mut T {
    arr.cast::<T>().add(bktype as usize)
}

/*
 * Check that stats have not been counted for any combination of IOObject,
 * IOContext, and IOOp which are not tracked for the passed-in BackendType.
 * Non-zero time with a zero operation count is allowed as there are cases
 * where this may be appropriate -- like when a backend is waiting on IO
 * initiated by another backend.
 *
 * The passed-in PgStat_BktypeIO must contain stats from the BackendType
 * specified by the second parameter. Caller is responsible for locking the
 * passed-in PgStat_BktypeIO, if needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_bktype_io_stats_valid(
    backend_io: *mut PgStat_BktypeIO,
    bktype: BackendType,
) -> bool {
    let mut io_object: c_int = 0;
    while io_object < IOOBJECT_NUM_TYPES {
        let mut io_context: c_int = 0;
        while io_context < IOCONTEXT_NUM_TYPES {
            let mut io_op: c_int = 0;
            while io_op < IOOP_NUM_TYPES {
                /* we don't track it, and it is not 0 */
                if !pgstat_tracks_io_op(
                    bktype,
                    io_object as IOObject,
                    io_context as IOContext,
                    io_op as IOOp,
                ) && ((*backend_io).counts[io_object as usize][io_context as usize]
                    [io_op as usize]
                    != 0
                    || (*backend_io).times[io_object as usize][io_context as usize][io_op as usize]
                        != 0)
                {
                    return false;
                }
                io_op += 1;
            }
            io_context += 1;
        }
        io_object += 1;
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_io_op(
    io_object: IOObject,
    io_context: IOContext,
    io_op: IOOp,
    cnt: uint32,
    bytes: uint64,
) {
    Assert!((io_object as c_uint) < IOOBJECT_NUM_TYPES as c_uint);
    Assert!((io_context as c_uint) < IOCONTEXT_NUM_TYPES as c_uint);
    Assert!(pgstat_is_ioop_tracked_in_bytes(io_op) || bytes == 0);
    Assert!(pgstat_tracks_io_op(
        MyBackendType,
        io_object,
        io_context,
        io_op
    ));

    let count: *mut PgStat_Counter =
        io_elem(&raw mut PendingIOStats.counts, io_object, io_context, io_op);
    *count = (*count).wrapping_add(cnt as PgStat_Counter);
    let nbytes: *mut uint64 = io_elem(&raw mut PendingIOStats.bytes, io_object, io_context, io_op);
    *nbytes = (*nbytes).wrapping_add(bytes);

    /* Add the per-backend counts */
    pgstat_count_backend_io_op(io_object, io_context, io_op, cnt, bytes);

    have_iostats = true;
    pgstat_report_fixed = true;
}

/*
 * Initialize the internal timing for an IO operation, depending on an
 * IO timing GUC.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_prepare_io_time(track_io_guc: bool) -> instr_time {
    /* uninitialized in the C */
    let mut io_start: instr_time = MaybeUninit::zeroed().assume_init();

    if track_io_guc {
        INSTR_TIME_SET_CURRENT(&raw mut io_start);
    } else {
        /*
         * There is no need to set io_start when an IO timing GUC is disabled.
         * Initialize it to zero to avoid compiler warnings and to let
         * pgstat_count_io_op_time() know that timings should be ignored.
         */
        INSTR_TIME_SET_ZERO(&raw mut io_start);
    }

    io_start
}

/*
 * Like pgstat_count_io_op() except it also accumulates time.
 *
 * The calls related to pgstat_count_buffer_*() are for pgstat_database.  As
 * pg_stat_database only counts block read and write times, these are done for
 * IOOP_READ, IOOP_WRITE and IOOP_EXTEND.
 *
 * pgBufferUsage is used for EXPLAIN.  pgBufferUsage has write and read stats
 * for shared, local and temporary blocks.  pg_stat_io does not track the
 * activity of temporary blocks, so these are ignored here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_count_io_op_time(
    io_object: IOObject,
    io_context: IOContext,
    io_op: IOOp,
    start_time: instr_time,
    cnt: uint32,
    bytes: uint64,
) {
    if !INSTR_TIME_IS_ZERO(start_time) {
        /* uninitialized in the C */
        let mut io_time: instr_time = MaybeUninit::zeroed().assume_init();

        INSTR_TIME_SET_CURRENT(&raw mut io_time);
        INSTR_TIME_SUBTRACT(&raw mut io_time, start_time);

        if io_object != IOOBJECT_WAL {
            if io_op == IOOP_WRITE || io_op == IOOP_EXTEND {
                pgstat_count_buffer_write_time(INSTR_TIME_GET_MICROSEC(io_time));
                if io_object == IOOBJECT_RELATION {
                    INSTR_TIME_ADD(&raw mut pgBufferUsage.shared_blk_write_time, io_time);
                } else if io_object == IOOBJECT_TEMP_RELATION {
                    INSTR_TIME_ADD(&raw mut pgBufferUsage.local_blk_write_time, io_time);
                }
            } else if io_op == IOOP_READ {
                pgstat_count_buffer_read_time(INSTR_TIME_GET_MICROSEC(io_time));
                if io_object == IOOBJECT_RELATION {
                    INSTR_TIME_ADD(&raw mut pgBufferUsage.shared_blk_read_time, io_time);
                } else if io_object == IOOBJECT_TEMP_RELATION {
                    INSTR_TIME_ADD(&raw mut pgBufferUsage.local_blk_read_time, io_time);
                }
            }
        }

        INSTR_TIME_ADD(
            io_elem(
                &raw mut PendingIOStats.pending_times,
                io_object,
                io_context,
                io_op,
            ),
            io_time,
        );

        /* Add the per-backend count */
        pgstat_count_backend_io_op_time(io_object, io_context, io_op, io_time);
    }

    pgstat_count_io_op(io_object, io_context, io_op, cnt, bytes);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_io() -> *mut PgStat_IO {
    pgstat_snapshot_fixed(PGSTAT_KIND_IO as PgStat_Kind);

    &raw mut pgStatLocal.snapshot.io
}

/*
 * Simpler wrapper of pgstat_io_flush_cb()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_flush_io(nowait: bool) {
    let _ = pgstat_io_flush_cb(nowait);
}

/*
 * Flush out locally pending IO statistics
 *
 * If no stats have been recorded, this function returns false.
 *
 * If nowait is true, this function returns true if the lock could not be
 * acquired. Otherwise, return false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_io_flush_cb(nowait: bool) -> bool {
    let bktype_lock: *mut LWLock;
    let bktype_shstats: *mut PgStat_BktypeIO;

    if !have_iostats {
        return false;
    }

    bktype_lock = bktype_elem(&raw mut (*pgStatLocal.shmem).io.locks, MyBackendType);
    bktype_shstats = bktype_elem(&raw mut (*pgStatLocal.shmem).io.stats.stats, MyBackendType);

    if !nowait {
        LWLockAcquire(bktype_lock, LW_EXCLUSIVE);
    } else if !LWLockConditionalAcquire(bktype_lock, LW_EXCLUSIVE) {
        return true;
    }

    let mut io_object: c_int = 0;
    while io_object < IOOBJECT_NUM_TYPES {
        let mut io_context: c_int = 0;
        while io_context < IOCONTEXT_NUM_TYPES {
            let mut io_op: c_int = 0;
            while io_op < IOOP_NUM_TYPES {
                let (o, c, p) = (io_object as usize, io_context as usize, io_op as usize);
                let time: instr_time;

                (*bktype_shstats).counts[o][c][p] =
                    (*bktype_shstats).counts[o][c][p].wrapping_add(PendingIOStats.counts[o][c][p]);

                (*bktype_shstats).bytes[o][c][p] =
                    (*bktype_shstats).bytes[o][c][p].wrapping_add(PendingIOStats.bytes[o][c][p]);

                time = PendingIOStats.pending_times[o][c][p];

                (*bktype_shstats).times[o][c][p] =
                    (*bktype_shstats).times[o][c][p].wrapping_add(INSTR_TIME_GET_MICROSEC(time));
                io_op += 1;
            }
            io_context += 1;
        }
        io_object += 1;
    }

    Assert!(pgstat_bktype_io_stats_valid(bktype_shstats, MyBackendType));

    LWLockRelease(bktype_lock);

    memset(
        (&raw mut PendingIOStats).cast(),
        0,
        size_of::<PgStat_PendingIO>(),
    );

    have_iostats = false;

    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_io_context_name(io_context: IOContext) -> *const c_char {
    pg_func!(pgstat_get_io_context_name);
    match io_context {
        IOCONTEXT_BULKREAD => return c"bulkread".as_ptr(),
        IOCONTEXT_BULKWRITE => return c"bulkwrite".as_ptr(),
        IOCONTEXT_INIT => return c"init".as_ptr(),
        IOCONTEXT_NORMAL => return c"normal".as_ptr(),
        IOCONTEXT_VACUUM => return c"vacuum".as_ptr(),
        _ => {}
    }

    elog!(
        ERROR,
        "unrecognized IOContext value: %d",
        io_context as c_int
    );
    /* pg_unreachable(): elog(ERROR) does not return */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_io_object_name(io_object: IOObject) -> *const c_char {
    pg_func!(pgstat_get_io_object_name);
    match io_object {
        IOOBJECT_RELATION => return c"relation".as_ptr(),
        IOOBJECT_TEMP_RELATION => return c"temp relation".as_ptr(),
        IOOBJECT_WAL => return c"wal".as_ptr(),
        _ => {}
    }

    elog!(ERROR, "unrecognized IOObject value: %d", io_object as c_int);
    /* pg_unreachable(): elog(ERROR) does not return */
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_io_init_shmem_cb(stats: *mut c_void) {
    let stat_shmem: *mut PgStatShared_IO = stats as *mut PgStatShared_IO;

    let mut i: c_int = 0;
    while i < BACKEND_NUM_TYPES {
        LWLockInitialize(
            &raw mut (*stat_shmem).locks[i as usize],
            LWTRANCHE_PGSTATS_DATA as c_int,
        );
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_io_reset_all_cb(ts: TimestampTz) {
    let mut i: c_int = 0;
    while i < BACKEND_NUM_TYPES {
        let bktype_lock: *mut LWLock = &raw mut (*pgStatLocal.shmem).io.locks[i as usize];
        let bktype_shstats: *mut PgStat_BktypeIO =
            &raw mut (*pgStatLocal.shmem).io.stats.stats[i as usize];

        LWLockAcquire(bktype_lock, LW_EXCLUSIVE);

        /*
         * Use the lock in the first BackendType's PgStat_BktypeIO to protect
         * the reset timestamp as well.
         */
        if i == 0 {
            (*pgStatLocal.shmem).io.stats.stat_reset_timestamp = ts;
        }

        memset(bktype_shstats.cast(), 0, size_of::<PgStat_BktypeIO>());
        LWLockRelease(bktype_lock);
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_io_snapshot_cb() {
    let mut i: c_int = 0;
    while i < BACKEND_NUM_TYPES {
        let bktype_lock: *mut LWLock = &raw mut (*pgStatLocal.shmem).io.locks[i as usize];
        let bktype_shstats: *mut PgStat_BktypeIO =
            &raw mut (*pgStatLocal.shmem).io.stats.stats[i as usize];
        let bktype_snap: *mut PgStat_BktypeIO = &raw mut pgStatLocal.snapshot.io.stats[i as usize];

        LWLockAcquire(bktype_lock, LW_SHARED);

        /*
         * Use the lock in the first BackendType's PgStat_BktypeIO to protect
         * the reset timestamp as well.
         */
        if i == 0 {
            pgStatLocal.snapshot.io.stat_reset_timestamp =
                (*pgStatLocal.shmem).io.stats.stat_reset_timestamp;
        }

        /* using struct assignment due to better type safety */
        *bktype_snap = *bktype_shstats;
        LWLockRelease(bktype_lock);
        i += 1;
    }
}

/*
 * IO statistics are not collected for all BackendTypes.
 *
 * The following BackendTypes do not participate in the cumulative stats
 * subsystem or do not perform IO on which we currently track:
 * - Dead-end backend because it is not connected to shared memory and
 *   doesn't do any IO
 * - Syslogger because it is not connected to shared memory
 * - Archiver because most relevant archiving IO is delegated to a
 *   specialized command or module
 *
 * Function returns true if BackendType participates in the cumulative stats
 * subsystem for IO and false if it does not.
 *
 * When adding a new BackendType, also consider adding relevant restrictions to
 * pgstat_tracks_io_object() and pgstat_tracks_io_op().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_tracks_io_bktype(bktype: BackendType) -> bool {
    /*
     * List every type so that new backend types trigger a warning about
     * needing to adjust this switch.
     */
    match bktype {
        B_INVALID | B_DEAD_END_BACKEND | B_ARCHIVER | B_LOGGER => return false,

        B_AUTOVAC_LAUNCHER | B_AUTOVAC_WORKER | B_BACKEND | B_BG_WORKER | B_BG_WRITER
        | B_CHECKPOINTER | B_IO_WORKER | B_SLOTSYNC_WORKER | B_STANDALONE_BACKEND | B_STARTUP
        | B_WAL_RECEIVER | B_WAL_SENDER | B_WAL_SUMMARIZER | B_WAL_WRITER => {
            return true;
        }

        _ => {}
    }

    false
}

/*
 * Some BackendTypes do not perform IO on certain IOObjects or in certain
 * IOContexts. Some IOObjects are never operated on in some IOContexts. Check
 * that the given BackendType is expected to do IO in the given IOContext and
 * on the given IOObject and that the given IOObject is expected to be operated
 * on in the given IOContext.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_tracks_io_object(
    bktype: BackendType,
    io_object: IOObject,
    io_context: IOContext,
) -> bool {
    let no_temp_rel: bool;

    /*
     * Some BackendTypes should never track IO statistics.
     */
    if !pgstat_tracks_io_bktype(bktype) {
        return false;
    }

    /*
     * Currently, IO on IOOBJECT_WAL objects can only occur in the
     * IOCONTEXT_NORMAL and IOCONTEXT_INIT IOContexts.
     */
    if io_object == IOOBJECT_WAL && (io_context != IOCONTEXT_NORMAL && io_context != IOCONTEXT_INIT)
    {
        return false;
    }

    /*
     * Currently, IO on temporary relations can only occur in the
     * IOCONTEXT_NORMAL IOContext.
     */
    if io_context != IOCONTEXT_NORMAL && io_object == IOOBJECT_TEMP_RELATION {
        return false;
    }

    /*
     * In core Postgres, only regular backends and WAL Sender processes
     * executing queries will use local buffers and operate on temporary
     * relations. Parallel workers will not use local buffers (see
     * InitLocalBuffers()); however, extensions leveraging background workers
     * have no such limitation, so track IO on IOOBJECT_TEMP_RELATION for
     * BackendType B_BG_WORKER.
     */
    no_temp_rel = bktype == B_AUTOVAC_LAUNCHER
        || bktype == B_BG_WRITER
        || bktype == B_CHECKPOINTER
        || bktype == B_AUTOVAC_WORKER
        || bktype == B_STANDALONE_BACKEND
        || bktype == B_STARTUP
        || bktype == B_WAL_SUMMARIZER
        || bktype == B_WAL_WRITER
        || bktype == B_WAL_RECEIVER;

    if no_temp_rel && io_context == IOCONTEXT_NORMAL && io_object == IOOBJECT_TEMP_RELATION {
        return false;
    }

    /*
     * Some BackendTypes only perform IO under IOOBJECT_WAL, hence exclude all
     * rows for all the other objects for these.
     */
    if (bktype == B_WAL_SUMMARIZER || bktype == B_WAL_RECEIVER || bktype == B_WAL_WRITER)
        && io_object != IOOBJECT_WAL
    {
        return false;
    }

    /*
     * Some BackendTypes do not currently perform any IO in certain
     * IOContexts, and, while it may not be inherently incorrect for them to
     * do so, excluding those rows from the view makes the view easier to use.
     */
    if (bktype == B_CHECKPOINTER || bktype == B_BG_WRITER)
        && (io_context == IOCONTEXT_BULKREAD
            || io_context == IOCONTEXT_BULKWRITE
            || io_context == IOCONTEXT_VACUUM)
    {
        return false;
    }

    if bktype == B_AUTOVAC_LAUNCHER && io_context == IOCONTEXT_VACUUM {
        return false;
    }

    if (bktype == B_AUTOVAC_WORKER || bktype == B_AUTOVAC_LAUNCHER)
        && io_context == IOCONTEXT_BULKWRITE
    {
        return false;
    }

    true
}

/*
 * Some BackendTypes will never do certain IOOps and some IOOps should not
 * occur in certain IOContexts or on certain IOObjects. Check that the given
 * IOOp is valid for the given BackendType in the given IOContext and on the
 * given IOObject. Note that there are currently no cases of an IOOp being
 * invalid for a particular BackendType only within a certain IOContext and/or
 * only on a certain IOObject.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_tracks_io_op(
    bktype: BackendType,
    io_object: IOObject,
    io_context: IOContext,
    io_op: IOOp,
) -> bool {
    let strategy_io_context: bool;

    /* if (io_context, io_object) will never collect stats, we're done */
    if !pgstat_tracks_io_object(bktype, io_object, io_context) {
        return false;
    }

    /*
     * Some BackendTypes will not do certain IOOps.
     */
    if bktype == B_BG_WRITER && (io_op == IOOP_READ || io_op == IOOP_EVICT || io_op == IOOP_HIT) {
        return false;
    }

    if bktype == B_CHECKPOINTER
        && ((io_object != IOOBJECT_WAL && io_op == IOOP_READ)
            || (io_op == IOOP_EVICT || io_op == IOOP_HIT))
    {
        return false;
    }

    if (bktype == B_BG_WRITER || bktype == B_CHECKPOINTER) && io_op == IOOP_EXTEND {
        return false;
    }

    /*
     * Some BackendTypes do not perform reads with IOOBJECT_WAL.
     */
    if io_object == IOOBJECT_WAL
        && io_op == IOOP_READ
        && (bktype == B_WAL_RECEIVER
            || bktype == B_BG_WRITER
            || bktype == B_AUTOVAC_LAUNCHER
            || bktype == B_AUTOVAC_WORKER
            || bktype == B_WAL_WRITER)
    {
        return false;
    }

    /*
     * Temporary tables are not logged and thus do not require fsync'ing.
     * Writeback is not requested for temporary tables.
     */
    if io_object == IOOBJECT_TEMP_RELATION && (io_op == IOOP_FSYNC || io_op == IOOP_WRITEBACK) {
        return false;
    }

    /*
     * Some IOOps are not valid in certain IOContexts and some IOOps are only
     * valid in certain contexts.
     */
    if io_context == IOCONTEXT_BULKREAD && io_op == IOOP_EXTEND {
        return false;
    }

    strategy_io_context = io_context == IOCONTEXT_BULKREAD
        || io_context == IOCONTEXT_BULKWRITE
        || io_context == IOCONTEXT_VACUUM;

    /*
     * IOOP_REUSE is only relevant when a BufferAccessStrategy is in use.
     */
    if !strategy_io_context && io_op == IOOP_REUSE {
        return false;
    }

    /*
     * IOOBJECT_WAL IOObject will not do certain IOOps depending on IOContext.
     */
    if io_object == IOOBJECT_WAL
        && io_context == IOCONTEXT_INIT
        && !(io_op == IOOP_WRITE || io_op == IOOP_FSYNC)
    {
        return false;
    }

    if io_object == IOOBJECT_WAL
        && io_context == IOCONTEXT_NORMAL
        && !(io_op == IOOP_WRITE || io_op == IOOP_READ || io_op == IOOP_FSYNC)
    {
        return false;
    }

    /*
     * IOOP_FSYNC IOOps done by a backend using a BufferAccessStrategy are
     * counted in the IOCONTEXT_NORMAL IOContext. See comment in
     * register_dirty_segment() for more details.
     */
    if strategy_io_context && io_op == IOOP_FSYNC {
        return false;
    }

    true
}
