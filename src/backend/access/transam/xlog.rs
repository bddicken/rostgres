/*-------------------------------------------------------------------------
 *
 * xlog.c
 *		PostgreSQL write-ahead log manager
 *
 * The Write-Ahead Log (WAL) functionality is split into several source
 * files, in addition to this one:
 *
 * xloginsert.c - Functions for constructing WAL records
 * xlogrecovery.c - WAL recovery and standby code
 * xlogreader.c - Facility for reading WAL files and parsing WAL records
 * xlogutils.c - Helper functions for WAL redo routines
 *
 * This file contains functions for coordinating database startup and
 * checkpointing, and managing the write-ahead log buffers when the
 * system is running.
 *
 * StartupXLOG() is the main entry point of the startup process.  It
 * coordinates database startup, performing WAL recovery, and the
 * transition from WAL recovery into normal operations.
 *
 * XLogInsertRecord() inserts a WAL record into the WAL buffers.  Most
 * callers should not call this directly, but use the functions in
 * xloginsert.c to construct the WAL record.  XLogFlush() can be used
 * to force the WAL to disk.
 *
 * In addition to those, there are many other functions for interrogating
 * the current system state, and for starting/stopping backups.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/xlog.c
 *
 * Ported from xlog.c.
 *
 * Port notes.
 *
 * The file was ported in three parts (port/PROCESS.md, "A file in parts"):
 * the file-level definitions and the functions through XLogNeedsFlush;
 * XLogFileInitInternal through PerformRecoveryXLogAction; RecoveryInProgress
 * to the end.  The functions are in the C's order.
 *
 * The TRACE_POSTGRESQL_* probes, like every probe in a build without
 * dtrace, expand to "do {} while (0)"; each is kept as a comment, in place.
 *
 * The #ifdef WAL_DEBUG blocks are under the developer-only cfg of that name
 * (port/RULES.md, section 8).  The #ifdef USE_ASSERT_CHECKING block of
 * XLogWrite() is `if ASSERT_CHECKING`.  The #ifdefs of the option table
 * wal_sync_method_options are cfgs (HAVE_FSYNC_WRITETHROUGH from
 * port/darwin.h, O_SYNC and O_DSYNC from <fcntl.h>; see manual_cfgs.h), so
 * each platform gets the C's table.
 *
 * Shared memory (XLogCtl, the WAL insertion locks, the WAL buffer pages and
 * their xlblocks[] end pointers) is reached through raw pointers only; no
 * reference to any of it is made.  The spinlock twins are compiler
 * barriers, so the fields the C reads and writes between SpinLockAcquire()
 * and SpinLockRelease() are plain accesses, as in the C.
 *
 * WALInsertLockAcquire()'s `static int lockToTry`, GetXLogBuffer()'s
 * cachedPage and cachedPos, XLogBackgroundFlush()'s lastflush,
 * CheckpointFlagsString()'s buf and
 * register_persistent_abort_backup_handler()'s already_done are
 * function-local statics, as in the C.
 *
 * XLogFileClose()'s #if defined(USE_POSIX_FADVISE) &&
 * defined(POSIX_FADV_DONTNEED) is cfg(all(USE_POSIX_FADVISE,
 * POSIX_FADV_DONTNEED)) (manual_cfgs.h); RemoveXlogFile()'s #ifdef WIN32 is
 * cfg(windows); StartupXLOG()'s developer-only #ifdef XLOG_REPLAY_DELAY and
 * InitWalDebug()'s #ifdef WAL_DEBUG are cfgs of those names.
 * get_sync_bit()'s #ifdef O_SYNC and #ifdef O_DSYNC and issue_xlog_fsync()'s
 * #ifdef HAVE_FSYNC_WRITETHROUGH put their case labels under the cfgs of the
 * option table.
 *
 * Where the C registers a struct it left uninitialized on its stack
 * (xl_end_of_recovery, xl_restore_point, xl_parameter_change), the port
 * zeroes it first, so that the padding bytes and the bytes after
 * rp_name's terminator are deterministic (port/RULES.md, section 9).
 *
 * do_pg_backup_start()'s PG_ENSURE_ERROR_CLEANUP block is the closure of the
 * twin in storage/ipc.rs.  issue_xlog_fsync()'s errmsg(msg, ...) takes a
 * variable format and calls the C errmsg() (port/RULES.md, section 4).
 *
 * String literals that the C pastes together with XLOGDIR ("pg_wal") are
 * written out in full; the assertion below the pg_check_decl! lines checks
 * the constant.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    EINVAL, ENOENT, ERANGE, S_ISDIR, ceil, errno, fflush, memcpy, memset, strcmp, strlen, strncmp,
};
use pg_sys::*;

pg_check_decl!(XLogInsertRecord(_, _, _, _, _, _));
pg_check_decl!(WALReadFromBuffers(_, _, _, _));
pg_check_decl!(assign_max_wal_size(_, _));
pg_check_decl!(assign_checkpoint_completion_target(_, _));
pg_check_decl!(check_wal_segment_size(_, _, _));
pg_check_decl!(XLogCheckpointNeeded(_));
pg_check_decl!(XLogSetAsyncXactLSN(_));
pg_check_decl!(XLogSetReplicationSlotMinimumLSN(_));
pg_check_decl!(XLogGetReplicationSlotMinimumLSN());
pg_check_decl!(XLogFlush(_));
pg_check_decl!(XLogBackgroundFlush());
pg_check_decl!(XLogNeedsFlush(_));
pg_check_decl!(XLogFileInit(_, _));
pg_check_decl!(XLogFileOpen(_, _));
pg_check_decl!(CheckXLogRemoved(_, _));
pg_check_decl!(XLogGetLastRemovedSegno());
pg_check_decl!(XLogGetOldestSegno(_));
pg_check_decl!(RemoveNonParentXlogFiles(_, _));
pg_check_decl!(GetSystemIdentifier());
pg_check_decl!(GetMockAuthenticationNonce());
pg_check_decl!(DataChecksumsEnabled());
pg_check_decl!(GetDefaultCharSignedness());
pg_check_decl!(GetFakeLSNForUnloggedRel());
pg_check_decl!(check_wal_buffers(_, _, _));
pg_check_decl!(check_wal_consistency_checking(_, _, _));
pg_check_decl!(assign_wal_consistency_checking(_, _));
pg_check_decl!(InitializeWalConsistencyChecking());
pg_check_decl!(show_archive_command());
pg_check_decl!(show_in_hot_standby());
pg_check_decl!(show_effective_wal_level());
pg_check_decl!(LocalProcessControlFile(_));
pg_check_decl!(GetActiveWalLevelOnStandby());
#[cfg(WAL_DEBUG)]
pg_check_decl!(InitWalDebug());
pg_check_decl!(BootStrapXLOG(_));
pg_check_decl!(StartupXLOG());
pg_check_decl!(SwitchIntoArchiveRecovery(_, _));
pg_check_decl!(ReachedEndOfBackup(_, _));
pg_check_decl!(RecoveryInProgress());
pg_check_decl!(GetRecoveryState());
pg_check_decl!(XLogInsertAllowed());
pg_check_decl!(GetRedoRecPtr());
pg_check_decl!(GetFullPageWriteInfo(_, _));
pg_check_decl!(GetInsertRecPtr());
pg_check_decl!(GetFlushRecPtr(_));
pg_check_decl!(GetWALInsertionTimeLine());
pg_check_decl!(GetWALInsertionTimeLineIfSet());
pg_check_decl!(GetLastImportantRecPtr());
pg_check_decl!(GetLastSegSwitchData(_));
pg_check_decl!(ShutdownXLOG(_, _));
pg_check_decl!(CreateCheckPoint(_));
pg_check_decl!(CreateRestartPoint(_));
pg_check_decl!(GetWALAvailability(_));
pg_check_decl!(XLogPutNextOid(_));
pg_check_decl!(RequestXLogSwitch(_));
pg_check_decl!(XLogRestorePoint(_));
pg_check_decl!(XLogAssignLSN());
pg_check_decl!(UpdateFullPageWrites());
pg_check_decl!(xlog_redo(_));
pg_check_decl!(assign_wal_sync_method(_, _));
pg_check_decl!(issue_xlog_fsync(_, _, _));
pg_check_decl!(do_pg_backup_start(_, _, _, _, _));
pg_check_decl!(get_backup_status());
pg_check_decl!(do_pg_backup_stop(_, _));
pg_check_decl!(do_pg_abort_backup(_, _));
pg_check_decl!(register_persistent_abort_backup_handler());
pg_check_decl!(GetXLogInsertRecPtr());
pg_check_decl!(GetXLogInsertEndRecPtr());
pg_check_decl!(GetXLogWriteRecPtr());
pg_check_decl!(GetOldestRestartPoint(_, _));
pg_check_decl!(XLogShutdownWalRcv());
pg_check_decl!(SetInstallXLogFileSegmentActive());
pg_check_decl!(ResetInstallXLogFileSegmentActive());
pg_check_decl!(IsInstallXLogFileSegmentActive());
pg_check_decl!(SetWalWriterSleeping(_));

/* the XLOGDIR pasted into the formats of part 2 ("pg_wal/...") */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/* timeline ID to be used when bootstrapping */
/* #define BootstrapTimeLineID		1 */
const BootstrapTimeLineID: c_int = 1;

/* User-settable parameters */
#[unsafe(no_mangle)]
pub static mut max_wal_size_mb: c_int = 1024; /* 1 GB */
#[unsafe(no_mangle)]
pub static mut min_wal_size_mb: c_int = 80; /* 80 MB */
#[unsafe(no_mangle)]
pub static mut wal_keep_size_mb: c_int = 0;
#[unsafe(no_mangle)]
pub static mut XLOGbuffers: c_int = -1;
#[unsafe(no_mangle)]
pub static mut XLogArchiveTimeout: c_int = 0;
#[unsafe(no_mangle)]
pub static mut XLogArchiveMode: c_int = ARCHIVE_MODE_OFF as c_int;
#[unsafe(no_mangle)]
pub static mut XLogArchiveCommand: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut EnableHotStandby: bool = false;
#[unsafe(no_mangle)]
pub static mut fullPageWrites: bool = true;
#[unsafe(no_mangle)]
pub static mut wal_log_hints: bool = false;
#[unsafe(no_mangle)]
pub static mut wal_compression: c_int = WAL_COMPRESSION_NONE as c_int;
#[unsafe(no_mangle)]
pub static mut wal_consistency_checking_string: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut wal_consistency_checking: *mut bool = null_mut();
#[unsafe(no_mangle)]
pub static mut wal_init_zero: bool = true;
#[unsafe(no_mangle)]
pub static mut wal_recycle: bool = true;
#[unsafe(no_mangle)]
pub static mut log_checkpoints: bool = true;
#[unsafe(no_mangle)]
pub static mut wal_sync_method: c_int = DEFAULT_WAL_SYNC_METHOD;
#[unsafe(no_mangle)]
pub static mut wal_level: c_int = WAL_LEVEL_REPLICA as c_int;
#[unsafe(no_mangle)]
pub static mut CommitDelay: c_int = 0; /* precommit delay in microseconds */
#[unsafe(no_mangle)]
pub static mut CommitSiblings: c_int = 5; /* # concurrent xacts needed to sleep */
#[unsafe(no_mangle)]
pub static mut wal_retrieve_retry_interval: c_int = 5000;
#[unsafe(no_mangle)]
pub static mut max_slot_wal_keep_size_mb: c_int = -1;
#[unsafe(no_mangle)]
pub static mut wal_decode_buffer_size: c_int = 512 * 1024;
#[unsafe(no_mangle)]
pub static mut track_wal_io_timing: bool = false;

#[cfg(WAL_DEBUG)]
#[unsafe(no_mangle)]
pub static mut XLOG_DEBUG: bool = false;

#[unsafe(no_mangle)]
pub static mut wal_segment_size: c_int = DEFAULT_XLOG_SEG_SIZE;

/*
 * Number of WAL insertion locks to use. A higher value allows more insertions
 * to happen concurrently, but adds some CPU overhead to flushing the WAL,
 * which needs to iterate all the locks.
 */
/* #define NUM_XLOGINSERT_LOCKS  8 */
const NUM_XLOGINSERT_LOCKS: c_int = 8;

/*
 * Max distance from last checkpoint, before triggering a new xlog-based
 * checkpoint.
 */
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut CheckPointSegments: c_int = 0;

/* Estimated distance between checkpoints, in bytes */
static mut CheckPointDistanceEstimate: c_double = 0.0;
static mut PrevCheckPointDistance: c_double = 0.0;

/*
 * Track whether there were any deferred checks for custom resource managers
 * specified in wal_consistency_checking.
 */
static mut check_wal_consistency_checking_deferred: bool = false;

/*
 * GUC support
 */
/*
 * const struct config_enum_entry wal_sync_method_options[] and
 * archive_mode_options[]: a Rust static must be Sync, which
 * config_enum_entry (it holds a raw pointer) is not; every name points to a
 * string literal and nothing writes through it.  The wrapper is
 * transparent, so the exported tables have the layout of the C arrays.
 */
#[repr(transparent)]
pub struct ConfigEnumEntries<const N: usize>([config_enum_entry; N]);

unsafe impl<const N: usize> Sync for ConfigEnumEntries<N> {}

/* The number of entries the #ifdefs below give, the terminator included. */
const WAL_SYNC_METHOD_OPTIONS_LEN: usize = 1
    + cfg!(HAVE_FSYNC_WRITETHROUGH) as usize
    + 1
    + cfg!(O_SYNC) as usize
    + cfg!(O_DSYNC) as usize
    + 1;

/*
 * The C's initializer, with its #ifdefs: each entry under its cfg, in the
 * C's order, then {NULL, 0, false}.  Evaluated at compile time.
 */
const fn wal_sync_method_options_init() -> [config_enum_entry; WAL_SYNC_METHOD_OPTIONS_LEN] {
    let mut options = [config_enum_entry {
        name: null(),
        val: 0,
        hidden: false,
    }; WAL_SYNC_METHOD_OPTIONS_LEN];
    let mut n: usize = 0;

    options[n] = config_enum_entry {
        name: c"fsync".as_ptr(),
        val: WAL_SYNC_METHOD_FSYNC as c_int,
        hidden: false,
    };
    n += 1;
    #[cfg(HAVE_FSYNC_WRITETHROUGH)]
    {
        options[n] = config_enum_entry {
            name: c"fsync_writethrough".as_ptr(),
            val: WAL_SYNC_METHOD_FSYNC_WRITETHROUGH as c_int,
            hidden: false,
        };
        n += 1;
    }
    options[n] = config_enum_entry {
        name: c"fdatasync".as_ptr(),
        val: WAL_SYNC_METHOD_FDATASYNC as c_int,
        hidden: false,
    };
    n += 1;
    #[cfg(O_SYNC)]
    {
        options[n] = config_enum_entry {
            name: c"open_sync".as_ptr(),
            val: WAL_SYNC_METHOD_OPEN as c_int,
            hidden: false,
        };
        n += 1;
    }
    #[cfg(O_DSYNC)]
    {
        options[n] = config_enum_entry {
            name: c"open_datasync".as_ptr(),
            val: WAL_SYNC_METHOD_OPEN_DSYNC as c_int,
            hidden: false,
        };
        n += 1;
    }
    /* {NULL, 0, false} */
    assert!(n + 1 == WAL_SYNC_METHOD_OPTIONS_LEN);
    options
}

#[unsafe(no_mangle)]
pub static wal_sync_method_options: ConfigEnumEntries<WAL_SYNC_METHOD_OPTIONS_LEN> =
    ConfigEnumEntries(wal_sync_method_options_init());

/*
 * Although only "on", "off", and "always" are documented,
 * we accept all the likely variants of "on" and "off".
 */
#[unsafe(no_mangle)]
pub static archive_mode_options: ConfigEnumEntries<10> = ConfigEnumEntries([
    config_enum_entry {
        name: c"always".as_ptr(),
        val: ARCHIVE_MODE_ALWAYS as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"on".as_ptr(),
        val: ARCHIVE_MODE_ON as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"off".as_ptr(),
        val: ARCHIVE_MODE_OFF as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"true".as_ptr(),
        val: ARCHIVE_MODE_ON as c_int,
        hidden: true,
    },
    config_enum_entry {
        name: c"false".as_ptr(),
        val: ARCHIVE_MODE_OFF as c_int,
        hidden: true,
    },
    config_enum_entry {
        name: c"yes".as_ptr(),
        val: ARCHIVE_MODE_ON as c_int,
        hidden: true,
    },
    config_enum_entry {
        name: c"no".as_ptr(),
        val: ARCHIVE_MODE_OFF as c_int,
        hidden: true,
    },
    config_enum_entry {
        name: c"1".as_ptr(),
        val: ARCHIVE_MODE_ON as c_int,
        hidden: true,
    },
    config_enum_entry {
        name: c"0".as_ptr(),
        val: ARCHIVE_MODE_OFF as c_int,
        hidden: true,
    },
    config_enum_entry {
        name: null(),
        val: 0,
        hidden: false,
    },
]);

/*
 * Statistics for current checkpoint are collected in this global struct.
 * Because only the checkpointer or a stand-alone backend can perform
 * checkpoints, this will be unused in normal backends.
 */
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut CheckpointStats: CheckpointStatsData = unsafe { core::mem::zeroed() };

/*
 * During recovery, lastFullPageWrites keeps track of full_page_writes that
 * the replayed WAL records indicate. It's initialized with full_page_writes
 * that the recovery starting checkpoint record indicates, and then updated
 * each time XLOG_FPW_CHANGE record is replayed.
 */
static mut lastFullPageWrites: bool = false;

/*
 * Local copy of the state tracked by SharedRecoveryState in shared memory,
 * It is false if SharedRecoveryState is RECOVERY_STATE_DONE.  True actually
 * means "not known, need to check the shared state".
 */
static mut LocalRecoveryInProgress: bool = true;

/*
 * Local state for XLogInsertAllowed():
 *		1: unconditionally allowed to insert XLOG
 *		0: unconditionally not allowed to insert XLOG
 *		-1: must check RecoveryInProgress(); disallow until it is false
 * Most processes start with -1 and transition to 1 after seeing that recovery
 * is not in progress.  But we can also force the value for special cases.
 * The coding in XLogInsertAllowed() depends on the first two of these states
 * being numerically the same as bool true and false.
 */
static mut LocalXLogInsertAllowed: c_int = -1;

/*
 * ProcLastRecPtr points to the start of the last XLOG record inserted by the
 * current backend.  It is updated for all inserts.  XactLastRecEnd points to
 * end+1 of the last record, and is reset when we end a top-level transaction,
 * or start a new one; so it can be used to tell if the current transaction has
 * created any XLOG records.
 *
 * While in parallel mode, this may not be fully up to date.  When committing,
 * a transaction can assume this covers all xlog records written either by the
 * user backend or by any parallel worker which was present at any point during
 * the transaction.  But when aborting, or when still in parallel mode, other
 * parallel backends may have written WAL records at later LSNs than the value
 * stored here.  The parallel leader advances its own copy, when necessary,
 * in WaitForParallelWorkersToFinish.
 */
#[unsafe(no_mangle)]
pub static mut ProcLastRecPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
#[unsafe(no_mangle)]
pub static mut XactLastRecEnd: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
#[unsafe(no_mangle)]
pub static mut XactLastCommitEnd: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

/* Each exported variable has the type its header declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [&raw mut pg_sys::max_wal_size_mb, &raw mut max_wal_size_mb];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::min_wal_size_mb, &raw mut min_wal_size_mb];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::wal_keep_size_mb, &raw mut wal_keep_size_mb];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::XLOGbuffers, &raw mut XLOGbuffers];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::XLogArchiveTimeout,
            &raw mut XLogArchiveTimeout,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::XLogArchiveMode, &raw mut XLogArchiveMode];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::XLogArchiveCommand,
            &raw mut XLogArchiveCommand,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::EnableHotStandby, &raw mut EnableHotStandby];
        let _: [*mut bool; 2] = [&raw mut pg_sys::fullPageWrites, &raw mut fullPageWrites];
        let _: [*mut bool; 2] = [&raw mut pg_sys::wal_log_hints, &raw mut wal_log_hints];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::wal_compression, &raw mut wal_compression];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::wal_consistency_checking_string,
            &raw mut wal_consistency_checking_string,
        ];
        let _: [*mut *mut bool; 2] = [
            &raw mut pg_sys::wal_consistency_checking,
            &raw mut wal_consistency_checking,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::wal_init_zero, &raw mut wal_init_zero];
        let _: [*mut bool; 2] = [&raw mut pg_sys::wal_recycle, &raw mut wal_recycle];
        let _: [*mut bool; 2] = [&raw mut pg_sys::log_checkpoints, &raw mut log_checkpoints];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::wal_sync_method, &raw mut wal_sync_method];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::wal_level, &raw mut wal_level];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::CommitDelay, &raw mut CommitDelay];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::CommitSiblings, &raw mut CommitSiblings];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::wal_retrieve_retry_interval,
            &raw mut wal_retrieve_retry_interval,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_slot_wal_keep_size_mb,
            &raw mut max_slot_wal_keep_size_mb,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::wal_decode_buffer_size,
            &raw mut wal_decode_buffer_size,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::track_wal_io_timing,
            &raw mut track_wal_io_timing,
        ];
        #[cfg(WAL_DEBUG)]
        let _: [*mut bool; 2] = [&raw mut pg_sys::XLOG_DEBUG, &raw mut XLOG_DEBUG];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::wal_segment_size, &raw mut wal_segment_size];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::CheckPointSegments,
            &raw mut CheckPointSegments,
        ];
        let _: *const [config_enum_entry; 0] = &raw const pg_sys::wal_sync_method_options;
        let _: *const config_enum_entry = &raw const wal_sync_method_options.0[0];
        let _: *const [config_enum_entry; 0] = &raw const pg_sys::archive_mode_options;
        let _: *const config_enum_entry = &raw const archive_mode_options.0[0];
        let _: [*mut CheckpointStatsData; 2] =
            [&raw mut pg_sys::CheckpointStats, &raw mut CheckpointStats];
        let _: [*mut XLogRecPtr; 2] = [&raw mut pg_sys::ProcLastRecPtr, &raw mut ProcLastRecPtr];
        let _: [*mut XLogRecPtr; 2] = [&raw mut pg_sys::XactLastRecEnd, &raw mut XactLastRecEnd];
        let _: [*mut XLogRecPtr; 2] = [
            &raw mut pg_sys::XactLastCommitEnd,
            &raw mut XactLastCommitEnd,
        ];
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::XLOGShmemCallbacks,
            &raw const XLOGShmemCallbacks,
        ];
    }
};

/*
 * RedoRecPtr is this backend's local copy of the REDO record pointer
 * (which is almost but not quite the same as a pointer to the most recent
 * CHECKPOINT record).  We update this from the shared-memory copy,
 * XLogCtl->Insert.RedoRecPtr, whenever we can safely do so (ie, when we
 * hold an insertion lock).  See XLogInsertRecord for details.  We are also
 * allowed to update from XLogCtl->RedoRecPtr if we hold the info_lck;
 * see GetRedoRecPtr.
 *
 * NB: Code that uses this variable must be prepared not only for the
 * possibility that it may be arbitrarily out of date, but also for the
 * possibility that it might be set to InvalidXLogRecPtr. We used to
 * initialize it as a side effect of the first call to RecoveryInProgress(),
 * which meant that most code that might use it could assume that it had a
 * real if perhaps stale value. That's no longer the case.
 */
static mut RedoRecPtr: XLogRecPtr = 0;

/*
 * doPageWrites is this backend's local copy of (fullPageWrites ||
 * runningBackups > 0).  It is used together with RedoRecPtr to decide whether
 * a full-page image of a page need to be taken.
 *
 * NB: Initially this is false, and there's no guarantee that it will be
 * initialized to any other value before it is first used. Any code that
 * makes use of it must recheck the value after obtaining a WALInsertLock,
 * and respond appropriately if it turns out that the previous value wasn't
 * accurate.
 */
static mut doPageWrites: bool = false;

/*----------
 * Shared-memory data structures for XLOG control
 *
 * LogwrtRqst indicates a byte position that we need to write and/or fsync
 * the log up to (all records before that point must be written or fsynced).
 * The positions already written/fsynced are maintained in logWriteResult
 * and logFlushResult using atomic access.
 * In addition to the shared variable, each backend has a private copy of
 * both in LogwrtResult, which is updated when convenient.
 *
 * The request bookkeeping is simpler: there is a shared XLogCtl->LogwrtRqst
 * (protected by info_lck), but we don't need to cache any copies of it.
 *
 * info_lck is only held long enough to read/update the protected variables,
 * so it's a plain spinlock.  The other locks are held longer (potentially
 * over I/O operations), so we use LWLocks for them.  These locks are:
 *
 * WALBufMappingLock: must be held to replace a page in the WAL buffer cache.
 * It is only held while initializing and changing the mapping.  If the
 * contents of the buffer being replaced haven't been written yet, the mapping
 * lock is released while the write is done, and reacquired afterwards.
 *
 * WALWriteLock: must be held to write WAL buffers to disk (XLogWrite or
 * XLogFlush).
 *
 * ControlFileLock: must be held to read/update control file or create
 * new log file.
 *
 *----------
 */

#[repr(C)]
#[derive(Copy, Clone)]
struct XLogwrtRqst {
    Write: XLogRecPtr, /* last byte + 1 to write out */
    Flush: XLogRecPtr, /* last byte + 1 to flush */
}

#[repr(C)]
#[derive(Copy, Clone)]
struct XLogwrtResult {
    Write: XLogRecPtr, /* last byte + 1 written out */
    Flush: XLogRecPtr, /* last byte + 1 flushed */
}

/*
 * Inserting to WAL is protected by a small fixed number of WAL insertion
 * locks. To insert to the WAL, you must hold one of the locks - it doesn't
 * matter which one. To lock out other concurrent insertions, you must hold
 * of them. Each WAL insertion lock consists of a lightweight lock, plus an
 * indicator of how far the insertion has progressed (insertingAt).
 *
 * The insertingAt values are read when a process wants to flush WAL from
 * the in-memory buffers to disk, to check that all the insertions to the
 * region the process is about to write out have finished. You could simply
 * wait for all currently in-progress insertions to finish, but the
 * insertingAt indicator allows you to ignore insertions to later in the WAL,
 * so that you only wait for the insertions that are modifying the buffers
 * you're about to write out.
 *
 * This isn't just an optimization. If all the WAL buffers are dirty, an
 * inserter that's holding a WAL insert lock might need to evict an old WAL
 * buffer, which requires flushing the WAL. If it's possible for an inserter
 * to block on another inserter unnecessarily, deadlock can arise when two
 * inserters holding a WAL insert lock wait for each other to finish their
 * insertion.
 *
 * Small WAL records that don't cross a page boundary never update the value,
 * the WAL record is just copied to the page and the lock is released. But
 * to avoid the deadlock-scenario explained above, the indicator is always
 * updated before sleeping while holding an insertion lock.
 *
 * lastImportantAt contains the LSN of the last important WAL record inserted
 * using a given lock. This value is used to detect if there has been
 * important WAL activity since the last time some action, like a checkpoint,
 * was performed - allowing to not repeat the action if not. The LSN is
 * updated for all insertions, unless the XLOG_MARK_UNIMPORTANT flag was
 * set. lastImportantAt is never cleared, only overwritten by the LSN of newer
 * records.  Tracking the WAL activity directly in WALInsertLock has the
 * advantage of not needing any additional locks to update the value.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct WALInsertLock {
    lock: LWLock,
    insertingAt: pg_atomic_uint64,
    lastImportantAt: XLogRecPtr,
}

/*
 * All the WAL insertion locks are allocated as an array in shared memory. We
 * force the array stride to be a power of 2, which saves a few cycles in
 * indexing, but more importantly also ensures that individual slots don't
 * cross cache line boundaries. (Of course, we have to also ensure that the
 * array start address is suitably aligned.)
 */
#[repr(C)]
#[derive(Copy, Clone)]
union WALInsertLockPadded {
    l: WALInsertLock,
    pad: [c_char; PG_CACHE_LINE_SIZE as usize],
}

/*
 * Session status of running backup, used for sanity checks in SQL-callable
 * functions to start and stop backups.
 */
static mut sessionBackupState: SessionBackupState = SESSION_BACKUP_NONE;

/*
 * Shared state data for WAL insertion.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct XLogCtlInsert {
    insertpos_lck: slock_t, /* protects CurrBytePos and PrevBytePos */

    /*
     * CurrBytePos is the end of reserved WAL. The next record will be
     * inserted at that position. PrevBytePos is the start position of the
     * previously inserted (or rather, reserved) record - it is copied to the
     * prev-link of the next record. These are stored as "usable byte
     * positions" rather than XLogRecPtrs (see XLogBytePosToRecPtr()).
     */
    CurrBytePos: uint64,
    PrevBytePos: uint64,

    /*
     * Make sure the above heavily-contended spinlock and byte positions are
     * on their own cache line. In particular, the RedoRecPtr and full page
     * write variables below should be on a different cache line. They are
     * read on every WAL insertion, but updated rarely, and we don't want
     * those reads to steal the cache line containing Curr/PrevBytePos.
     */
    pad: [c_char; PG_CACHE_LINE_SIZE as usize],

    /*
     * fullPageWrites is the authoritative value used by all backends to
     * determine whether to write full-page image to WAL. This shared value,
     * instead of the process-local fullPageWrites, is required because, when
     * full_page_writes is changed by SIGHUP, we must WAL-log it before it
     * actually affects WAL-logging by backends.  Checkpointer sets at startup
     * or after SIGHUP.
     *
     * To read these fields, you must hold an insertion lock. To modify them,
     * you must hold ALL the locks.
     */
    RedoRecPtr: XLogRecPtr, /* current redo point for insertions */
    fullPageWrites: bool,

    /*
     * runningBackups is a counter indicating the number of backups currently
     * in progress. lastBackupStart is the latest checkpoint redo location
     * used as a starting point for an online backup.
     */
    runningBackups: c_int,
    lastBackupStart: XLogRecPtr,

    /*
     * WAL insertion locks.
     */
    WALInsertLocks: *mut WALInsertLockPadded,
}

/*
 * Total shared-memory state for XLOG.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct XLogCtlData {
    Insert: XLogCtlInsert,

    /* Protected by info_lck: */
    LogwrtRqst: XLogwrtRqst,
    RedoRecPtr: XLogRecPtr,   /* a recent copy of Insert->RedoRecPtr */
    asyncXactLSN: XLogRecPtr, /* LSN of newest async commit/abort */
    replicationSlotMinLSN: XLogRecPtr, /* oldest LSN needed by any slot */

    lastRemovedSegNo: XLogSegNo, /* latest removed/recycled XLOG segment */

    /* Fake LSN counter, for unlogged relations. */
    unloggedLSN: pg_atomic_uint64,

    /* Time and LSN of last xlog segment switch. Protected by WALWriteLock. */
    lastSegSwitchTime: pg_time_t,
    lastSegSwitchLSN: XLogRecPtr,

    /* These are accessed using atomics -- info_lck not needed */
    logInsertResult: pg_atomic_uint64, /* last byte + 1 inserted to buffers */
    logWriteResult: pg_atomic_uint64,  /* last byte + 1 written out */
    logFlushResult: pg_atomic_uint64,  /* last byte + 1 flushed */

    /*
     * Latest initialized page in the cache (last byte position + 1).
     *
     * To change the identity of a buffer (and InitializedUpTo), you need to
     * hold WALBufMappingLock.  To change the identity of a buffer that's
     * still dirty, the old page needs to be written out first, and for that
     * you need WALWriteLock, and you need to ensure that there are no
     * in-progress insertions to the page by calling
     * WaitXLogInsertionsToFinish().
     */
    InitializedUpTo: XLogRecPtr,

    /*
     * These values do not change after startup, although the pointed-to pages
     * and xlblocks values certainly do.  xlblocks values are protected by
     * WALBufMappingLock.
     */
    pages: *mut c_char,              /* buffers for unwritten XLOG pages */
    xlblocks: *mut pg_atomic_uint64, /* 1st byte ptr-s + XLOG_BLCKSZ */
    XLogCacheBlck: c_int,            /* highest allocated xlog buffer index */

    /*
     * InsertTimeLineID is the timeline into which new WAL is being inserted
     * and flushed. It is zero during recovery, and does not change once set.
     *
     * If we create a new timeline when the system was started up,
     * PrevTimeLineID is the old timeline's ID that we forked off from.
     * Otherwise it's equal to InsertTimeLineID.
     *
     * We set these fields while holding info_lck. Most that reads these
     * values knows that recovery is no longer in progress and so can safely
     * read the value without a lock, but code that could be run either during
     * or after recovery can take info_lck while reading these values.
     */
    InsertTimeLineID: TimeLineID,
    PrevTimeLineID: TimeLineID,

    /*
     * SharedRecoveryState indicates if we're still in crash or archive
     * recovery.  Protected by info_lck.
     */
    SharedRecoveryState: RecoveryState,

    /*
     * InstallXLogFileSegmentActive indicates whether the checkpointer should
     * arrange for future segments by recycling and/or PreallocXlogFiles().
     * Protected by ControlFileLock.  Only the startup process changes it.  If
     * true, anyone can use InstallXLogFileSegment().  If false, the startup
     * process owns the exclusive right to install segments, by reading from
     * the archive and possibly replacing existing files.
     */
    InstallXLogFileSegmentActive: bool,

    /*
     * WalWriterSleeping indicates whether the WAL writer is currently in
     * low-power mode (and hence should be nudged if an async commit occurs).
     * Protected by info_lck.
     */
    WalWriterSleeping: bool,

    /*
     * During recovery, we keep a copy of the latest checkpoint record here.
     * lastCheckPointRecPtr points to start of checkpoint record and
     * lastCheckPointEndPtr points to end+1 of checkpoint record.  Used by the
     * checkpointer when it wants to create a restartpoint.
     *
     * Protected by info_lck.
     */
    lastCheckPointRecPtr: XLogRecPtr,
    lastCheckPointEndPtr: XLogRecPtr,
    lastCheckPoint: CheckPoint,

    /*
     * lastFpwDisableRecPtr points to the start of the last replayed
     * XLOG_FPW_CHANGE record that instructs full_page_writes is disabled.
     */
    lastFpwDisableRecPtr: XLogRecPtr,

    info_lck: slock_t, /* locks shared variables shown above */
}

/*
 * The layouts of the five structs, as a C program compiled against 19.0's
 * headers gives them (arm64 macOS; the same on every 64-bit platform, where
 * only slock_t's size differs, and info_lck is the last field).
 */
const _: () = {
    use core::mem::{align_of, size_of};
    assert!(size_of::<XLogwrtRqst>() == 16);
    assert!(offset_of!(XLogwrtRqst, Write) == 0);
    assert!(offset_of!(XLogwrtRqst, Flush) == 8);
    assert!(size_of::<XLogwrtResult>() == 16);
    assert!(offset_of!(XLogwrtResult, Write) == 0);
    assert!(offset_of!(XLogwrtResult, Flush) == 8);
    /* (under LOCK_DEBUG, LWLock is larger: these three hold without it) */
    #[cfg(not(LOCK_DEBUG))]
    assert!(size_of::<WALInsertLock>() == 32);
    assert!(align_of::<WALInsertLock>() == 8);
    assert!(offset_of!(WALInsertLock, lock) == 0);
    #[cfg(not(LOCK_DEBUG))]
    assert!(offset_of!(WALInsertLock, insertingAt) == 16);
    #[cfg(not(LOCK_DEBUG))]
    assert!(offset_of!(WALInsertLock, lastImportantAt) == 24);
    assert!(size_of::<WALInsertLockPadded>() == 128);
    assert!(align_of::<WALInsertLockPadded>() == 8);
    assert!(size_of::<XLogCtlInsert>() == 184);
    assert!(offset_of!(XLogCtlInsert, insertpos_lck) == 0);
    assert!(offset_of!(XLogCtlInsert, CurrBytePos) == 8);
    assert!(offset_of!(XLogCtlInsert, PrevBytePos) == 16);
    assert!(offset_of!(XLogCtlInsert, pad) == 24);
    assert!(offset_of!(XLogCtlInsert, RedoRecPtr) == 152);
    assert!(offset_of!(XLogCtlInsert, fullPageWrites) == 160);
    assert!(offset_of!(XLogCtlInsert, runningBackups) == 164);
    assert!(offset_of!(XLogCtlInsert, lastBackupStart) == 168);
    assert!(offset_of!(XLogCtlInsert, WALInsertLocks) == 176);
    assert!(size_of::<XLogCtlData>() == 456);
    assert!(align_of::<XLogCtlData>() == 8);
    assert!(offset_of!(XLogCtlData, Insert) == 0);
    assert!(offset_of!(XLogCtlData, LogwrtRqst) == 184);
    assert!(offset_of!(XLogCtlData, RedoRecPtr) == 200);
    assert!(offset_of!(XLogCtlData, asyncXactLSN) == 208);
    assert!(offset_of!(XLogCtlData, replicationSlotMinLSN) == 216);
    assert!(offset_of!(XLogCtlData, lastRemovedSegNo) == 224);
    assert!(offset_of!(XLogCtlData, unloggedLSN) == 232);
    assert!(offset_of!(XLogCtlData, lastSegSwitchTime) == 240);
    assert!(offset_of!(XLogCtlData, lastSegSwitchLSN) == 248);
    assert!(offset_of!(XLogCtlData, logInsertResult) == 256);
    assert!(offset_of!(XLogCtlData, logWriteResult) == 264);
    assert!(offset_of!(XLogCtlData, logFlushResult) == 272);
    assert!(offset_of!(XLogCtlData, InitializedUpTo) == 280);
    assert!(offset_of!(XLogCtlData, pages) == 288);
    assert!(offset_of!(XLogCtlData, xlblocks) == 296);
    assert!(offset_of!(XLogCtlData, XLogCacheBlck) == 304);
    assert!(offset_of!(XLogCtlData, InsertTimeLineID) == 308);
    assert!(offset_of!(XLogCtlData, PrevTimeLineID) == 312);
    assert!(offset_of!(XLogCtlData, SharedRecoveryState) == 316);
    assert!(offset_of!(XLogCtlData, InstallXLogFileSegmentActive) == 320);
    assert!(offset_of!(XLogCtlData, WalWriterSleeping) == 321);
    assert!(offset_of!(XLogCtlData, lastCheckPointRecPtr) == 328);
    assert!(offset_of!(XLogCtlData, lastCheckPointEndPtr) == 336);
    assert!(offset_of!(XLogCtlData, lastCheckPoint) == 344);
    assert!(offset_of!(XLogCtlData, lastFpwDisableRecPtr) == 440);
    assert!(offset_of!(XLogCtlData, info_lck) == 448);
};

/*
 * Classification of XLogInsertRecord operations.
 */
/*
 * typedef enum { WALINSERT_NORMAL, WALINSERT_SPECIAL_SWITCH,
 * WALINSERT_SPECIAL_CHECKPOINT } WalInsertClass;
 */
type WalInsertClass = c_uint;
const WALINSERT_NORMAL: WalInsertClass = 0;
const WALINSERT_SPECIAL_SWITCH: WalInsertClass = 1;
const WALINSERT_SPECIAL_CHECKPOINT: WalInsertClass = 2;

static mut XLogCtl: *mut XLogCtlData = null_mut();

/* a private copy of XLogCtl->Insert.WALInsertLocks, for convenience */
static mut WALInsertLocks: *mut WALInsertLockPadded = null_mut();

/*
 * We maintain an image of pg_control in shared memory.
 */
static mut LocalControlFile: *mut ControlFileData = null_mut();
static mut ControlFile: *mut ControlFileData = null_mut();

/*
 * static void XLOGShmemRequest(void *arg);
 * static void XLOGShmemInit(void *arg);
 * static void XLOGShmemAttach(void *arg);
 */

#[unsafe(no_mangle)]
pub static XLOGShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(XLOGShmemRequest),
    init_fn: Some(XLOGShmemInit),
    attach_fn: Some(XLOGShmemAttach),
    opaque_arg: null_mut(),
};

/*
 * Calculate the amount of space left on the page after 'endptr'. Beware
 * multiple evaluation!
 */
/*
 * #define INSERT_FREESPACE(endptr)	\
 *	(((endptr) % XLOG_BLCKSZ == 0) ? 0 : (XLOG_BLCKSZ - (endptr) % XLOG_BLCKSZ))
 *
 * Every use passes an XLogRecPtr: the int XLOG_BLCKSZ is converted to
 * uint64, and so is the 0 of the other branch; the result is a uint64.
 */
#[inline(always)]
fn INSERT_FREESPACE(endptr: XLogRecPtr) -> uint64 {
    /* (endptr) % XLOG_BLCKSZ == 0 */
    if endptr.is_multiple_of(XLOG_BLCKSZ as uint64) {
        0
    } else {
        (XLOG_BLCKSZ as uint64) - endptr % (XLOG_BLCKSZ as uint64)
    }
}

/* Macro to advance to next buffer index. */
/*
 * #define NextBufIdx(idx)		\
 *		(((idx) == XLogCtl->XLogCacheBlck) ? 0 : ((idx) + 1))
 *
 * idx is an int buffer index below XLogCacheBlck + 1, so idx + 1 cannot
 * overflow.
 */
#[inline(always)]
unsafe fn NextBufIdx(idx: c_int) -> c_int {
    if idx == (*XLogCtl).XLogCacheBlck {
        0
    } else {
        idx + 1
    }
}

/*
 * XLogRecPtrToBufIdx returns the index of the WAL buffer that holds, or
 * would hold if it was in cache, the page containing 'recptr'.
 */
/*
 * #define XLogRecPtrToBufIdx(recptr)	\
 *	(((recptr) / XLOG_BLCKSZ) % (XLogCtl->XLogCacheBlck + 1))
 *
 * recptr is an XLogRecPtr: the division is in uint64, and the int
 * XLogCacheBlck + 1 (at most the number of WAL buffers) is converted to
 * uint64 for the remainder.  The result is a uint64; the callers convert
 * it to int, as the C's assignments do.
 */
#[inline(always)]
unsafe fn XLogRecPtrToBufIdx(recptr: XLogRecPtr) -> uint64 {
    (recptr / (XLOG_BLCKSZ as uint64)) % (((*XLogCtl).XLogCacheBlck + 1) as uint64)
}

/*
 * These are the number of bytes in a WAL page usable for WAL data.
 */
/*
 * #define UsableBytesInPage (XLOG_BLCKSZ - SizeOfXLogShortPHD)
 *
 * int minus uintptr_t: a uintptr_t (8168).
 */
const UsableBytesInPage: usize = XLOG_BLCKSZ as usize - SizeOfXLogShortPHD;

/*
 * Convert values of GUCs measured in megabytes to equiv. segment count.
 * Rounds down.
 */
/* #define ConvertToXSegs(x, segsize)	XLogMBVarToSegs((x), (segsize)) */
#[inline(always)]
fn ConvertToXSegs(x: c_int, segsize: c_int) -> c_int {
    XLogMBVarToSegs(x, segsize)
}

/* The number of bytes in a WAL segment usable for WAL data. */
static mut UsableBytesInSegment: c_int = 0;

/*
 * Private, possibly out-of-date copy of shared LogwrtResult.
 * See discussion above.
 */
static mut LogwrtResult: XLogwrtResult = XLogwrtResult { Write: 0, Flush: 0 };

/*
 * True if this process has published primary-flush progress that has not yet
 * been reported to primary-flush waiters.
 */
static mut primaryFlushWakeupPending: bool = false;

/*
 * Update local copy of shared XLogCtl->log{Write,Flush}Result
 *
 * It's critical that Flush always trails Write, so the order of the reads is
 * important, as is the barrier.  See also XLogWrite.
 */
/*
 * #define RefreshXLogWriteResult(_target) \
 *	do { \
 *		_target.Flush = pg_atomic_read_u64(&XLogCtl->logFlushResult); \
 *		pg_read_barrier(); \
 *		_target.Write = pg_atomic_read_u64(&XLogCtl->logWriteResult); \
 *	} while (0)
 *
 * The macro assigns to the struct it names, which the function takes as a
 * pointer; every use names LogwrtResult.
 */
#[inline(always)]
unsafe fn RefreshXLogWriteResult(_target: *mut XLogwrtResult) {
    (*_target).Flush = pg_atomic_read_u64(&raw mut (*XLogCtl).logFlushResult);
    pg_read_barrier();
    (*_target).Write = pg_atomic_read_u64(&raw mut (*XLogCtl).logWriteResult);
}

/*
 * Process a primary-flush wakeup requested by XLogWrite().  The caller must
 * not hold WALWriteLock or any WAL insertion lock.
 */
unsafe fn PrimaryFlushWakeupProcessRequests() {
    if unlikely(primaryFlushWakeupPending) {
        /* Clear the process-local request before satisfying it. */
        primaryFlushWakeupPending = false;

        /* XLogWrite() published this frontier before setting the request. */
        WaitLSNWakeup(WAIT_LSN_TYPE_PRIMARY_FLUSH, LogwrtResult.Flush);
    }
}

/*
 * openLogFile is -1 or a kernel FD for an open log file segment.
 * openLogSegNo identifies the segment, and openLogTLI the corresponding TLI.
 * These variables are only used to write the XLOG, and so will normally refer
 * to the active segment.
 *
 * Note: call Reserve/ReleaseExternalFD to track consumption of this FD.
 */
static mut openLogFile: c_int = -1;
static mut openLogSegNo: XLogSegNo = 0;
static mut openLogTLI: TimeLineID = 0;

/*
 * Local copies of equivalent fields in the control file.  When running
 * crash recovery, LocalMinRecoveryPoint is set to InvalidXLogRecPtr as we
 * expect to replay all the WAL available, and updateMinRecoveryPoint is
 * switched to false to prevent any updates while replaying records.
 * Those values are kept consistent as long as crash recovery runs.
 */
static mut LocalMinRecoveryPoint: XLogRecPtr = 0;
static mut updateMinRecoveryPoint: bool = true;

/* For WALInsertLockAcquire/Release functions */
static mut MyLockNo: c_int = 0;
static mut holdingAllLocks: bool = false;

#[cfg(WAL_DEBUG)]
static mut walDebugCxt: MemoryContext = null_mut();

/*
 * static void CleanupAfterArchiveRecovery(TimeLineID EndOfLogTLI,
 *										XLogRecPtr EndOfLog,
 *										TimeLineID newTLI);
 * static void CheckRequiredParameterValues(void);
 * static void XLogReportParameters(void);
 * static int	LocalSetXLogInsertAllowed(void);
 * static void CreateEndOfRecoveryRecord(void);
 * static XLogRecPtr CreateOverwriteContrecordRecord(XLogRecPtr aborted_lsn,
 *												  XLogRecPtr pagePtr,
 *												  TimeLineID newTLI);
 * static void CheckPointGuts(XLogRecPtr checkPointRedo, int flags);
 * static void KeepLogSeg(XLogRecPtr recptr, XLogSegNo *logSegNo);
 *
 * static void AdvanceXLInsertBuffer(XLogRecPtr upto, TimeLineID tli,
 *								  bool opportunistic);
 * static void XLogWrite(XLogwrtRqst WriteRqst, TimeLineID tli, bool flexible);
 * static bool InstallXLogFileSegment(XLogSegNo *segno, char *tmppath,
 *								   bool find_free, XLogSegNo max_segno,
 *								   TimeLineID tli);
 * static void XLogFileClose(void);
 * static void PreallocXlogFiles(XLogRecPtr endptr, TimeLineID tli);
 * static void RemoveTempXlogFiles(void);
 * static void RemoveOldXlogFiles(XLogSegNo segno, XLogRecPtr lastredoptr,
 *							   XLogRecPtr endptr, TimeLineID insertTLI);
 * static void RemoveXlogFile(const struct dirent *segment_de,
 *						   XLogSegNo recycleSegNo, XLogSegNo *endlogSegNo,
 *						   TimeLineID insertTLI);
 * static void UpdateLastRemovedPtr(char *filename);
 * static void ValidateXLOGDirectoryStructure(void);
 * static void CleanupBackupHistory(void);
 * static void UpdateMinRecoveryPoint(XLogRecPtr lsn, bool force);
 * static bool PerformRecoveryXLogAction(void);
 * static void InitControlFile(uint64 sysidentifier, uint32 data_checksum_version);
 * static void WriteControlFile(void);
 * static void ReadControlFile(void);
 * static void UpdateControlFile(void);
 * static char *str_time(pg_time_t tnow, char *buf, size_t bufsize);
 *
 * static int	get_sync_bit(int method);
 *
 * static void CopyXLogRecordToWAL(int write_len, bool isLogSwitch,
 *								XLogRecData *rdata,
 *								XLogRecPtr StartPos, XLogRecPtr EndPos,
 *								TimeLineID tli);
 * static void ReserveXLogInsertLocation(int size, XLogRecPtr *StartPos,
 *									  XLogRecPtr *EndPos, XLogRecPtr *PrevPtr);
 * static bool ReserveXLogSwitch(XLogRecPtr *StartPos, XLogRecPtr *EndPos,
 *							  XLogRecPtr *PrevPtr);
 * static XLogRecPtr WaitXLogInsertionsToFinish(XLogRecPtr upto);
 * static char *GetXLogBuffer(XLogRecPtr ptr, TimeLineID tli);
 * static XLogRecPtr XLogBytePosToRecPtr(uint64 bytepos);
 * static XLogRecPtr XLogBytePosToEndRecPtr(uint64 bytepos);
 * static uint64 XLogRecPtrToBytePos(XLogRecPtr ptr);
 *
 * static void WALInsertLockAcquire(void);
 * static void WALInsertLockAcquireExclusive(void);
 * static void WALInsertLockRelease(void);
 * static void WALInsertLockUpdateInsertingAt(XLogRecPtr insertingAt);
 */

/*
 * Insert an XLOG record represented by an already-constructed chain of data
 * chunks.  This is a low-level routine; to construct the WAL record header
 * and data, use the higher-level routines in xloginsert.c.
 *
 * If 'fpw_lsn' is valid, it is the oldest LSN among the pages that this
 * WAL record applies to, that were not included in the record as full page
 * images.  If fpw_lsn <= RedoRecPtr, the function does not perform the
 * insertion and returns InvalidXLogRecPtr.  The caller can then recalculate
 * which pages need a full-page image, and retry.  If fpw_lsn is invalid, the
 * record is always inserted.
 *
 * 'flags' gives more in-depth control on the record being inserted. See
 * XLogSetRecordFlags() for details.
 *
 * 'topxid_included' tells whether the top-transaction id is logged along with
 * current subtransaction. See XLogRecordAssemble().
 *
 * The first XLogRecData in the chain must be for the record header, and its
 * data must be MAXALIGNed.  XLogInsertRecord fills in the xl_prev and
 * xl_crc fields in the header, the rest of the header must already be filled
 * by the caller.
 *
 * Returns XLOG pointer to end of record (beginning of next record).
 * This can be used as LSN for data pages affected by the logged action.
 * (LSN is the XLOG point up to which the XLOG must be flushed to disk
 * before the data page can be written out.  This implements the basic
 * WAL rule "write the log before the data".)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogInsertRecord(
    rdata: *mut XLogRecData,
    fpw_lsn: XLogRecPtr,
    flags: uint8,
    num_fpi: c_int,
    fpi_bytes: uint64,
    topxid_included: bool,
) -> XLogRecPtr {
    XLogInsertRecordImpl(
        rdata,
        fpw_lsn,
        flags,
        num_fpi,
        fpi_bytes,
        topxid_included,
        false,
    )
}

/*
 * PERF: XLogInsertRecord() for a record assembled by XLogInsert(), whose
 * xl_crc does not yet hold the CRC of the record's data: 19.0's
 * XLogRecordAssemble() computes that before the record is reserved, in one
 * COMP_CRC32C() call per chunk of the rdata chain.  Here, when the record
 * fits on the WAL page it starts on (the common case), the chunks are
 * copied into the WAL buffer first and the CRC is then computed in one pass
 * over the copy, which holds the same bytes in the same order: the part of
 * the first chunk after the fixed-size header, then every further chunk,
 * then the header up to xl_crc.  CRC-32C is a function of the byte string
 * alone, so the value is 19.0's.  Nobody can read the record before the
 * insertion lock is released (insertingAt is only advanced when a record
 * crosses onto another page, which this path excludes), so the header
 * being completed last is not observable.  A record that crosses a page,
 * and an XLOG_SWITCH record, get their CRC from the chain before the copy,
 * as in 19.0.
 */
pub(crate) unsafe fn XLogInsertRecordDeferredCrc(
    rdata: *mut XLogRecData,
    fpw_lsn: XLogRecPtr,
    flags: uint8,
    num_fpi: c_int,
    fpi_bytes: uint64,
    topxid_included: bool,
) -> XLogRecPtr {
    XLogInsertRecordImpl(
        rdata,
        fpw_lsn,
        flags,
        num_fpi,
        fpi_bytes,
        topxid_included,
        true,
    )
}

/*
 * PERF: the CRC of a record's data as 19.0's XLogRecordAssemble() computes
 * it: the first chunk (the record header, then the block headers) after the
 * fixed-size header, then every further chunk in order.
 */
#[inline(always)]
unsafe fn crc_of_rdata_chain(rdata: *const XLogRecData) -> pg_crc32c {
    let mut rdata_crc: pg_crc32c = 0;
    let mut rdt: *const XLogRecData;

    INIT_CRC32C(&raw mut rdata_crc);
    COMP_CRC32C(
        &raw mut rdata_crc,
        ((*rdata).data as *const c_char).add(SizeOfXLogRecord),
        ((*rdata).len as Size).wrapping_sub(SizeOfXLogRecord),
    );
    rdt = (*rdata).next;
    while !rdt.is_null() {
        COMP_CRC32C(&raw mut rdata_crc, (*rdt).data, (*rdt).len as Size);
        rdt = (*rdt).next;
    }
    rdata_crc
}

/*
 * PERF: COMP_CRC32C() over bytes that start at an 8-byte boundary.  Where
 * the C build calls pg_comp_crc32c_armv8() without a run-time check
 * (USE_ARMV8_CRC32C) and Rust may use the CRC instructions, this is that
 * function's loop inlined (its alignment prologue does nothing for an
 * aligned start); elsewhere it is COMP_CRC32C() itself.  Either way the
 * result is the CRC-32C of the bytes.
 */
#[inline(always)]
unsafe fn crc32c_aligned(crc: pg_crc32c, data: *const c_char, len: usize) -> pg_crc32c {
    #[cfg(all(target_arch = "aarch64", target_feature = "crc", USE_ARMV8_CRC32C))]
    {
        use core::arch::aarch64::{__crc32cb, __crc32cd, __crc32ch, __crc32cw};

        let mut crc = crc;
        let mut p: *const u8 = data as *const u8;
        let mut n: usize = len;

        Assert!((p as usize).is_multiple_of(8));
        while n >= 8 {
            crc = __crc32cd(crc, (p as *const u64).read());
            p = p.add(8);
            n -= 8;
        }
        if n >= 4 {
            crc = __crc32cw(crc, (p as *const u32).read());
            p = p.add(4);
            n -= 4;
        }
        if n >= 2 {
            crc = __crc32ch(crc, (p as *const u16).read());
            p = p.add(2);
            n -= 2;
        }
        if n > 0 {
            crc = __crc32cb(crc, *p);
        }
        crc
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "crc", USE_ARMV8_CRC32C)))]
    {
        let mut crc = crc;

        COMP_CRC32C(&raw mut crc, data, len);
        crc
    }
}

/*
 * PERF: memcpy() of one chunk of a WAL record.  Chunks are mostly a few
 * bytes long (a block header, a 3-byte xl_heap_insert, a 5-byte
 * xl_heap_header), where a call of the C library's memcpy() costs more
 * than the copy; up to 16 bytes are copied with two loads and two stores
 * that may overlap, which writes the same bytes.
 */
#[inline(always)]
unsafe fn copy_record_chunk(dst: *mut c_char, src: *const c_char, len: usize) {
    let d: *mut u8 = dst as *mut u8;
    let s: *const u8 = src as *const u8;

    if len > 16 {
        memcpy(dst as *mut c_void, src as *const c_void, len);
    } else if len >= 8 {
        let a: u64 = (s as *const u64).read_unaligned();
        let b: u64 = (s.add(len - 8) as *const u64).read_unaligned();

        (d as *mut u64).write_unaligned(a);
        (d.add(len - 8) as *mut u64).write_unaligned(b);
    } else if len >= 4 {
        let a: u32 = (s as *const u32).read_unaligned();
        let b: u32 = (s.add(len - 4) as *const u32).read_unaligned();

        (d as *mut u32).write_unaligned(a);
        (d.add(len - 4) as *mut u32).write_unaligned(b);
    } else if len > 0 {
        let a: u8 = *s;
        let b: u8 = *s.add(len / 2);
        let c: u8 = *s.add(len - 1);

        *d = a;
        *d.add(len / 2) = b;
        *d.add(len - 1) = c;
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn XLogInsertRecordImpl(
    rdata: *mut XLogRecData,
    fpw_lsn: XLogRecPtr,
    flags: uint8,
    num_fpi: c_int,
    fpi_bytes: uint64,
    topxid_included: bool,
    deferred_crc: bool,
) -> XLogRecPtr {
    pg_func!(XLogInsertRecord);
    let Insert: *mut XLogCtlInsert = &raw mut (*XLogCtl).Insert;
    let mut rdata_crc: pg_crc32c;
    let inserted: bool;
    let rechdr: *mut XLogRecord = (*rdata).data as *mut XLogRecord;
    let info: uint8 = ((*rechdr).xl_info as c_int & !XLR_INFO_MASK) as uint8;
    let mut class: WalInsertClass = WALINSERT_NORMAL;
    let mut StartPos: XLogRecPtr = 0; /* uninitialized in the C */
    let mut EndPos: XLogRecPtr = 0; /* uninitialized in the C */
    let prevDoPageWrites: bool = doPageWrites;
    let insertTLI: TimeLineID;

    /* Does this record type require special handling? */
    if unlikely((*rechdr).xl_rmid as RmgrIds == RM_XLOG_ID) {
        if info as c_int == XLOG_SWITCH {
            class = WALINSERT_SPECIAL_SWITCH;
        } else if info as c_int == XLOG_CHECKPOINT_REDO {
            class = WALINSERT_SPECIAL_CHECKPOINT;
        }
    }

    /* we assume that all of the record header is in the first chunk */
    Assert!((*rdata).len as usize >= SizeOfXLogRecord);

    /* cross-check on whether we should be here or not */
    if !XLogInsertAllowed() {
        elog!(ERROR, "cannot make new WAL entries during recovery");
    }

    /*
     * Given that we're not in recovery, InsertTimeLineID is set and can't
     * change, so we can read it without a lock.
     */
    insertTLI = (*XLogCtl).InsertTimeLineID;

    /*----------
     *
     * We have now done all the preparatory work we can without holding a
     * lock or modifying shared state. From here on, inserting the new WAL
     * record to the shared WAL buffer cache is a two-step process:
     *
     * 1. Reserve the right amount of space from the WAL. The current head of
     *	  reserved space is kept in Insert->CurrBytePos, and is protected by
     *	  insertpos_lck.
     *
     * 2. Copy the record to the reserved WAL space. This involves finding the
     *	  correct WAL buffer containing the reserved space, and copying the
     *	  record in place. This can be done concurrently in multiple processes.
     *
     * To keep track of which insertions are still in-progress, each concurrent
     * inserter acquires an insertion lock. In addition to just indicating that
     * an insertion is in progress, the lock tells others how far the inserter
     * has progressed. There is a small fixed number of insertion locks,
     * determined by NUM_XLOGINSERT_LOCKS. When an inserter crosses a page
     * boundary, it updates the value stored in the lock to the how far it has
     * inserted, to allow the previous buffer to be flushed.
     *
     * Holding onto an insertion lock also protects RedoRecPtr and
     * fullPageWrites from changing until the insertion is finished.
     *
     * Step 2 can usually be done completely in parallel. If the required WAL
     * page is not initialized yet, you have to grab WALBufMappingLock to
     * initialize it, but the WAL writer tries to do that ahead of insertions
     * to avoid that from happening in the critical path.
     *
     *----------
     */
    START_CRIT_SECTION();

    if likely(class == WALINSERT_NORMAL) {
        WALInsertLockAcquire();

        /*
         * Check to see if my copy of RedoRecPtr is out of date. If so, may
         * have to go back and have the caller recompute everything. This can
         * only happen just after a checkpoint, so it's better to be slow in
         * this case and fast otherwise.
         *
         * Also check to see if fullPageWrites was just turned on or there's a
         * running backup (which forces full-page writes); if we weren't
         * already doing full-page writes then go back and recompute.
         *
         * If we aren't doing full-page writes then RedoRecPtr doesn't
         * actually affect the contents of the XLOG record, so we'll update
         * our local copy but not force a recomputation.  (If doPageWrites was
         * just turned off, we could recompute the record without full pages,
         * but we choose not to bother.)
         */
        if RedoRecPtr != (*Insert).RedoRecPtr {
            Assert!(RedoRecPtr < (*Insert).RedoRecPtr);
            RedoRecPtr = (*Insert).RedoRecPtr;
        }
        doPageWrites = (*Insert).fullPageWrites || (*Insert).runningBackups > 0;

        if doPageWrites
            && (!prevDoPageWrites || (XLogRecPtrIsValid(fpw_lsn) && fpw_lsn <= RedoRecPtr))
        {
            /*
             * Oops, some buffer now needs to be backed up that the caller
             * didn't back up.  Start over.
             */
            WALInsertLockRelease();
            END_CRIT_SECTION();
            return InvalidXLogRecPtr as XLogRecPtr;
        }

        /*
         * Reserve space for the record in the WAL. This also sets the xl_prev
         * pointer.
         */
        ReserveXLogInsertLocation(
            (*rechdr).xl_tot_len as c_int,
            &raw mut StartPos,
            &raw mut EndPos,
            &raw mut (*rechdr).xl_prev,
        );

        /* Normal records are always inserted. */
        inserted = true;
    } else if class == WALINSERT_SPECIAL_SWITCH {
        /*
         * In order to insert an XLOG_SWITCH record, we need to hold all of
         * the WAL insertion locks, not just one, so that no one else can
         * begin inserting a record until we've figured out how much space
         * remains in the current WAL segment and claimed all of it.
         *
         * Nonetheless, this case is simpler than the normal cases handled
         * below, which must check for changes in doPageWrites and RedoRecPtr.
         * Those checks are only needed for records that can contain buffer
         * references, and an XLOG_SWITCH record never does.
         */
        Assert!(!XLogRecPtrIsValid(fpw_lsn));
        WALInsertLockAcquireExclusive();
        inserted = ReserveXLogSwitch(
            &raw mut StartPos,
            &raw mut EndPos,
            &raw mut (*rechdr).xl_prev,
        );
    } else {
        Assert!(class == WALINSERT_SPECIAL_CHECKPOINT);

        /*
         * We need to update both the local and shared copies of RedoRecPtr,
         * which means that we need to hold all the WAL insertion locks.
         * However, there can't be any buffer references, so as above, we need
         * not check RedoRecPtr before inserting the record; we just need to
         * update it afterwards.
         */
        Assert!(!XLogRecPtrIsValid(fpw_lsn));
        WALInsertLockAcquireExclusive();
        ReserveXLogInsertLocation(
            (*rechdr).xl_tot_len as c_int,
            &raw mut StartPos,
            &raw mut EndPos,
            &raw mut (*rechdr).xl_prev,
        );
        /* RedoRecPtr = Insert->RedoRecPtr = StartPos; */
        (*Insert).RedoRecPtr = StartPos;
        RedoRecPtr = (*Insert).RedoRecPtr;
        inserted = true;
    }

    if inserted {
        if deferred_crc
            && class != WALINSERT_SPECIAL_SWITCH
            && StartPos % (XLOG_BLCKSZ as uint64) + (*rechdr).xl_tot_len as uint64
                <= XLOG_BLCKSZ as uint64
        {
            /*
             * PERF: the record fits on its page: copy it, then compute its
             * CRC over the copy (see XLogInsertRecordDeferredCrc()).  The
             * record starts MAXALIGNed, so both ranges start 8-aligned.
             */
            let rec: *mut c_char = CopyXLogRecordToWALOnePage(
                (*rechdr).xl_tot_len as c_int,
                rdata,
                StartPos,
                EndPos,
                insertTLI,
            );

            rdata_crc = 0;
            INIT_CRC32C(&raw mut rdata_crc);
            rdata_crc = crc32c_aligned(
                rdata_crc,
                rec.add(SizeOfXLogRecord),
                ((*rechdr).xl_tot_len as Size).wrapping_sub(SizeOfXLogRecord),
            );
            rdata_crc = crc32c_aligned(rdata_crc, rec, offset_of!(XLogRecord, xl_crc));
            FIN_CRC32C(&raw mut rdata_crc);
            (*rechdr).xl_crc = rdata_crc;
            (*(rec as *mut XLogRecord)).xl_crc = rdata_crc;
        } else {
            if deferred_crc {
                (*rechdr).xl_crc = crc_of_rdata_chain(rdata);
            }

            /*
             * Now that xl_prev has been filled in, calculate CRC of the record
             * header.
             */
            rdata_crc = (*rechdr).xl_crc;
            COMP_CRC32C(&raw mut rdata_crc, rechdr, offset_of!(XLogRecord, xl_crc));
            FIN_CRC32C(&raw mut rdata_crc);
            (*rechdr).xl_crc = rdata_crc;

            /*
             * All the record data, including the header, is now ready to be
             * inserted. Copy the record in the space reserved.
             */
            CopyXLogRecordToWAL(
                (*rechdr).xl_tot_len as c_int,
                class == WALINSERT_SPECIAL_SWITCH,
                rdata,
                StartPos,
                EndPos,
                insertTLI,
            );
        }

        /*
         * Unless record is flagged as not important, update LSN of last
         * important record in the current slot. When holding all locks, just
         * update the first one.
         */
        if (flags as c_int & XLOG_MARK_UNIMPORTANT) == 0 {
            let lockno: c_int = if holdingAllLocks { 0 } else { MyLockNo };

            (*WALInsertLocks.offset(lockno as isize)).l.lastImportantAt = StartPos;
        }
    } else {
        /*
         * This was an xlog-switch record, but the current insert location was
         * already exactly at the beginning of a segment, so there was no need
         * to do anything.
         */
    }

    /*
     * Done! Let others know that we're finished.
     */
    WALInsertLockRelease();

    END_CRIT_SECTION();

    MarkCurrentTransactionIdLoggedIfAny();

    /*
     * Mark top transaction id is logged (if needed) so that we should not try
     * to log it again with the next WAL record in the current subtransaction.
     */
    if topxid_included {
        MarkSubxactTopXidLogged();
    }

    /*
     * Update shared LogwrtRqst.Write, if we crossed page boundary.
     */
    if StartPos / (XLOG_BLCKSZ as uint64) != EndPos / (XLOG_BLCKSZ as uint64) {
        SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
        /* advance global request to include new block(s) */
        if (*XLogCtl).LogwrtRqst.Write < EndPos {
            (*XLogCtl).LogwrtRqst.Write = EndPos;
        }
        SpinLockRelease(&raw mut (*XLogCtl).info_lck);
        RefreshXLogWriteResult(&raw mut LogwrtResult);
    }

    /*
     * If this was an XLOG_SWITCH record, flush the record and the empty
     * padding space that fills the rest of the segment, and perform
     * end-of-segment actions (eg, notifying archiver).
     */
    if class == WALINSERT_SPECIAL_SWITCH {
        /* TRACE_POSTGRESQL_WAL_SWITCH(); */
        XLogFlush(EndPos);

        /*
         * Even though we reserved the rest of the segment for us, which is
         * reflected in EndPos, we return a pointer to just the end of the
         * xlog-switch record.
         */
        if inserted {
            EndPos = StartPos.wrapping_add(SizeOfXLogRecord as uint64);
            if StartPos / (XLOG_BLCKSZ as uint64) != EndPos / (XLOG_BLCKSZ as uint64) {
                let offset: uint64 = XLogSegmentOffset(EndPos, wal_segment_size);

                if offset == EndPos % (XLOG_BLCKSZ as uint64) {
                    EndPos = EndPos.wrapping_add(SizeOfXLogLongPHD as uint64);
                } else {
                    EndPos = EndPos.wrapping_add(SizeOfXLogShortPHD as uint64);
                }
            }
        }
    }

    /* Process any flush progress published while making room for the record. */
    PrimaryFlushWakeupProcessRequests();

    #[cfg(WAL_DEBUG)]
    if XLOG_DEBUG {
        static mut debug_reader: *mut XLogReaderState = null_mut();
        let record: *mut XLogRecord;
        let decoded: *mut DecodedXLogRecord;
        let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
        let mut recordBuf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
        let mut errormsg: *mut c_char = null_mut();
        let oldCxt: MemoryContext;
        let mut rdata: *mut XLogRecData = rdata;

        oldCxt = MemoryContextSwitchTo(walDebugCxt);

        initStringInfo(&raw mut buf);
        appendStringInfo!(
            &raw mut buf,
            "INSERT @ %X/%08X: ",
            /* LSN_FORMAT_ARGS(EndPos) */
            (EndPos >> 32) as uint32,
            EndPos as uint32
        );

        /*
         * We have to piece together the WAL record data from the XLogRecData
         * entries, so that we can pass it to the rm_desc function as one
         * contiguous chunk.
         */
        initStringInfo(&raw mut recordBuf);
        while !rdata.is_null() {
            appendBinaryStringInfo(&raw mut recordBuf, (*rdata).data, (*rdata).len as c_int);
            rdata = (*rdata).next;
        }

        /* We also need temporary space to decode the record. */
        record = recordBuf.data as *mut XLogRecord;
        decoded = palloc(DecodeXLogRecordRequiredSpace((*record).xl_tot_len as usize))
            as *mut DecodedXLogRecord;

        if debug_reader.is_null() {
            debug_reader = XLogReaderAllocate(
                wal_segment_size,
                null_mut(),
                XL_ROUTINE!(page_read: None, segment_open: None, segment_close: None),
                null_mut(),
            );
        }
        if debug_reader.is_null() {
            appendStringInfoString(
                &raw mut buf,
                c"error decoding record: out of memory while allocating a WAL reading processor"
                    .as_ptr(),
            );
        } else if !DecodeXLogRecord(debug_reader, decoded, record, EndPos, &raw mut errormsg) {
            appendStringInfo!(
                &raw mut buf,
                "error decoding record: %s",
                if !errormsg.is_null() {
                    errormsg as *const c_char
                } else {
                    c"no error message".as_ptr()
                }
            );
        } else {
            appendStringInfoString(&raw mut buf, c" - ".as_ptr());

            (*debug_reader).record = decoded;
            xlog_outdesc(&raw mut buf, debug_reader);
            (*debug_reader).record = null_mut();
        }
        elog!(LOG, "%s", buf.data);

        pfree(decoded as *mut c_void);
        pfree(buf.data as *mut c_void);
        pfree(recordBuf.data as *mut c_void);
        MemoryContextSwitchTo(oldCxt);
    }

    /*
     * Update our global variables
     */
    ProcLastRecPtr = StartPos;
    XactLastRecEnd = EndPos;

    /* Report WAL traffic to the instrumentation. */
    if inserted {
        pgWalUsage.wal_bytes = pgWalUsage
            .wal_bytes
            .wrapping_add((*rechdr).xl_tot_len as uint64);
        pgWalUsage.wal_records = pgWalUsage.wal_records.wrapping_add(1);
        pgWalUsage.wal_fpi = pgWalUsage.wal_fpi.wrapping_add(num_fpi as int64);
        pgWalUsage.wal_fpi_bytes = pgWalUsage.wal_fpi_bytes.wrapping_add(fpi_bytes);

        /* Required for the flush of pending stats WAL data */
        pgstat_report_fixed = true;
    }

    EndPos
}

/*
 * Reserves the right amount of space for a record of given size from the WAL.
 * *StartPos is set to the beginning of the reserved section, *EndPos to
 * its end+1. *PrevPtr is set to the beginning of the previous record; it is
 * used to set the xl_prev of this record.
 *
 * This is the performance critical part of XLogInsert that must be serialized
 * across backends. The rest can happen mostly in parallel. Try to keep this
 * section as short as possible, insertpos_lck can be heavily contended on a
 * busy system.
 *
 * NB: The space calculation here must match the code in CopyXLogRecordToWAL,
 * where we actually copy the record to the reserved space.
 *
 * NB: Testing shows that XLogInsertRecord runs faster if this code is inlined;
 * however, because there are two call sites, the compiler is reluctant to
 * inline. We use pg_always_inline here to try to convince it.
 */
#[inline(always)]
unsafe fn ReserveXLogInsertLocation(
    mut size: c_int,
    StartPos: *mut XLogRecPtr,
    EndPos: *mut XLogRecPtr,
    PrevPtr: *mut XLogRecPtr,
) {
    let Insert: *mut XLogCtlInsert = &raw mut (*XLogCtl).Insert;
    let startbytepos: uint64;
    let endbytepos: uint64;
    let prevbytepos: uint64;

    size = MAXALIGN(size as usize) as c_int;

    /* All (non xlog-switch) records should contain data. */
    Assert!(size as usize > SizeOfXLogRecord);

    /*
     * The duration the spinlock needs to be held is minimized by minimizing
     * the calculations that have to be done while holding the lock. The
     * current tip of reserved WAL is kept in CurrBytePos, as a byte position
     * that only counts "usable" bytes in WAL, that is, it excludes all WAL
     * page headers. The mapping between "usable" byte positions and physical
     * positions (XLogRecPtrs) can be done outside the locked region, and
     * because the usable byte position doesn't include any headers, reserving
     * X bytes from WAL is almost as simple as "CurrBytePos += X".
     */
    SpinLockAcquire(&raw mut (*Insert).insertpos_lck);

    startbytepos = (*Insert).CurrBytePos;
    endbytepos = startbytepos.wrapping_add(size as uint64);
    prevbytepos = (*Insert).PrevBytePos;
    (*Insert).CurrBytePos = endbytepos;
    (*Insert).PrevBytePos = startbytepos;

    SpinLockRelease(&raw mut (*Insert).insertpos_lck);

    /*
     * PERF: 19.0 converts the three positions with XLogBytePosToRecPtr()
     * and XLogBytePosToEndRecPtr(), each a division by UsableBytesInSegment
     * and mostly another by UsableBytesInPage.  Consecutive records mostly
     * lie on one WAL page, where the conversion is an addition; see
     * XLogBytePosToRecPtrCached().
     */
    *StartPos = XLogBytePosToRecPtrCached(startbytepos);
    *EndPos = XLogBytePosToEndRecPtrCached(endbytepos);
    *PrevPtr = XLogBytePosToRecPtrCached(prevbytepos);

    /*
     * Check that the conversions between "usable byte positions" and
     * XLogRecPtrs work consistently in both directions.
     */
    Assert!(XLogRecPtrToBytePos(*StartPos) == startbytepos);
    Assert!(XLogRecPtrToBytePos(*EndPos) == endbytepos);
    Assert!(XLogRecPtrToBytePos(*PrevPtr) == prevbytepos);
}

/*
 * Like ReserveXLogInsertLocation(), but for an xlog-switch record.
 *
 * A log-switch record is handled slightly differently. The rest of the
 * segment will be reserved for this insertion, as indicated by the returned
 * *EndPos value. However, if we are already at the beginning of the current
 * segment, *StartPos and *EndPos are set to the current location without
 * reserving any space, and the function returns false.
 */
unsafe fn ReserveXLogSwitch(
    StartPos: *mut XLogRecPtr,
    EndPos: *mut XLogRecPtr,
    PrevPtr: *mut XLogRecPtr,
) -> bool {
    let Insert: *mut XLogCtlInsert = &raw mut (*XLogCtl).Insert;
    let startbytepos: uint64;
    let mut endbytepos: uint64;
    let prevbytepos: uint64;
    let size: uint32 = MAXALIGN(SizeOfXLogRecord) as uint32;
    let ptr: XLogRecPtr;
    let segleft: uint32;

    /*
     * These calculations are a bit heavy-weight to be done while holding a
     * spinlock, but since we're holding all the WAL insertion locks, there
     * are no other inserters competing for it. GetXLogInsertRecPtr() does
     * compete for it, but that's not called very frequently.
     */
    SpinLockAcquire(&raw mut (*Insert).insertpos_lck);

    startbytepos = (*Insert).CurrBytePos;

    ptr = XLogBytePosToEndRecPtr(startbytepos);
    if XLogSegmentOffset(ptr, wal_segment_size) == 0 {
        SpinLockRelease(&raw mut (*Insert).insertpos_lck);
        /* *EndPos = *StartPos = ptr; */
        *StartPos = ptr;
        *EndPos = *StartPos;
        return false;
    }

    endbytepos = startbytepos.wrapping_add(size as uint64);
    prevbytepos = (*Insert).PrevBytePos;

    *StartPos = XLogBytePosToRecPtr(startbytepos);
    *EndPos = XLogBytePosToEndRecPtr(endbytepos);

    segleft = (wal_segment_size as uint64)
        .wrapping_sub(XLogSegmentOffset(*EndPos, wal_segment_size)) as uint32;
    if segleft != wal_segment_size as uint32 {
        /* consume the rest of the segment */
        *EndPos = (*EndPos).wrapping_add(segleft as uint64);
        endbytepos = XLogRecPtrToBytePos(*EndPos);
    }
    (*Insert).CurrBytePos = endbytepos;
    (*Insert).PrevBytePos = startbytepos;

    SpinLockRelease(&raw mut (*Insert).insertpos_lck);

    *PrevPtr = XLogBytePosToRecPtr(prevbytepos);

    Assert!(XLogSegmentOffset(*EndPos, wal_segment_size) == 0);
    Assert!(XLogRecPtrToBytePos(*EndPos) == endbytepos);
    Assert!(XLogRecPtrToBytePos(*StartPos) == startbytepos);
    Assert!(XLogRecPtrToBytePos(*PrevPtr) == prevbytepos);

    true
}

/*
 * Subroutine of XLogInsertRecord.  Copies a WAL record to an already-reserved
 * area in the WAL.
 */
unsafe fn CopyXLogRecordToWAL(
    write_len: c_int,
    isLogSwitch: bool,
    mut rdata: *mut XLogRecData,
    StartPos: XLogRecPtr,
    EndPos: XLogRecPtr,
    tli: TimeLineID,
) {
    pg_func!(CopyXLogRecordToWAL);
    let mut currpos: *mut c_char;
    let mut freespace: c_int;
    let mut written: c_int;
    let mut CurrPos: XLogRecPtr;
    let mut pagehdr: XLogPageHeader;

    /*
     * Get a pointer to the right place in the right WAL buffer to start
     * inserting to.
     */
    CurrPos = StartPos;
    currpos = GetXLogBuffer(CurrPos, tli);
    freespace = INSERT_FREESPACE(CurrPos) as c_int;

    /*
     * there should be enough space for at least the first field (xl_tot_len)
     * on this page.
     */
    Assert!(freespace as usize >= size_of::<uint32>());

    /* Copy record data */
    written = 0;
    while !rdata.is_null() {
        let mut rdata_data: *const c_char = (*rdata).data as *const c_char;
        let mut rdata_len: c_int = (*rdata).len as c_int;

        while rdata_len > freespace {
            /*
             * Write what fits on this page, and continue on the next page.
             */
            Assert!(
                CurrPos % (XLOG_BLCKSZ as uint64) >= SizeOfXLogShortPHD as uint64 || freespace == 0
            );
            memcpy(
                currpos as *mut c_void,
                rdata_data as *const c_void,
                freespace as usize,
            );
            rdata_data = rdata_data.offset(freespace as isize);
            rdata_len = rdata_len.wrapping_sub(freespace);
            written = written.wrapping_add(freespace);
            CurrPos = CurrPos.wrapping_add(freespace as uint64);

            /*
             * Get pointer to beginning of next page, and set the xlp_rem_len
             * in the page header. Set XLP_FIRST_IS_CONTRECORD.
             *
             * It's safe to set the contrecord flag and xlp_rem_len without a
             * lock on the page. All the other flags were already set when the
             * page was initialized, in AdvanceXLInsertBuffer, and we're the
             * only backend that needs to set the contrecord flag.
             */
            currpos = GetXLogBuffer(CurrPos, tli);
            pagehdr = currpos as XLogPageHeader;
            (*pagehdr).xlp_rem_len = write_len.wrapping_sub(written) as uint32;
            (*pagehdr).xlp_info |= XLP_FIRST_IS_CONTRECORD as uint16;

            /* skip over the page header */
            if XLogSegmentOffset(CurrPos, wal_segment_size) == 0 {
                CurrPos = CurrPos.wrapping_add(SizeOfXLogLongPHD as uint64);
                currpos = currpos.add(SizeOfXLogLongPHD);
            } else {
                CurrPos = CurrPos.wrapping_add(SizeOfXLogShortPHD as uint64);
                currpos = currpos.add(SizeOfXLogShortPHD);
            }
            freespace = INSERT_FREESPACE(CurrPos) as c_int;
        }

        Assert!(
            CurrPos % (XLOG_BLCKSZ as uint64) >= SizeOfXLogShortPHD as uint64 || rdata_len == 0
        );
        memcpy(
            currpos as *mut c_void,
            rdata_data as *const c_void,
            rdata_len as usize,
        );
        currpos = currpos.offset(rdata_len as isize);
        CurrPos = CurrPos.wrapping_add(rdata_len as uint64);
        freespace = freespace.wrapping_sub(rdata_len);
        written = written.wrapping_add(rdata_len);

        rdata = (*rdata).next;
    }
    Assert!(written == write_len);

    /*
     * If this was an xlog-switch, it's not enough to write the switch record,
     * we also have to consume all the remaining space in the WAL segment.  We
     * have already reserved that space, but we need to actually fill it.
     */
    if isLogSwitch && XLogSegmentOffset(CurrPos, wal_segment_size) != 0 {
        /* An xlog-switch record doesn't contain any data besides the header */
        Assert!(write_len as usize == SizeOfXLogRecord);

        /* Assert that we did reserve the right amount of space */
        Assert!(XLogSegmentOffset(EndPos, wal_segment_size) == 0);

        /* Use up all the remaining space on the current page */
        CurrPos = CurrPos.wrapping_add(freespace as uint64);

        /*
         * Cause all remaining pages in the segment to be flushed, leaving the
         * XLog position where it should be, at the start of the next segment.
         * We do this one page at a time, to make sure we don't deadlock
         * against ourselves if wal_buffers < wal_segment_size.
         */
        while CurrPos < EndPos {
            /*
             * The minimal action to flush the page would be to call
             * WALInsertLockUpdateInsertingAt(CurrPos) followed by
             * AdvanceXLInsertBuffer(...).  The page would be left initialized
             * mostly to zeros, except for the page header (always the short
             * variant, as this is never a segment's first page).
             *
             * The large vistas of zeros are good for compressibility, but the
             * headers interrupting them every XLOG_BLCKSZ (with values that
             * differ from page to page) are not.  The effect varies with
             * compression tool, but bzip2 for instance compresses about an
             * order of magnitude worse if those headers are left in place.
             *
             * Rather than complicating AdvanceXLInsertBuffer itself (which is
             * called in heavily-loaded circumstances as well as this lightly-
             * loaded one) with variant behavior, we just use GetXLogBuffer
             * (which itself calls the two methods we need) to get the pointer
             * and zero most of the page.  Then we just zero the page header.
             */
            currpos = GetXLogBuffer(CurrPos, tli);
            MemSet(currpos, 0, SizeOfXLogShortPHD);

            CurrPos = CurrPos.wrapping_add(XLOG_BLCKSZ as uint64);
        }
    } else {
        /* Align the end position, so that the next record starts aligned */
        CurrPos = MAXALIGN64(CurrPos);
    }

    if CurrPos != EndPos {
        ereport!(
            PANIC,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_internal!("space reserved for WAL record does not match what was written")
        );
    }
}

/*
 * PERF: CopyXLogRecordToWAL() for a record that is not an XLOG_SWITCH and
 * fits on the page it starts on, so that its loop never moves to another
 * page: each chunk is copied after the one before, and the end position is
 * checked as in 19.0.  Returns where the record starts in the WAL buffer.
 */
#[inline(always)]
unsafe fn CopyXLogRecordToWALOnePage(
    write_len: c_int,
    mut rdata: *mut XLogRecData,
    StartPos: XLogRecPtr,
    EndPos: XLogRecPtr,
    tli: TimeLineID,
) -> *mut c_char {
    pg_func!(CopyXLogRecordToWAL);
    let start: *mut c_char;
    let mut currpos: *mut c_char;
    let mut written: c_int;
    let CurrPos: XLogRecPtr;

    start = GetXLogBuffer(StartPos, tli);
    currpos = start;
    Assert!(INSERT_FREESPACE(StartPos) >= write_len as uint64);

    written = 0;
    while !rdata.is_null() {
        let rdata_len: c_int = (*rdata).len as c_int;

        copy_record_chunk(currpos, (*rdata).data as *const c_char, rdata_len as usize);
        currpos = currpos.offset(rdata_len as isize);
        written = written.wrapping_add(rdata_len);

        rdata = (*rdata).next;
    }
    Assert!(written == write_len);

    /* Align the end position, so that the next record starts aligned */
    CurrPos = MAXALIGN64(StartPos.wrapping_add(written as uint64));

    if CurrPos != EndPos {
        ereport!(
            PANIC,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg_internal!("space reserved for WAL record does not match what was written")
        );
    }

    start
}

/*
 * Acquire a WAL insertion lock, for inserting to WAL.
 */
unsafe fn WALInsertLockAcquire() {
    let immed: bool;

    /*
     * It doesn't matter which of the WAL insertion locks we acquire, so try
     * the one we used last time.  If the system isn't particularly busy, it's
     * a good bet that it's still available, and it's good to have some
     * affinity to a particular lock so that you don't unnecessarily bounce
     * cache lines between processes when there's no contention.
     *
     * If this is the first time through in this backend, pick a lock
     * (semi-)randomly.  This allows the locks to be used evenly if you have a
     * lot of very short connections.
     */
    static mut lockToTry: c_int = -1;

    if lockToTry == -1 {
        /* int % int, truncating toward zero as the C's % does */
        lockToTry = MyProcNumber.wrapping_rem(NUM_XLOGINSERT_LOCKS);
    }
    MyLockNo = lockToTry;

    /*
     * The insertingAt value is initially set to 0, as we don't know our
     * insert location yet.
     */
    immed = LWLockAcquire(
        &raw mut (*WALInsertLocks.offset(MyLockNo as isize)).l.lock,
        LW_EXCLUSIVE,
    );
    if !immed {
        /*
         * If we couldn't get the lock immediately, try another lock next
         * time.  On a system with more insertion locks than concurrent
         * inserters, this causes all the inserters to eventually migrate to a
         * lock that no-one else is using.  On a system with more inserters
         * than locks, it still helps to distribute the inserters evenly
         * across the locks.
         */
        lockToTry = (lockToTry + 1) % NUM_XLOGINSERT_LOCKS;
    }
}

/*
 * Acquire all WAL insertion locks, to prevent other backends from inserting
 * to WAL.
 */
unsafe fn WALInsertLockAcquireExclusive() {
    let mut i: c_int;

    /*
     * When holding all the locks, all but the last lock's insertingAt
     * indicator is set to 0xFFFFFFFFFFFFFFFF, which is higher than any real
     * XLogRecPtr value, to make sure that no-one blocks waiting on those.
     */
    i = 0;
    while i < NUM_XLOGINSERT_LOCKS - 1 {
        LWLockAcquire(
            &raw mut (*WALInsertLocks.offset(i as isize)).l.lock,
            LW_EXCLUSIVE,
        );
        LWLockUpdateVar(
            &raw mut (*WALInsertLocks.offset(i as isize)).l.lock,
            &raw mut (*WALInsertLocks.offset(i as isize)).l.insertingAt,
            PG_UINT64_MAX,
        );
        i += 1;
    }
    /* Variable value reset to 0 at release */
    LWLockAcquire(
        &raw mut (*WALInsertLocks.offset(i as isize)).l.lock,
        LW_EXCLUSIVE,
    );

    holdingAllLocks = true;
}

/*
 * Release our insertion lock (or locks, if we're holding them all).
 *
 * NB: Reset all variables to 0, so they cause LWLockWaitForVar to block the
 * next time the lock is acquired.
 */
unsafe fn WALInsertLockRelease() {
    if holdingAllLocks {
        let mut i: c_int;

        i = 0;
        while i < NUM_XLOGINSERT_LOCKS {
            LWLockReleaseClearVar(
                &raw mut (*WALInsertLocks.offset(i as isize)).l.lock,
                &raw mut (*WALInsertLocks.offset(i as isize)).l.insertingAt,
                0,
            );
            i += 1;
        }

        holdingAllLocks = false;
    } else {
        LWLockReleaseClearVar(
            &raw mut (*WALInsertLocks.offset(MyLockNo as isize)).l.lock,
            &raw mut (*WALInsertLocks.offset(MyLockNo as isize)).l.insertingAt,
            0,
        );
    }
}

/*
 * Update our insertingAt value, to let others know that we've finished
 * inserting up to that point.
 */
unsafe fn WALInsertLockUpdateInsertingAt(insertingAt: XLogRecPtr) {
    if holdingAllLocks {
        /*
         * We use the last lock to mark our actual position, see comments in
         * WALInsertLockAcquireExclusive.
         */
        LWLockUpdateVar(
            &raw mut (*WALInsertLocks.offset((NUM_XLOGINSERT_LOCKS - 1) as isize))
                .l
                .lock,
            &raw mut (*WALInsertLocks.offset((NUM_XLOGINSERT_LOCKS - 1) as isize))
                .l
                .insertingAt,
            insertingAt,
        );
    } else {
        LWLockUpdateVar(
            &raw mut (*WALInsertLocks.offset(MyLockNo as isize)).l.lock,
            &raw mut (*WALInsertLocks.offset(MyLockNo as isize)).l.insertingAt,
            insertingAt,
        );
    }
}

/*
 * Wait for any WAL insertions < upto to finish.
 *
 * Returns the location of the oldest insertion that is still in-progress.
 * Any WAL prior to that point has been fully copied into WAL buffers, and
 * can be flushed out to disk. Because this waits for any insertions older
 * than 'upto' to finish, the return value is always >= 'upto'.
 *
 * Note: When you are about to write out WAL, you must call this function
 * *before* acquiring WALWriteLock, to avoid deadlocks. This function might
 * need to wait for an insertion to finish (or at least advance to next
 * uninitialized page), and the inserter might need to evict an old WAL buffer
 * to make room for a new one, which in turn requires WALWriteLock.
 */
unsafe fn WaitXLogInsertionsToFinish(mut upto: XLogRecPtr) -> XLogRecPtr {
    pg_func!(WaitXLogInsertionsToFinish);
    let bytepos: uint64;
    let inserted: XLogRecPtr;
    let reservedUpto: XLogRecPtr;
    let mut finishedUpto: XLogRecPtr;
    let Insert: *mut XLogCtlInsert = &raw mut (*XLogCtl).Insert;
    let mut i: c_int;

    if MyProc.is_null() {
        elog!(PANIC, "cannot wait without a PGPROC structure");
    }

    /*
     * Check if there's any work to do.  Use a barrier to ensure we get the
     * freshest value.
     */
    inserted = pg_atomic_read_membarrier_u64(&raw mut (*XLogCtl).logInsertResult);
    if upto <= inserted {
        return inserted;
    }

    /* Read the current insert position */
    SpinLockAcquire(&raw mut (*Insert).insertpos_lck);
    bytepos = (*Insert).CurrBytePos;
    SpinLockRelease(&raw mut (*Insert).insertpos_lck);
    reservedUpto = XLogBytePosToEndRecPtr(bytepos);

    /*
     * No-one should request to flush a piece of WAL that hasn't even been
     * reserved yet. However, it can happen if there is a block with a bogus
     * LSN on disk, for example. XLogFlush checks for that situation and
     * complains, but only after the flush. Here we just assume that to mean
     * that all WAL that has been reserved needs to be finished. In this
     * corner-case, the return value can be smaller than 'upto' argument.
     */
    if upto > reservedUpto {
        ereport!(
            LOG,
            errmsg!(
                "request to flush past end of generated WAL; request %X/%08X, current position %X/%08X",
                /* LSN_FORMAT_ARGS(upto) */
                (upto >> 32) as uint32,
                upto as uint32,
                /* LSN_FORMAT_ARGS(reservedUpto) */
                (reservedUpto >> 32) as uint32,
                reservedUpto as uint32
            )
        );
        upto = reservedUpto;
    }

    /*
     * Loop through all the locks, sleeping on any in-progress insert older
     * than 'upto'.
     *
     * finishedUpto is our return value, indicating the point upto which all
     * the WAL insertions have been finished. Initialize it to the head of
     * reserved WAL, and as we iterate through the insertion locks, back it
     * out for any insertion that's still in progress.
     */
    finishedUpto = reservedUpto;
    i = 0;
    while i < NUM_XLOGINSERT_LOCKS {
        let mut insertingat: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

        loop {
            /*
             * See if this insertion is in progress.  LWLockWaitForVar will
             * wait for the lock to be released, or for the 'value' to be set
             * by a LWLockUpdateVar call.  When a lock is initially acquired,
             * its value is 0 (InvalidXLogRecPtr), which means that we don't
             * know where it's inserting yet.  We will have to wait for it. If
             * it's a small insertion, the record will most likely fit on the
             * same page and the inserter will release the lock without ever
             * calling LWLockUpdateVar.  But if it has to sleep, it will
             * advertise the insertion point with LWLockUpdateVar before
             * sleeping.
             *
             * In this loop we are only waiting for insertions that started
             * before WaitXLogInsertionsToFinish was called.  The lack of
             * memory barriers in the loop means that we might see locks as
             * "unused" that have since become used.  This is fine because
             * they only can be used for later insertions that we would not
             * want to wait on anyway.  Not taking a lock to acquire the
             * current insertingAt value means that we might see older
             * insertingAt values.  This is also fine, because if we read a
             * value too old, we will add ourselves to the wait queue, which
             * contains atomic operations.
             */
            if LWLockWaitForVar(
                &raw mut (*WALInsertLocks.offset(i as isize)).l.lock,
                &raw mut (*WALInsertLocks.offset(i as isize)).l.insertingAt,
                insertingat,
                &raw mut insertingat,
            ) {
                /* the lock was free, so no insertion in progress */
                insertingat = InvalidXLogRecPtr as XLogRecPtr;
                break;
            }

            /*
             * This insertion is still in progress. Have to wait, unless the
             * inserter has proceeded past 'upto'.
             */
            if insertingat >= upto {
                break;
            }
        }

        if XLogRecPtrIsValid(insertingat) && insertingat < finishedUpto {
            finishedUpto = insertingat;
        }
        i += 1;
    }

    /*
     * Advance the limit we know to have been inserted and return the freshest
     * value we know of, which might be beyond what we requested if somebody
     * is concurrently doing this with an 'upto' pointer ahead of us.
     */
    finishedUpto =
        pg_atomic_monotonic_advance_u64(&raw mut (*XLogCtl).logInsertResult, finishedUpto);

    finishedUpto
}

/*
 * Get a pointer to the right location in the WAL buffer containing the
 * given XLogRecPtr.
 *
 * If the page is not initialized yet, it is initialized. That might require
 * evicting an old dirty buffer from the buffer cache, which means I/O.
 *
 * The caller must ensure that the page containing the requested location
 * isn't evicted yet, and won't be evicted. The way to ensure that is to
 * hold onto a WAL insertion lock with the insertingAt position set to
 * something <= ptr. GetXLogBuffer() will update insertingAt if it needs
 * to evict an old page from the buffer. (This means that once you call
 * GetXLogBuffer() with a given 'ptr', you must not access anything before
 * that point anymore, and must not call GetXLogBuffer() with an older 'ptr'
 * later, because older buffers might be recycled already)
 */
unsafe fn GetXLogBuffer(ptr: XLogRecPtr, tli: TimeLineID) -> *mut c_char {
    pg_func!(GetXLogBuffer);
    let idx: c_int;
    let mut endptr: XLogRecPtr;
    static mut cachedPage: uint64 = 0;
    static mut cachedPos: *mut c_char = null_mut();
    let mut expectedEndPtr: XLogRecPtr;

    /*
     * Fast path for the common case that we need to access again the same
     * page as last time.
     */
    if ptr / (XLOG_BLCKSZ as uint64) == cachedPage {
        Assert!((*(cachedPos as XLogPageHeader)).xlp_magic as c_int == XLOG_PAGE_MAGIC);
        Assert!(
            (*(cachedPos as XLogPageHeader)).xlp_pageaddr
                == ptr.wrapping_sub(ptr % (XLOG_BLCKSZ as uint64))
        );
        return cachedPos.add((ptr % (XLOG_BLCKSZ as uint64)) as usize);
    }

    /*
     * The XLog buffer cache is organized so that a page is always loaded to a
     * particular buffer.  That way we can easily calculate the buffer a given
     * page must be loaded into, from the XLogRecPtr alone.
     */
    idx = XLogRecPtrToBufIdx(ptr) as c_int;

    /*
     * See what page is loaded in the buffer at the moment. It could be the
     * page we're looking for, or something older. It can't be anything newer
     * - that would imply the page we're looking for has already been written
     * out to disk and evicted, and the caller is responsible for making sure
     * that doesn't happen.
     *
     * We don't hold a lock while we read the value. If someone is just about
     * to initialize or has just initialized the page, it's possible that we
     * get InvalidXLogRecPtr. That's ok, we'll grab the mapping lock (in
     * AdvanceXLInsertBuffer) and retry if we see anything other than the page
     * we're looking for.
     */
    expectedEndPtr = ptr;
    expectedEndPtr = expectedEndPtr
        .wrapping_add((XLOG_BLCKSZ as uint64).wrapping_sub(ptr % (XLOG_BLCKSZ as uint64)));

    endptr = pg_atomic_read_u64((*XLogCtl).xlblocks.offset(idx as isize));
    if expectedEndPtr != endptr {
        let initializedUpto: XLogRecPtr;

        /*
         * Before calling AdvanceXLInsertBuffer(), which can block, let others
         * know how far we're finished with inserting the record.
         *
         * NB: If 'ptr' points to just after the page header, advertise a
         * position at the beginning of the page rather than 'ptr' itself. If
         * there are no other insertions running, someone might try to flush
         * up to our advertised location. If we advertised a position after
         * the page header, someone might try to flush the page header, even
         * though page might actually not be initialized yet. As the first
         * inserter on the page, we are effectively responsible for making
         * sure that it's initialized, before we let insertingAt to move past
         * the page header.
         */
        if ptr % (XLOG_BLCKSZ as uint64) == SizeOfXLogShortPHD as uint64
            && XLogSegmentOffset(ptr, wal_segment_size) > XLOG_BLCKSZ as uint64
        {
            initializedUpto = ptr.wrapping_sub(SizeOfXLogShortPHD as uint64);
        } else if ptr % (XLOG_BLCKSZ as uint64) == SizeOfXLogLongPHD as uint64
            && XLogSegmentOffset(ptr, wal_segment_size) < XLOG_BLCKSZ as uint64
        {
            initializedUpto = ptr.wrapping_sub(SizeOfXLogLongPHD as uint64);
        } else {
            initializedUpto = ptr;
        }

        WALInsertLockUpdateInsertingAt(initializedUpto);

        AdvanceXLInsertBuffer(ptr, tli, false);
        endptr = pg_atomic_read_u64((*XLogCtl).xlblocks.offset(idx as isize));

        if expectedEndPtr != endptr {
            elog!(
                PANIC,
                "could not find WAL buffer for %X/%08X",
                /* LSN_FORMAT_ARGS(ptr) */
                (ptr >> 32) as uint32,
                ptr as uint32
            );
        }
    } else {
        /*
         * Make sure the initialization of the page is visible to us, and
         * won't arrive later to overwrite the WAL data we write on the page.
         */
        pg_memory_barrier();
    }

    /*
     * Found the buffer holding this page. Return a pointer to the right
     * offset within the page.
     */
    cachedPage = ptr / (XLOG_BLCKSZ as uint64);
    cachedPos = (*XLogCtl)
        .pages
        .add((idx as Size).wrapping_mul(XLOG_BLCKSZ as Size));

    Assert!((*(cachedPos as XLogPageHeader)).xlp_magic as c_int == XLOG_PAGE_MAGIC);
    Assert!(
        (*(cachedPos as XLogPageHeader)).xlp_pageaddr
            == ptr.wrapping_sub(ptr % (XLOG_BLCKSZ as uint64))
    );

    cachedPos.add((ptr % (XLOG_BLCKSZ as uint64)) as usize)
}

/*
 * Read WAL data directly from WAL buffers, if available. Returns the number
 * of bytes read successfully.
 *
 * Fewer than 'count' bytes may be read if some of the requested WAL data has
 * already been evicted.
 *
 * No locks are taken.
 *
 * Caller should ensure that it reads no further than LogwrtResult.Write
 * (which should have been updated by the caller when determining how far to
 * read). The 'tli' argument is only used as a convenient safety check so that
 * callers do not read from WAL buffers on a historical timeline.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WALReadFromBuffers(
    dstbuf: *mut c_char,
    startptr: XLogRecPtr,
    count: Size,
    tli: TimeLineID,
) -> Size {
    pg_func!(WALReadFromBuffers);
    let mut pdst: *mut c_char = dstbuf;
    let mut recptr: XLogRecPtr = startptr;
    let inserted: XLogRecPtr;
    let mut nbytes: Size = count;

    if RecoveryInProgress() || tli != GetWALInsertionTimeLine() {
        return 0;
    }

    Assert!(XLogRecPtrIsValid(startptr));

    /*
     * Caller should ensure that the requested data has been inserted into WAL
     * buffers before we try to read it.
     */
    inserted = pg_atomic_read_u64(&raw mut (*XLogCtl).logInsertResult);
    if startptr.wrapping_add(count as uint64) > inserted {
        ereport!(
            ERROR,
            errmsg!(
                "cannot read past end of generated WAL: requested %X/%08X, current position %X/%08X",
                /* LSN_FORMAT_ARGS(startptr + count) */
                (startptr.wrapping_add(count as uint64) >> 32) as uint32,
                startptr.wrapping_add(count as uint64) as uint32,
                /* LSN_FORMAT_ARGS(inserted) */
                (inserted >> 32) as uint32,
                inserted as uint32
            )
        );
    }

    /*
     * Loop through the buffers without a lock. For each buffer, atomically
     * read and verify the end pointer, then copy the data out, and finally
     * re-read and re-verify the end pointer.
     *
     * Once a page is evicted, it never returns to the WAL buffers, so if the
     * end pointer matches the expected end pointer before and after we copy
     * the data, then the right page must have been present during the data
     * copy. Read barriers are necessary to ensure that the data copy actually
     * happens between the two verification steps.
     *
     * If either verification fails, we simply terminate the loop and return
     * with the data that had been already copied out successfully.
     */
    while nbytes > 0 {
        let offset: uint32 = (recptr % (XLOG_BLCKSZ as uint64)) as uint32;
        let idx: c_int = XLogRecPtrToBufIdx(recptr) as c_int;
        let expectedEndPtr: XLogRecPtr;
        let mut endptr: XLogRecPtr;
        let page: *const c_char;
        let psrc: *const c_char;
        let npagebytes: Size;

        /*
         * Calculate the end pointer we expect in the xlblocks array if the
         * correct page is present.
         */
        expectedEndPtr =
            recptr.wrapping_add((XLOG_BLCKSZ as uint32).wrapping_sub(offset) as uint64);

        /*
         * First verification step: check that the correct page is present in
         * the WAL buffers.
         */
        endptr = pg_atomic_read_u64((*XLogCtl).xlblocks.offset(idx as isize));
        if expectedEndPtr != endptr {
            break;
        }

        /*
         * The correct page is present (or was at the time the endptr was
         * read; must re-verify later). Calculate pointer to source data and
         * determine how much data to read from this page.
         */
        page = (*XLogCtl)
            .pages
            .add((idx as Size).wrapping_mul(XLOG_BLCKSZ as Size));
        psrc = page.add(offset as usize);
        npagebytes = Min(nbytes, (XLOG_BLCKSZ as uint32).wrapping_sub(offset) as Size);

        /*
         * Ensure that the data copy and the first verification step are not
         * reordered.
         */
        pg_read_barrier();

        /* data copy */
        memcpy(pdst as *mut c_void, psrc as *const c_void, npagebytes);

        /*
         * Ensure that the data copy and the second verification step are not
         * reordered.
         */
        pg_read_barrier();

        /*
         * Second verification step: check that the page we read from wasn't
         * evicted while we were copying the data.
         */
        endptr = pg_atomic_read_u64((*XLogCtl).xlblocks.offset(idx as isize));
        if expectedEndPtr != endptr {
            break;
        }

        pdst = pdst.add(npagebytes);
        recptr = recptr.wrapping_add(npagebytes as uint64);
        nbytes = nbytes.wrapping_sub(npagebytes);
    }

    Assert!(pdst.offset_from(dstbuf) as Size <= count);

    pdst.offset_from(dstbuf) as Size
}

/*
 * Converts a "usable byte position" to XLogRecPtr. A usable byte position
 * is the position starting from the beginning of WAL, excluding all WAL
 * page headers.
 */
unsafe fn XLogBytePosToRecPtr(bytepos: uint64) -> XLogRecPtr {
    let fullsegs: uint64;
    let fullpages: uint64;
    let mut bytesleft: uint64;
    let mut seg_offset: uint32;
    let mut result: XLogRecPtr = 0; /* uninitialized in the C */

    fullsegs = bytepos / (UsableBytesInSegment as uint64);
    bytesleft = bytepos % (UsableBytesInSegment as uint64);

    if bytesleft < (XLOG_BLCKSZ as usize - SizeOfXLogLongPHD) as uint64 {
        /* fits on first page of segment */
        seg_offset = bytesleft.wrapping_add(SizeOfXLogLongPHD as uint64) as uint32;
    } else {
        /* account for the first page on segment with long header */
        seg_offset = XLOG_BLCKSZ as uint32;
        bytesleft = bytesleft.wrapping_sub((XLOG_BLCKSZ as usize - SizeOfXLogLongPHD) as uint64);

        fullpages = bytesleft / (UsableBytesInPage as uint64);
        bytesleft %= UsableBytesInPage as uint64;

        seg_offset = (seg_offset as uint64).wrapping_add(
            fullpages
                .wrapping_mul(XLOG_BLCKSZ as uint64)
                .wrapping_add(bytesleft)
                .wrapping_add(SizeOfXLogShortPHD as uint64),
        ) as uint32;
    }

    /*
     * XLogSegNoOffsetToRecPtr(fullsegs, seg_offset, wal_segment_size, result):
     * the twin takes the offset as an int; seg_offset is below the segment
     * size (at most 1 GB), so the uint32 converts to the same value.
     */
    XLogSegNoOffsetToRecPtr(
        fullsegs,
        seg_offset as c_int,
        wal_segment_size,
        &raw mut result,
    );

    result
}

/*
 * PERF: the usable byte positions [XLogPageCacheFirst, XLogPageCacheLast)
 * are those of one WAL page, whose first usable byte, after its page
 * header, is at XLogPageCacheBase.  On one page, XLogBytePosToRecPtr() maps
 * consecutive byte positions to consecutive pointers: the position p is
 * at XLogPageCacheBase + (p - XLogPageCacheFirst).  XLogBytePosToEndRecPtr()
 * gives the same for every position of the page but the first, which it
 * maps to the start of the page, before its header; and for the position
 * just after the page's last usable byte, which is the first of the next
 * page, it gives the start of that next page, which is again
 * XLogPageCacheBase + (p - XLogPageCacheFirst).  The range starts empty;
 * the positions do not depend on anything that changes while the server
 * runs (wal_segment_size is fixed at start-up).
 */
static mut XLogPageCacheFirst: uint64 = 1;
static mut XLogPageCacheLast: uint64 = 0;
static mut XLogPageCacheBase: XLogRecPtr = 0;

/*
 * PERF: remember the page of a position and its XLogBytePosToRecPtr(),
 * which is never at a page's start, so that its page is
 * ptr - ptr % XLOG_BLCKSZ, with a long header if that is a segment's start.
 */
#[inline(always)]
unsafe fn XLogPageCacheRemember(bytepos: uint64, ptr: XLogRecPtr) {
    let page: XLogRecPtr = ptr - ptr % (XLOG_BLCKSZ as uint64);
    let hdr: uint64 = if XLogSegmentOffset(page, wal_segment_size) == 0 {
        SizeOfXLogLongPHD as uint64
    } else {
        SizeOfXLogShortPHD as uint64
    };

    XLogPageCacheBase = page + hdr;
    XLogPageCacheFirst = bytepos - (ptr - XLogPageCacheBase);
    XLogPageCacheLast = XLogPageCacheFirst + (XLOG_BLCKSZ as uint64 - hdr);
}

/* PERF: XLogBytePosToRecPtr(), see XLogPageCacheFirst. */
#[inline(always)]
unsafe fn XLogBytePosToRecPtrCached(bytepos: uint64) -> XLogRecPtr {
    let result: XLogRecPtr;

    if bytepos >= XLogPageCacheFirst && bytepos < XLogPageCacheLast {
        Assert!(XLogPageCacheBase + (bytepos - XLogPageCacheFirst) == XLogBytePosToRecPtr(bytepos));
        return XLogPageCacheBase + (bytepos - XLogPageCacheFirst);
    }
    result = XLogBytePosToRecPtr(bytepos);
    XLogPageCacheRemember(bytepos, result);
    result
}

/* PERF: XLogBytePosToEndRecPtr(), see XLogPageCacheFirst. */
#[inline(always)]
unsafe fn XLogBytePosToEndRecPtrCached(bytepos: uint64) -> XLogRecPtr {
    if bytepos > XLogPageCacheFirst && bytepos <= XLogPageCacheLast {
        Assert!(
            XLogPageCacheBase + (bytepos - XLogPageCacheFirst) == XLogBytePosToEndRecPtr(bytepos)
        );
        return XLogPageCacheBase + (bytepos - XLogPageCacheFirst);
    }
    XLogBytePosToEndRecPtr(bytepos)
}

/*
 * Like XLogBytePosToRecPtr, but if the position is at a page boundary,
 * returns a pointer to the beginning of the page (ie. before page header),
 * not to where the first xlog record on that page would go to. This is used
 * when converting a pointer to the end of a record.
 */
unsafe fn XLogBytePosToEndRecPtr(bytepos: uint64) -> XLogRecPtr {
    let fullsegs: uint64;
    let fullpages: uint64;
    let mut bytesleft: uint64;
    let mut seg_offset: uint32;
    let mut result: XLogRecPtr = 0; /* uninitialized in the C */

    fullsegs = bytepos / (UsableBytesInSegment as uint64);
    bytesleft = bytepos % (UsableBytesInSegment as uint64);

    if bytesleft < (XLOG_BLCKSZ as usize - SizeOfXLogLongPHD) as uint64 {
        /* fits on first page of segment */
        if bytesleft == 0 {
            seg_offset = 0;
        } else {
            seg_offset = bytesleft.wrapping_add(SizeOfXLogLongPHD as uint64) as uint32;
        }
    } else {
        /* account for the first page on segment with long header */
        seg_offset = XLOG_BLCKSZ as uint32;
        bytesleft = bytesleft.wrapping_sub((XLOG_BLCKSZ as usize - SizeOfXLogLongPHD) as uint64);

        fullpages = bytesleft / (UsableBytesInPage as uint64);
        bytesleft %= UsableBytesInPage as uint64;

        if bytesleft == 0 {
            seg_offset = (seg_offset as uint64).wrapping_add(
                fullpages
                    .wrapping_mul(XLOG_BLCKSZ as uint64)
                    .wrapping_add(bytesleft),
            ) as uint32;
        } else {
            seg_offset = (seg_offset as uint64).wrapping_add(
                fullpages
                    .wrapping_mul(XLOG_BLCKSZ as uint64)
                    .wrapping_add(bytesleft)
                    .wrapping_add(SizeOfXLogShortPHD as uint64),
            ) as uint32;
        }
    }

    /* (seg_offset as an int: see XLogBytePosToRecPtr) */
    XLogSegNoOffsetToRecPtr(
        fullsegs,
        seg_offset as c_int,
        wal_segment_size,
        &raw mut result,
    );

    result
}

/*
 * Convert an XLogRecPtr to a "usable byte position".
 */
unsafe fn XLogRecPtrToBytePos(ptr: XLogRecPtr) -> uint64 {
    let mut fullsegs: uint64 = 0; /* uninitialized in the C */
    let fullpages: uint32;
    let offset: uint32;
    let mut result: uint64;

    XLByteToSeg(ptr, &raw mut fullsegs, wal_segment_size);

    fullpages = ((XLogSegmentOffset(ptr, wal_segment_size)) / (XLOG_BLCKSZ as uint64)) as uint32;
    offset = (ptr % (XLOG_BLCKSZ as uint64)) as uint32;

    if fullpages == 0 {
        result = fullsegs.wrapping_mul(UsableBytesInSegment as uint64);
        if offset > 0 {
            Assert!(offset as usize >= SizeOfXLogLongPHD);
            result =
                result.wrapping_add((offset as usize).wrapping_sub(SizeOfXLogLongPHD) as uint64);
        }
    } else {
        result = fullsegs
            .wrapping_mul(UsableBytesInSegment as uint64)
            .wrapping_add((XLOG_BLCKSZ as usize - SizeOfXLogLongPHD) as uint64) /* account for first page */
            .wrapping_add(
                (fullpages.wrapping_sub(1) as usize).wrapping_mul(UsableBytesInPage) as uint64,
            ); /* full pages */
        if offset > 0 {
            Assert!(offset as usize >= SizeOfXLogShortPHD);
            result =
                result.wrapping_add((offset as usize).wrapping_sub(SizeOfXLogShortPHD) as uint64);
        }
    }

    result
}

/*
 * Initialize XLOG buffers, writing out old buffers if they still contain
 * unwritten data, upto the page containing 'upto'. Or if 'opportunistic' is
 * true, initialize as many pages as we can without having to write out
 * unwritten data. Any new pages are initialized to zeros, with pages headers
 * initialized properly.
 */
unsafe fn AdvanceXLInsertBuffer(upto: XLogRecPtr, tli: TimeLineID, opportunistic: bool) {
    /* (the function's only report is in the WAL_DEBUG block) */
    #[cfg(WAL_DEBUG)]
    pg_func!(AdvanceXLInsertBuffer);
    let mut nextidx: c_int;
    let mut OldPageRqstPtr: XLogRecPtr;
    let mut WriteRqst: XLogwrtRqst = XLogwrtRqst { Write: 0, Flush: 0 }; /* uninitialized in the C */
    #[allow(unused_assignments)]
    let mut NewPageEndPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut NewPageBeginPtr: XLogRecPtr;
    let mut NewPage: XLogPageHeader;
    #[allow(unused_variables, unused_assignments)]
    let mut npages: c_int = 0; /* pg_attribute_unused() in the C */

    LWLockAcquire(WALBufMappingLock(), LW_EXCLUSIVE);

    /*
     * Now that we have the lock, check if someone initialized the page
     * already.
     */
    while upto >= (*XLogCtl).InitializedUpTo || opportunistic {
        nextidx = XLogRecPtrToBufIdx((*XLogCtl).InitializedUpTo) as c_int;

        /*
         * Get ending-offset of the buffer page we need to replace (this may
         * be zero if the buffer hasn't been used yet).  Fall through if it's
         * already written out.
         */
        OldPageRqstPtr = pg_atomic_read_u64((*XLogCtl).xlblocks.offset(nextidx as isize));
        if LogwrtResult.Write < OldPageRqstPtr {
            /*
             * Nope, got work to do. If we just want to pre-initialize as much
             * as we can without flushing, give up now.
             */
            if opportunistic {
                break;
            }

            /* Advance shared memory write request position */
            SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
            if (*XLogCtl).LogwrtRqst.Write < OldPageRqstPtr {
                (*XLogCtl).LogwrtRqst.Write = OldPageRqstPtr;
            }
            SpinLockRelease(&raw mut (*XLogCtl).info_lck);

            /*
             * Acquire an up-to-date LogwrtResult value and see if we still
             * need to write it or if someone else already did.
             */
            RefreshXLogWriteResult(&raw mut LogwrtResult);
            if LogwrtResult.Write < OldPageRqstPtr {
                /*
                 * Must acquire write lock. Release WALBufMappingLock first,
                 * to make sure that all insertions that we need to wait for
                 * can finish (up to this same position). Otherwise we risk
                 * deadlock.
                 */
                LWLockRelease(WALBufMappingLock());

                WaitXLogInsertionsToFinish(OldPageRqstPtr);

                LWLockAcquire(WALWriteLock(), LW_EXCLUSIVE);

                RefreshXLogWriteResult(&raw mut LogwrtResult);
                if LogwrtResult.Write >= OldPageRqstPtr {
                    /* OK, someone wrote it already */
                    LWLockRelease(WALWriteLock());
                } else {
                    /* Have to write it ourselves */
                    /* TRACE_POSTGRESQL_WAL_BUFFER_WRITE_DIRTY_START(); */
                    WriteRqst.Write = OldPageRqstPtr;
                    WriteRqst.Flush = InvalidXLogRecPtr as XLogRecPtr;
                    XLogWrite(WriteRqst, tli, false);
                    LWLockRelease(WALWriteLock());
                    pgWalUsage.wal_buffers_full = pgWalUsage.wal_buffers_full.wrapping_add(1);
                    /* TRACE_POSTGRESQL_WAL_BUFFER_WRITE_DIRTY_DONE(); */

                    /*
                     * Required for the flush of pending stats WAL data, per
                     * update of pgWalUsage.
                     */
                    pgstat_report_fixed = true;
                }
                /* Re-acquire WALBufMappingLock and retry */
                LWLockAcquire(WALBufMappingLock(), LW_EXCLUSIVE);
                continue;
            }
        }

        /*
         * Now the next buffer slot is free and we can set it up to be the
         * next output page.
         */
        NewPageBeginPtr = (*XLogCtl).InitializedUpTo;
        NewPageEndPtr = NewPageBeginPtr.wrapping_add(XLOG_BLCKSZ as uint64);

        /* (the int nextidx converted to uint64, as the C compares) */
        Assert!(XLogRecPtrToBufIdx(NewPageBeginPtr) == nextidx as uint64);

        NewPage = (*XLogCtl)
            .pages
            .add((nextidx as Size).wrapping_mul(XLOG_BLCKSZ as Size))
            as XLogPageHeader;

        /*
         * Mark the xlblock with InvalidXLogRecPtr and issue a write barrier
         * before initializing. Otherwise, the old page may be partially
         * zeroed but look valid.
         */
        pg_atomic_write_u64(
            (*XLogCtl).xlblocks.offset(nextidx as isize),
            InvalidXLogRecPtr as XLogRecPtr,
        );
        pg_write_barrier();

        /*
         * Be sure to re-zero the buffer so that bytes beyond what we've
         * written will look like zeroes and not valid XLOG records...
         */
        MemSet(NewPage, 0, XLOG_BLCKSZ as Size);

        /*
         * Fill the new page's header
         */
        (*NewPage).xlp_magic = XLOG_PAGE_MAGIC as uint16;

        /* NewPage->xlp_info = 0; (the C: done by memset) */
        (*NewPage).xlp_tli = tli;
        (*NewPage).xlp_pageaddr = NewPageBeginPtr;

        /* NewPage->xlp_rem_len = 0; (the C: done by memset) */

        /*
         * If first page of an XLOG segment file, make it a long header.
         */
        if (XLogSegmentOffset((*NewPage).xlp_pageaddr, wal_segment_size)) == 0 {
            let NewLongPage: XLogLongPageHeader = NewPage as XLogLongPageHeader;

            (*NewLongPage).xlp_sysid = (*ControlFile).system_identifier;
            (*NewLongPage).xlp_seg_size = wal_segment_size as uint32;
            (*NewLongPage).xlp_xlog_blcksz = XLOG_BLCKSZ as uint32;
            (*NewPage).xlp_info |= XLP_LONG_HEADER as uint16;
        }

        /*
         * Make sure the initialization of the page becomes visible to others
         * before the xlblocks update. GetXLogBuffer() reads xlblocks without
         * holding a lock.
         */
        pg_write_barrier();

        pg_atomic_write_u64((*XLogCtl).xlblocks.offset(nextidx as isize), NewPageEndPtr);
        (*XLogCtl).InitializedUpTo = NewPageEndPtr;

        /* (a count of the pages this call initializes, for WAL_DEBUG) */
        #[allow(unused_assignments)]
        {
            npages += 1;
        }
    }
    LWLockRelease(WALBufMappingLock());

    #[cfg(WAL_DEBUG)]
    if XLOG_DEBUG && npages > 0 {
        elog!(
            DEBUG1,
            "initialized %d pages, up to %X/%08X",
            npages,
            /* LSN_FORMAT_ARGS(NewPageEndPtr) */
            (NewPageEndPtr >> 32) as uint32,
            NewPageEndPtr as uint32
        );
    }
}

/*
 * Calculate CheckPointSegments based on max_wal_size_mb and
 * checkpoint_completion_target.
 */
unsafe fn CalculateCheckpointSegments() {
    let target: c_double;

    /*-------
     * Calculate the distance at which to trigger a checkpoint, to avoid
     * exceeding max_wal_size_mb. This is based on two assumptions:
     *
     * a) we keep WAL for only one checkpoint cycle (prior to PG11 we kept
     *    WAL for two checkpoint cycles to allow us to recover from the
     *    secondary checkpoint if the first checkpoint failed, though we
     *    only did this on the primary anyway, not on standby. Keeping just
     *    one checkpoint simplifies processing and reduces disk space in
     *    many smaller databases.)
     * b) during checkpoint, we consume checkpoint_completion_target *
     *	  number of segments consumed between checkpoints.
     *-------
     */
    target = ConvertToXSegs(max_wal_size_mb, wal_segment_size) as c_double
        / (1.0 + CheckPointCompletionTarget);

    /* round down */
    /*
     * (int) target: the GUCs' ranges keep it within int, but the hooks can
     * be given any double, so the conversion is the compiled C's.
     */
    CheckPointSegments = pg_sys::cconv::double_to_int_as_c(target);

    if CheckPointSegments < 1 {
        CheckPointSegments = 1;
    }
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_max_wal_size(newval: c_int, extra: *mut c_void) {
    max_wal_size_mb = newval;
    CalculateCheckpointSegments();
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_checkpoint_completion_target(newval: c_double, extra: *mut c_void) {
    CheckPointCompletionTarget = newval;
    CalculateCheckpointSegments();
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_wal_segment_size(
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    pg_func!(check_wal_segment_size);
    if !IsValidWalSegSize(*newval) {
        GUC_check_errdetail!("The WAL segment size must be a power of two between 1 MB and 1 GB.");
        return false;
    }

    true
}

/*
 * At a checkpoint, how many WAL segments to recycle as preallocated future
 * XLOG segments? Returns the highest segment that should be preallocated.
 */
unsafe fn XLOGfileslop(lastredoptr: XLogRecPtr) -> XLogSegNo {
    let minSegNo: XLogSegNo;
    let maxSegNo: XLogSegNo;
    let mut distance: c_double;
    let mut recycleSegNo: XLogSegNo;

    /*
     * Calculate the segment numbers that min_wal_size_mb and max_wal_size_mb
     * correspond to. Always recycle enough segments to meet the minimum, and
     * remove enough segments to stay below the maximum.
     */
    minSegNo = (lastredoptr / (wal_segment_size as uint64))
        .wrapping_add(ConvertToXSegs(min_wal_size_mb, wal_segment_size) as uint64)
        .wrapping_sub(1);
    maxSegNo = (lastredoptr / (wal_segment_size as uint64))
        .wrapping_add(ConvertToXSegs(max_wal_size_mb, wal_segment_size) as uint64)
        .wrapping_sub(1);

    /*
     * Between those limits, recycle enough segments to get us through to the
     * estimated end of next checkpoint.
     *
     * To estimate where the next checkpoint will finish, assume that the
     * system runs steadily consuming CheckPointDistanceEstimate bytes between
     * every checkpoint.
     */
    distance = (1.0 + CheckPointCompletionTarget) * CheckPointDistanceEstimate;
    /* add 10% for good measure. */
    distance *= 1.10;

    /*
     * (XLogSegNo) ceil(...): the quotient is not negative (an LSN and a
     * distance estimate of WAL bytes over the segment size) and below 2^64,
     * so the conversion is defined.
     */
    recycleSegNo =
        ceil((lastredoptr as c_double + distance) / wal_segment_size as c_double) as XLogSegNo;

    if recycleSegNo < minSegNo {
        recycleSegNo = minSegNo;
    }
    if recycleSegNo > maxSegNo {
        recycleSegNo = maxSegNo;
    }

    recycleSegNo
}

/*
 * Check whether we've consumed enough xlog space that a checkpoint is needed.
 *
 * new_segno indicates a log file that has just been filled up (or read
 * during recovery). We measure the distance from RedoRecPtr to new_segno
 * and see if that exceeds CheckPointSegments.
 *
 * Note: it is caller's responsibility that RedoRecPtr is up-to-date.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
pub unsafe extern "C" fn XLogCheckpointNeeded(new_segno: XLogSegNo) -> bool {
    let mut old_segno: XLogSegNo = 0; /* uninitialized in the C */

    XLByteToSeg(RedoRecPtr, &raw mut old_segno, wal_segment_size);

    if new_segno >= old_segno.wrapping_add(CheckPointSegments.wrapping_sub(1) as uint64) {
        return true;
    }
    false
}

/*
 * Write and/or fsync the log at least as far as WriteRqst indicates.
 *
 * If flexible == true, we don't have to write as far as WriteRqst, but
 * may stop at any convenient boundary (such as a cache or logfile boundary).
 * This option allows us to avoid uselessly issuing multiple writes when a
 * single one would do.
 *
 * Must be called with WALWriteLock held. WaitXLogInsertionsToFinish(WriteRqst)
 * must be called before grabbing the lock, to make sure the data is ready to
 * write.
 */
unsafe fn XLogWrite(WriteRqst: XLogwrtRqst, tli: TimeLineID, flexible: bool) {
    pg_func!(XLogWrite);
    let mut ispartialpage: bool;
    let mut last_iteration: bool;
    let mut finishing_seg: bool;
    let oldFlush: XLogRecPtr;
    let mut curridx: c_int;
    let mut npages: c_int;
    let mut startidx: c_int;
    let mut startoffset: uint32;

    /* We should always be inside a critical section here */
    Assert!(CritSectionCount > 0);

    /*
     * Update local LogwrtResult (caller probably did this already, but...)
     */
    RefreshXLogWriteResult(&raw mut LogwrtResult);
    oldFlush = LogwrtResult.Flush;

    /*
     * Since successive pages in the xlog cache are consecutively allocated,
     * we can usually gather multiple pages together and issue just one
     * write() call.  npages is the number of pages we have determined can be
     * written together; startidx is the cache block index of the first one,
     * and startoffset is the file offset at which it should go. The latter
     * two variables are only valid when npages > 0, but we must initialize
     * all of them to keep the compiler quiet.
     */
    npages = 0;
    startidx = 0;
    startoffset = 0;

    /*
     * Within the loop, curridx is the cache block index of the page to
     * consider writing.  Begin at the buffer containing the next unwritten
     * page, or last partially written page.
     */
    curridx = XLogRecPtrToBufIdx(LogwrtResult.Write) as c_int;

    while LogwrtResult.Write < WriteRqst.Write {
        /*
         * Make sure we're not ahead of the insert process.  This could happen
         * if we're passed a bogus WriteRqst.Write that is past the end of the
         * last page that's been initialized by AdvanceXLInsertBuffer.
         */
        let EndPtr: XLogRecPtr = pg_atomic_read_u64((*XLogCtl).xlblocks.offset(curridx as isize));

        if LogwrtResult.Write >= EndPtr {
            elog!(
                PANIC,
                "xlog write request %X/%08X is past end of log %X/%08X",
                /* LSN_FORMAT_ARGS(LogwrtResult.Write) */
                (LogwrtResult.Write >> 32) as uint32,
                LogwrtResult.Write as uint32,
                /* LSN_FORMAT_ARGS(EndPtr) */
                (EndPtr >> 32) as uint32,
                EndPtr as uint32
            );
        }

        /* Advance LogwrtResult.Write to end of current buffer page */
        LogwrtResult.Write = EndPtr;
        ispartialpage = WriteRqst.Write < LogwrtResult.Write;

        if !XLByteInPrevSeg(LogwrtResult.Write, openLogSegNo, wal_segment_size) {
            /*
             * Switch to new logfile segment.  We cannot have any pending
             * pages here (since we dump what we have at segment end).
             */
            Assert!(npages == 0);
            if openLogFile >= 0 {
                XLogFileClose();
            }
            XLByteToPrevSeg(LogwrtResult.Write, &raw mut openLogSegNo, wal_segment_size);
            openLogTLI = tli;

            /* create/use new log file */
            openLogFile = XLogFileInit(openLogSegNo, tli);
            ReserveExternalFD();
        }

        /* Make sure we have the current logfile open */
        if openLogFile < 0 {
            XLByteToPrevSeg(LogwrtResult.Write, &raw mut openLogSegNo, wal_segment_size);
            openLogTLI = tli;
            openLogFile = XLogFileOpen(openLogSegNo, tli);
            ReserveExternalFD();
        }

        /* Add current page to the set of pending pages-to-dump */
        if npages == 0 {
            /* first of group */
            startidx = curridx;
            startoffset = XLogSegmentOffset(
                LogwrtResult.Write.wrapping_sub(XLOG_BLCKSZ as uint64),
                wal_segment_size,
            ) as uint32;
        }
        /* (npages counts buffer pages: at most XLogCacheBlck + 1) */
        npages += 1;

        /*
         * Dump the set if this will be the last loop iteration, or if we are
         * at the last page of the cache area (since the next page won't be
         * contiguous in memory), or if we are at the end of the logfile
         * segment.
         */
        last_iteration = WriteRqst.Write <= LogwrtResult.Write;

        /*
         * (npages * XLOG_BLCKSZ in int: npages is at most the number of WAL
         * buffers, whose total size the GUC keeps below INT_MAX)
         */
        finishing_seg = !ispartialpage
            && (startoffset.wrapping_add((npages * XLOG_BLCKSZ) as uint32))
                >= wal_segment_size as uint32;

        if last_iteration || curridx == (*XLogCtl).XLogCacheBlck || finishing_seg {
            let mut from: *mut c_char;
            let nbytes: Size;
            let mut nleft: Size;
            let mut written: isize;
            let mut start: instr_time;

            /* OK to write the page(s) */
            from = (*XLogCtl)
                .pages
                .add((startidx as Size).wrapping_mul(XLOG_BLCKSZ as Size));
            nbytes = (npages as Size).wrapping_mul(XLOG_BLCKSZ as Size);
            nleft = nbytes;
            loop {
                *errno() = 0;

                /*
                 * Measure I/O timing to write WAL data, for pg_stat_io.
                 */
                start = pgstat_prepare_io_time(track_wal_io_timing);

                pgstat_report_wait_start(WAIT_EVENT_WAL_WRITE);
                written = pg_pwrite(
                    openLogFile,
                    from as *const c_void,
                    nleft,
                    startoffset as off_t,
                );
                pgstat_report_wait_end();

                if written <= 0 {
                    let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
                    let save_errno: c_int;

                    if *errno() == EINTR {
                        /* continue: the C's do-while tests nleft > 0 */
                        if nleft > 0 {
                            continue;
                        }
                        break;
                    }

                    save_errno = *errno();
                    XLogFileName(xlogfname.as_mut_ptr(), tli, openLogSegNo, wal_segment_size);
                    *errno() = save_errno;
                    ereport!(
                        PANIC,
                        errcode_for_file_access(),
                        errmsg!(
                            "could not write to log file \"%s\" at offset %u, length %zu: %m",
                            xlogfname.as_ptr(),
                            startoffset,
                            nleft
                        )
                    );
                }

                pgstat_count_io_op_time(
                    IOOBJECT_WAL,
                    IOCONTEXT_NORMAL,
                    IOOP_WRITE,
                    start,
                    1,
                    written as uint64,
                );
                nleft = nleft.wrapping_sub(written as Size);
                from = from.offset(written);
                startoffset = (startoffset as isize).wrapping_add(written) as uint32;
                if nleft == 0 {
                    break;
                }
            }

            npages = 0;

            /*
             * If we just wrote the whole last page of a logfile segment,
             * fsync the segment immediately.  This avoids having to go back
             * and re-open prior segments when an fsync request comes along
             * later. Doing it here ensures that one and only one backend will
             * perform this fsync.
             *
             * This is also the right place to notify the Archiver that the
             * segment is ready to copy to archival storage, and to update the
             * timer for archive_timeout, and to signal for a checkpoint if
             * too many logfile segments have been used since the last
             * checkpoint.
             */
            if finishing_seg {
                issue_xlog_fsync(openLogFile, openLogSegNo, tli);

                /* signal that we need to wakeup walsenders later */
                WalSndWakeupRequest();

                LogwrtResult.Flush = LogwrtResult.Write; /* end of page */

                if XLogArchivingActive() {
                    XLogArchiveNotifySeg(openLogSegNo, tli);
                }

                (*XLogCtl).lastSegSwitchTime = time(null_mut()) as pg_time_t;
                (*XLogCtl).lastSegSwitchLSN = LogwrtResult.Flush;

                /*
                 * Request a checkpoint if we've consumed too much xlog since
                 * the last one.  For speed, we first check using the local
                 * copy of RedoRecPtr, which might be out of date; if it looks
                 * like a checkpoint is needed, forcibly update RedoRecPtr and
                 * recheck.
                 */
                if IsUnderPostmaster && XLogCheckpointNeeded(openLogSegNo) {
                    let _ = GetRedoRecPtr();
                    if XLogCheckpointNeeded(openLogSegNo) {
                        RequestCheckpoint(CHECKPOINT_CAUSE_XLOG);
                    }
                }
            }
        }

        if ispartialpage {
            /* Only asked to write a partial page */
            LogwrtResult.Write = WriteRqst.Write;
            break;
        }
        curridx = NextBufIdx(curridx);

        /* If flexible, break out of loop as soon as we wrote something */
        if flexible && npages == 0 {
            break;
        }
    }

    Assert!(npages == 0);

    /*
     * If asked to flush, do so
     */
    if LogwrtResult.Flush < WriteRqst.Flush && LogwrtResult.Flush < LogwrtResult.Write {
        /*
         * Could get here without iterating above loop, in which case we might
         * have no open file or the wrong one.  However, we do not need to
         * fsync more than one file.
         */
        if wal_sync_method != WAL_SYNC_METHOD_OPEN as c_int
            && wal_sync_method != WAL_SYNC_METHOD_OPEN_DSYNC as c_int
        {
            if openLogFile >= 0
                && !XLByteInPrevSeg(LogwrtResult.Write, openLogSegNo, wal_segment_size)
            {
                XLogFileClose();
            }
            if openLogFile < 0 {
                XLByteToPrevSeg(LogwrtResult.Write, &raw mut openLogSegNo, wal_segment_size);
                openLogTLI = tli;
                openLogFile = XLogFileOpen(openLogSegNo, tli);
                ReserveExternalFD();
            }

            issue_xlog_fsync(openLogFile, openLogSegNo, tli);
        }

        /* signal that we need to wakeup walsenders later */
        WalSndWakeupRequest();

        LogwrtResult.Flush = LogwrtResult.Write;
    }

    /*
     * Update shared-memory status
     *
     * We make sure that the shared 'request' values do not fall behind the
     * 'result' values.  This is not absolutely essential, but it saves some
     * code in a couple of places.
     */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    if (*XLogCtl).LogwrtRqst.Write < LogwrtResult.Write {
        (*XLogCtl).LogwrtRqst.Write = LogwrtResult.Write;
    }
    if (*XLogCtl).LogwrtRqst.Flush < LogwrtResult.Flush {
        (*XLogCtl).LogwrtRqst.Flush = LogwrtResult.Flush;
    }
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    /*
     * We write Write first, bar, then Flush.  When reading, the opposite must
     * be done (with a matching barrier in between), so that we always see a
     * Flush value that trails behind the Write value seen.
     */
    pg_atomic_write_u64(&raw mut (*XLogCtl).logWriteResult, LogwrtResult.Write);
    pg_write_barrier();
    pg_atomic_write_u64(&raw mut (*XLogCtl).logFlushResult, LogwrtResult.Flush);

    /* Defer notification until the caller has released its WAL locks. */
    if LogwrtResult.Flush > oldFlush {
        primaryFlushWakeupPending = true;
    }

    if ASSERT_CHECKING {
        let Flush: XLogRecPtr;
        let Write: XLogRecPtr;
        let Insert: XLogRecPtr;

        Flush = pg_atomic_read_u64(&raw mut (*XLogCtl).logFlushResult);
        pg_read_barrier();
        Write = pg_atomic_read_u64(&raw mut (*XLogCtl).logWriteResult);
        pg_read_barrier();
        Insert = pg_atomic_read_u64(&raw mut (*XLogCtl).logInsertResult);

        /* WAL written to disk is always ahead of WAL flushed */
        Assert!(Write >= Flush);

        /* WAL inserted to buffers is always ahead of WAL written */
        Assert!(Insert >= Write);
    }
}

/*
 * Record the LSN for an asynchronous transaction commit/abort
 * and nudge the WALWriter if there is work for it to do.
 * (This should not be called for synchronous commits.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogSetAsyncXactLSN(asyncXactLSN: XLogRecPtr) {
    let WriteRqstPtr: XLogRecPtr = asyncXactLSN;
    let sleeping: bool;
    let mut wakeup: bool = false;
    let prevAsyncXactLSN: XLogRecPtr;

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    sleeping = (*XLogCtl).WalWriterSleeping;
    prevAsyncXactLSN = (*XLogCtl).asyncXactLSN;
    if (*XLogCtl).asyncXactLSN < asyncXactLSN {
        (*XLogCtl).asyncXactLSN = asyncXactLSN;
    }
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    /*
     * If somebody else already called this function with a more aggressive
     * LSN, they will have done what we needed (and perhaps more).
     */
    if asyncXactLSN <= prevAsyncXactLSN {
        return;
    }

    /*
     * If the WALWriter is sleeping, kick it to make it come out of low-power
     * mode, so that this async commit will reach disk within the expected
     * amount of time.  Otherwise, determine whether it has enough WAL
     * available to flush, the same way that XLogBackgroundFlush() does.
     */
    if sleeping {
        wakeup = true;
    } else {
        let flushblocks: c_int;

        RefreshXLogWriteResult(&raw mut LogwrtResult);

        /* computed in uint64, then converted to int, as the C's assignment */
        flushblocks = (WriteRqstPtr / (XLOG_BLCKSZ as uint64))
            .wrapping_sub(LogwrtResult.Flush / (XLOG_BLCKSZ as uint64))
            as c_int;

        if WalWriterFlushAfter == 0 || flushblocks >= WalWriterFlushAfter {
            wakeup = true;
        }
    }

    if wakeup {
        let procglobal: *mut PROC_HDR = ProcGlobal; /* volatile PROC_HDR * in the C */
        let walwriterProc: ProcNumber =
            core::ptr::read_volatile(&raw const (*procglobal).walwriterProc);

        if walwriterProc != INVALID_PROC_NUMBER {
            SetLatch(&raw mut (*GetPGProcByNumber(walwriterProc)).procLatch);
        }
    }
}

/*
 * Record the LSN up to which we can remove WAL because it's not required by
 * any replication slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogSetReplicationSlotMinimumLSN(lsn: XLogRecPtr) {
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    (*XLogCtl).replicationSlotMinLSN = lsn;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);
}

/*
 * Return the oldest LSN we must retain to satisfy the needs of some
 * replication slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogGetReplicationSlotMinimumLSN() -> XLogRecPtr {
    let retval: XLogRecPtr;

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    retval = (*XLogCtl).replicationSlotMinLSN;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    retval
}

/*
 * Advance minRecoveryPoint in control file.
 *
 * If we crash during recovery, we must reach this point again before the
 * database is consistent.
 *
 * If 'force' is true, 'lsn' argument is ignored. Otherwise, minRecoveryPoint
 * is only updated if it's not already greater than or equal to 'lsn'.
 */
unsafe fn UpdateMinRecoveryPoint(lsn: XLogRecPtr, force: bool) {
    pg_func!(UpdateMinRecoveryPoint);
    /* Quick check using our local copy of the variable */
    if !updateMinRecoveryPoint || (!force && lsn <= LocalMinRecoveryPoint) {
        return;
    }

    /*
     * An invalid minRecoveryPoint means that we need to recover all the WAL,
     * i.e., we're doing crash recovery.  We never modify the control file's
     * value in that case, so we can short-circuit future checks here too. The
     * local values of minRecoveryPoint and minRecoveryPointTLI should not be
     * updated until crash recovery finishes.  We only do this for the startup
     * process as it should not update its own reference of minRecoveryPoint
     * until it has finished crash recovery to make sure that all WAL
     * available is replayed in this case.  This also saves from extra locks
     * taken on the control file from the startup process.
     */
    if !XLogRecPtrIsValid(LocalMinRecoveryPoint) && InRecovery {
        updateMinRecoveryPoint = false;
        return;
    }

    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);

    /* update local copy */
    LocalMinRecoveryPoint = (*ControlFile).minRecoveryPoint;

    if !XLogRecPtrIsValid(LocalMinRecoveryPoint) {
        updateMinRecoveryPoint = false;
    } else if force || LocalMinRecoveryPoint < lsn {
        let newMinRecoveryPoint: XLogRecPtr;
        let mut newMinRecoveryPointTLI: TimeLineID = 0; /* uninitialized in the C */

        /*
         * To avoid having to update the control file too often, we update it
         * all the way to the last record being replayed, even though 'lsn'
         * would suffice for correctness.  This also allows the 'force' case
         * to not need a valid 'lsn' value.
         *
         * Another important reason for doing it this way is that the passed
         * 'lsn' value could be bogus, i.e., past the end of available WAL, if
         * the caller got it from a corrupted heap page.  Accepting such a
         * value as the min recovery point would prevent us from coming up at
         * all.  Instead, we just log a warning and continue with recovery.
         * (See also the comments about corrupt LSNs in XLogFlush.)
         */
        newMinRecoveryPoint = GetCurrentReplayRecPtr(&raw mut newMinRecoveryPointTLI);
        if !force && newMinRecoveryPoint < lsn {
            elog!(
                WARNING,
                "xlog min recovery request %X/%08X is past current point %X/%08X",
                /* LSN_FORMAT_ARGS(lsn) */
                (lsn >> 32) as uint32,
                lsn as uint32,
                /* LSN_FORMAT_ARGS(newMinRecoveryPoint) */
                (newMinRecoveryPoint >> 32) as uint32,
                newMinRecoveryPoint as uint32
            );
        }

        /* update control file */
        if (*ControlFile).minRecoveryPoint < newMinRecoveryPoint {
            (*ControlFile).minRecoveryPoint = newMinRecoveryPoint;
            (*ControlFile).minRecoveryPointTLI = newMinRecoveryPointTLI;
            UpdateControlFile();
            LocalMinRecoveryPoint = newMinRecoveryPoint;

            ereport!(
                DEBUG2,
                errmsg_internal!(
                    "updated min recovery point to %X/%08X on timeline %u",
                    /* LSN_FORMAT_ARGS(newMinRecoveryPoint) */
                    (newMinRecoveryPoint >> 32) as uint32,
                    newMinRecoveryPoint as uint32,
                    newMinRecoveryPointTLI
                )
            );
        }
    }
    LWLockRelease(ControlFileLock());
}

/*
 * Ensure that all XLOG data through the given position is flushed to disk.
 *
 * NOTE: this differs from XLogWrite mainly in that the WALWriteLock is not
 * already held, and we try to avoid acquiring it if possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogFlush(record: XLogRecPtr) {
    pg_func!(XLogFlush);
    let mut WriteRqstPtr: XLogRecPtr;
    let mut WriteRqst: XLogwrtRqst = XLogwrtRqst { Write: 0, Flush: 0 }; /* uninitialized in the C */
    let insertTLI: TimeLineID = (*XLogCtl).InsertTimeLineID;

    /*
     * During REDO, we are reading not writing WAL.  Therefore, instead of
     * trying to flush the WAL, we should update minRecoveryPoint instead. We
     * test XLogInsertAllowed(), not InRecovery, because we need checkpointer
     * to act this way too, and because when it tries to write the
     * end-of-recovery checkpoint, it should indeed flush.
     */
    if !XLogInsertAllowed() {
        UpdateMinRecoveryPoint(record, false);
        return;
    }

    /* Quick exit if already known flushed */
    if record <= LogwrtResult.Flush {
        return;
    }

    #[cfg(WAL_DEBUG)]
    if XLOG_DEBUG {
        elog!(
            LOG,
            "xlog flush request %X/%08X; write %X/%08X; flush %X/%08X",
            /* LSN_FORMAT_ARGS(record) */
            (record >> 32) as uint32,
            record as uint32,
            /* LSN_FORMAT_ARGS(LogwrtResult.Write) */
            (LogwrtResult.Write >> 32) as uint32,
            LogwrtResult.Write as uint32,
            /* LSN_FORMAT_ARGS(LogwrtResult.Flush) */
            (LogwrtResult.Flush >> 32) as uint32,
            LogwrtResult.Flush as uint32
        );
    }

    START_CRIT_SECTION();

    /*
     * Since fsync is usually a horribly expensive operation, we try to
     * piggyback as much data as we can on each fsync: if we see any more data
     * entered into the xlog buffer, we'll write and fsync that too, so that
     * the final value of LogwrtResult.Flush is as large as possible. This
     * gives us some chance of avoiding another fsync immediately after.
     */

    /* initialize to given target; may increase below */
    WriteRqstPtr = record;

    /*
     * Now wait until we get the write lock, or someone else does the flush
     * for us.
     */
    loop {
        let mut insertpos: XLogRecPtr;

        /* done already? */
        RefreshXLogWriteResult(&raw mut LogwrtResult);
        if record <= LogwrtResult.Flush {
            break;
        }

        /*
         * Before actually performing the write, wait for all in-flight
         * insertions to the pages we're about to write to finish.
         */
        SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
        if WriteRqstPtr < (*XLogCtl).LogwrtRqst.Write {
            WriteRqstPtr = (*XLogCtl).LogwrtRqst.Write;
        }
        SpinLockRelease(&raw mut (*XLogCtl).info_lck);
        insertpos = WaitXLogInsertionsToFinish(WriteRqstPtr);

        /*
         * Try to get the write lock. If we can't get it immediately, wait
         * until it's released, and recheck if we still need to do the flush
         * or if the backend that held the lock did it for us already. This
         * helps to maintain a good rate of group committing when the system
         * is bottlenecked by the speed of fsyncing.
         */
        if !LWLockAcquireOrWait(WALWriteLock(), LW_EXCLUSIVE) {
            /*
             * The lock is now free, but we didn't acquire it yet. Before we
             * do, loop back to check if someone else flushed the record for
             * us already.
             */
            continue;
        }

        /* Got the lock; recheck whether request is satisfied */
        RefreshXLogWriteResult(&raw mut LogwrtResult);
        if record <= LogwrtResult.Flush {
            LWLockRelease(WALWriteLock());
            break;
        }

        /*
         * Sleep before flush! By adding a delay here, we may give further
         * backends the opportunity to join the backlog of group commit
         * followers; this can significantly improve transaction throughput,
         * at the risk of increasing transaction latency.
         *
         * We do not sleep if enableFsync is not turned on, nor if there are
         * fewer than CommitSiblings other backends with active transactions.
         */
        if CommitDelay > 0 && enableFsync && MinimumActiveBackends(CommitSiblings) {
            pgstat_report_wait_start(WAIT_EVENT_COMMIT_DELAY);
            pg_usleep(CommitDelay as c_long);
            pgstat_report_wait_end();

            /*
             * Re-check how far we can now flush the WAL. It's generally not
             * safe to call WaitXLogInsertionsToFinish while holding
             * WALWriteLock, because an in-progress insertion might need to
             * also grab WALWriteLock to make progress. But we know that all
             * the insertions up to insertpos have already finished, because
             * that's what the earlier WaitXLogInsertionsToFinish() returned.
             * We're only calling it again to allow insertpos to be moved
             * further forward, not to actually wait for anyone.
             */
            insertpos = WaitXLogInsertionsToFinish(insertpos);
        }

        /* try to write/flush later additions to XLOG as well */
        WriteRqst.Write = insertpos;
        WriteRqst.Flush = insertpos;

        XLogWrite(WriteRqst, insertTLI, false);

        LWLockRelease(WALWriteLock());
        /* done */
        break;
    }

    END_CRIT_SECTION();

    /* wake up walsenders now that we've released heavily contended locks */
    WalSndWakeupProcessRequests(true, !RecoveryInProgress());

    /*
     * Wake up processes waiting for primary flush LSN to reach current flush
     * position.
     */
    primaryFlushWakeupPending = false;
    WaitLSNWakeup(WAIT_LSN_TYPE_PRIMARY_FLUSH, LogwrtResult.Flush);

    /*
     * If we still haven't flushed to the request point then we have a
     * problem; most likely, the requested flush point is past end of XLOG.
     * This has been seen to occur when a disk page has a corrupted LSN.
     *
     * Formerly we treated this as a PANIC condition, but that hurts the
     * system's robustness rather than helping it: we do not want to take down
     * the whole system due to corruption on one data page.  In particular, if
     * the bad page is encountered again during recovery then we would be
     * unable to restart the database at all!  (This scenario actually
     * happened in the field several times with 7.1 releases.)	As of 8.4, bad
     * LSNs encountered during recovery are UpdateMinRecoveryPoint's problem;
     * the only time we can reach here during recovery is while flushing the
     * end-of-recovery checkpoint record, and we don't expect that to have a
     * bad LSN.
     *
     * Note that for calls from xact.c, the ERROR will be promoted to PANIC
     * since xact.c calls this routine inside a critical section.  However,
     * calls from bufmgr.c are not within critical sections and so we will not
     * force a restart for a bad LSN on a data page.
     */
    if LogwrtResult.Flush < record {
        elog!(
            ERROR,
            "xlog flush request %X/%08X is not satisfied --- flushed only to %X/%08X",
            /* LSN_FORMAT_ARGS(record) */
            (record >> 32) as uint32,
            record as uint32,
            /* LSN_FORMAT_ARGS(LogwrtResult.Flush) */
            (LogwrtResult.Flush >> 32) as uint32,
            LogwrtResult.Flush as uint32
        );
    }

    /*
     * Cross-check XLogNeedsFlush().  Some of the checks of XLogFlush() and
     * XLogNeedsFlush() are duplicated, and this assertion ensures that these
     * remain consistent.
     */
    Assert!(!XLogNeedsFlush(record));
}

/*
 * Write & flush xlog, but without specifying exactly where to.
 *
 * We normally write only completed blocks; but if there is nothing to do on
 * that basis, we check for unwritten async commits in the current incomplete
 * block, and write through the latest one of those.  Thus, if async commits
 * are not being used, we will write complete blocks only.
 *
 * If, based on the above, there's anything to write we do so immediately. But
 * to avoid calling fsync, fdatasync et. al. at a rate that'd impact
 * concurrent IO, we only flush WAL every wal_writer_delay ms, or if there's
 * more than wal_writer_flush_after unflushed blocks.
 *
 * We can guarantee that async commits reach disk after at most three
 * wal_writer_delay cycles. (When flushing complete blocks, we allow XLogWrite
 * to write "flexibly", meaning it can stop at the end of the buffer ring;
 * this makes a difference only with very high load or long wal_writer_delay,
 * but imposes one extra cycle for the worst case for async commits.)
 *
 * This routine is invoked periodically by the background walwriter process.
 *
 * Returns true if there was any work to do, even if we skipped flushing due
 * to wal_writer_delay/wal_writer_flush_after.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogBackgroundFlush() -> bool {
    pg_func!(XLogBackgroundFlush);
    let mut WriteRqst: XLogwrtRqst;
    let mut flexible: bool = true;
    static mut lastflush: TimestampTz = 0;
    let now: TimestampTz;
    let flushblocks: c_int;
    let insertTLI: TimeLineID;

    /* XLOG doesn't need flushing during recovery */
    if RecoveryInProgress() {
        return false;
    }

    /*
     * Since we're not in recovery, InsertTimeLineID is set and can't change,
     * so we can read it without a lock.
     */
    insertTLI = (*XLogCtl).InsertTimeLineID;

    /* read updated LogwrtRqst */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    WriteRqst = (*XLogCtl).LogwrtRqst;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    /* back off to last completed page boundary */
    WriteRqst.Write = WriteRqst
        .Write
        .wrapping_sub(WriteRqst.Write % (XLOG_BLCKSZ as uint64));

    /* if we have already flushed that far, consider async commit records */
    RefreshXLogWriteResult(&raw mut LogwrtResult);
    if WriteRqst.Write <= LogwrtResult.Flush {
        SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
        WriteRqst.Write = (*XLogCtl).asyncXactLSN;
        SpinLockRelease(&raw mut (*XLogCtl).info_lck);
        flexible = false; /* ensure it all gets written */
    }

    /*
     * If already known flushed, we're done. Just need to check if we are
     * holding an open file handle to a logfile that's no longer in use,
     * preventing the file from being deleted.
     */
    if WriteRqst.Write <= LogwrtResult.Flush {
        if openLogFile >= 0 {
            if !XLByteInPrevSeg(LogwrtResult.Write, openLogSegNo, wal_segment_size) {
                XLogFileClose();
            }
        }
        return false;
    }

    /*
     * Determine how far to flush WAL, based on the wal_writer_delay and
     * wal_writer_flush_after GUCs.
     *
     * Note that XLogSetAsyncXactLSN() performs similar calculation based on
     * wal_writer_flush_after, to decide when to wake us up.  Make sure the
     * logic is the same in both places if you change this.
     */
    now = GetCurrentTimestamp();
    /* computed in uint64, then converted to int, as the C's assignment */
    flushblocks = (WriteRqst.Write / (XLOG_BLCKSZ as uint64))
        .wrapping_sub(LogwrtResult.Flush / (XLOG_BLCKSZ as uint64)) as c_int;

    if WalWriterFlushAfter == 0 || lastflush == 0 {
        /* first call, or block based limits disabled */
        WriteRqst.Flush = WriteRqst.Write;
        lastflush = now;
    } else if TimestampDifferenceExceeds(lastflush, now, WalWriterDelay) {
        /*
         * Flush the writes at least every WalWriterDelay ms. This is
         * important to bound the amount of time it takes for an asynchronous
         * commit to hit disk.
         */
        WriteRqst.Flush = WriteRqst.Write;
        lastflush = now;
    } else if flushblocks >= WalWriterFlushAfter {
        /* exceeded wal_writer_flush_after blocks, flush */
        WriteRqst.Flush = WriteRqst.Write;
        lastflush = now;
    } else {
        /* no flushing, this time round */
        WriteRqst.Flush = InvalidXLogRecPtr as XLogRecPtr;
    }

    #[cfg(WAL_DEBUG)]
    if XLOG_DEBUG {
        elog!(
            LOG,
            "xlog bg flush request write %X/%08X; flush: %X/%08X, current is write %X/%08X; flush %X/%08X",
            /* LSN_FORMAT_ARGS(WriteRqst.Write) */
            (WriteRqst.Write >> 32) as uint32,
            WriteRqst.Write as uint32,
            /* LSN_FORMAT_ARGS(WriteRqst.Flush) */
            (WriteRqst.Flush >> 32) as uint32,
            WriteRqst.Flush as uint32,
            /* LSN_FORMAT_ARGS(LogwrtResult.Write) */
            (LogwrtResult.Write >> 32) as uint32,
            LogwrtResult.Write as uint32,
            /* LSN_FORMAT_ARGS(LogwrtResult.Flush) */
            (LogwrtResult.Flush >> 32) as uint32,
            LogwrtResult.Flush as uint32
        );
    }

    START_CRIT_SECTION();

    /* now wait for any in-progress insertions to finish and get write lock */
    WaitXLogInsertionsToFinish(WriteRqst.Write);
    LWLockAcquire(WALWriteLock(), LW_EXCLUSIVE);
    RefreshXLogWriteResult(&raw mut LogwrtResult);
    if WriteRqst.Write > LogwrtResult.Write || WriteRqst.Flush > LogwrtResult.Flush {
        XLogWrite(WriteRqst, insertTLI, flexible);
    }
    LWLockRelease(WALWriteLock());

    END_CRIT_SECTION();

    /* wake up walsenders now that we've released heavily contended locks */
    WalSndWakeupProcessRequests(true, !RecoveryInProgress());

    /*
     * Wake up processes waiting for primary flush LSN to reach current flush
     * position.
     */
    primaryFlushWakeupPending = false;
    WaitLSNWakeup(WAIT_LSN_TYPE_PRIMARY_FLUSH, LogwrtResult.Flush);

    /*
     * Great, done. To take some work off the critical path, try to initialize
     * as many of the no-longer-needed WAL buffers for future use as we can.
     */
    AdvanceXLInsertBuffer(InvalidXLogRecPtr as XLogRecPtr, insertTLI, true);

    /*
     * If we determined that we need to write data, but somebody else
     * wrote/flushed already, it should be considered as being active, to
     * avoid hibernating too early.
     */
    true
}

/*
 * Test whether XLOG data has been flushed up to (at least) the given
 * position, or whether the minimum recovery point has been updated past
 * the given position.
 *
 * Returns true if a flush is still needed, or if the minimum recovery point
 * must be updated.
 *
 * It is possible that someone else is already in the process of flushing
 * that far, or has updated the minimum recovery point up to the given
 * position.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C's if (...) return false; else return true; and if (...) return false; return true; */
pub unsafe extern "C" fn XLogNeedsFlush(record: XLogRecPtr) -> bool {
    /*
     * During recovery, we don't flush WAL but update minRecoveryPoint
     * instead. So "needs flush" is taken to mean whether minRecoveryPoint
     * would need to be updated.
     *
     * Using XLogInsertAllowed() rather than RecoveryInProgress() matters for
     * the case of an end-of-recovery checkpoint, where WAL data is flushed.
     * This check should be consistent with the one in XLogFlush().
     */
    if !XLogInsertAllowed() {
        /* Quick exit if already known to be updated or cannot be updated */
        if !updateMinRecoveryPoint || record <= LocalMinRecoveryPoint {
            return false;
        }

        /*
         * An invalid minRecoveryPoint means that we need to recover all the
         * WAL, i.e., we're doing crash recovery.  We never modify the control
         * file's value in that case, so we can short-circuit future checks
         * here too.  This triggers a quick exit path for the startup process,
         * which cannot update its local copy of minRecoveryPoint as long as
         * it has not replayed all WAL available when doing crash recovery.
         */
        if !XLogRecPtrIsValid(LocalMinRecoveryPoint) && InRecovery {
            updateMinRecoveryPoint = false;
            return false;
        }

        /*
         * Update local copy of minRecoveryPoint. But if the lock is busy,
         * just return a conservative guess.
         */
        if !LWLockConditionalAcquire(ControlFileLock(), LW_SHARED) {
            return true;
        }
        LocalMinRecoveryPoint = (*ControlFile).minRecoveryPoint;
        LWLockRelease(ControlFileLock());

        /*
         * Check minRecoveryPoint for any other process than the startup
         * process doing crash recovery, which should not update the control
         * file value if crash recovery is still running.
         */
        if !XLogRecPtrIsValid(LocalMinRecoveryPoint) {
            updateMinRecoveryPoint = false;
        }

        /* check again */
        if record <= LocalMinRecoveryPoint || !updateMinRecoveryPoint {
            return false;
        } else {
            return true;
        }
    }

    /* Quick exit if already known flushed */
    if record <= LogwrtResult.Flush {
        return false;
    }

    /* read LogwrtResult and update local state */
    RefreshXLogWriteResult(&raw mut LogwrtResult);

    /* check again */
    if record <= LogwrtResult.Flush {
        return false;
    }

    true
}

/*
 * Try to make a given XLOG file segment exist.
 *
 * logsegno: identify segment.
 *
 * *added: on return, true if this call raised the number of extant segments.
 *
 * path: on return, this char[MAXPGPATH] has the path to the logsegno file.
 *
 * Returns -1 or FD of opened file.  A -1 here is not an error; a caller
 * wanting an open segment should attempt to open "path", which usually will
 * succeed.  (This is weird, but it's efficient for the callers.)
 */
unsafe fn XLogFileInitInternal(
    logsegno: XLogSegNo,
    logtli: TimeLineID,
    added: *mut bool,
    path: *mut c_char,
) -> c_int {
    pg_func!(XLogFileInitInternal);
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut installed_segno: XLogSegNo;
    let max_segno: XLogSegNo;
    let mut fd: c_int;
    let mut save_errno: c_int;
    let mut open_flags: c_int = O_RDWR | O_CREAT | O_EXCL | PG_BINARY;
    let mut io_start: instr_time;

    Assert!(logtli != 0);

    XLogFilePath(path, logtli, logsegno, wal_segment_size);

    /*
     * Try to use existent file (checkpoint maker may have created it already)
     */
    *added = false;
    fd = BasicOpenFile(
        path,
        O_RDWR | PG_BINARY | O_CLOEXEC | get_sync_bit(wal_sync_method),
    );
    if fd < 0 {
        if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", path)
            );
        }
    } else {
        return fd;
    }

    /*
     * Initialize an empty (all zeroes) segment.  NOTE: it is possible that
     * another process is doing the same thing.  If so, we will end up
     * pre-creating an extra log segment.  That seems OK, and better than
     * holding the lock throughout this lengthy process.
     */
    elog!(DEBUG2, "creating and filling new WAL file");

    /* XLOGDIR "/xlogtemp.%d" */
    snprintf!(
        tmppath.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/xlogtemp.%d",
        getpid() as c_int
    );

    unlink(tmppath.as_ptr());

    if (io_direct_flags & IO_DIRECT_WAL_INIT) != 0 {
        /* (PG_O_DIRECT is an unsigned int on macOS: the same bits) */
        open_flags |= PG_O_DIRECT as c_int;
    }

    /* do not use get_sync_bit() here --- want to fsync only at end of fill */
    fd = BasicOpenFile(tmppath.as_ptr(), open_flags);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tmppath.as_ptr())
        );
    }

    /* Measure I/O timing when initializing segment */
    io_start = pgstat_prepare_io_time(track_wal_io_timing);

    pgstat_report_wait_start(WAIT_EVENT_WAL_INIT_WRITE);
    save_errno = 0;
    if wal_init_zero {
        let rc: isize;

        /*
         * Zero-fill the file.  With this setting, we do this the hard way to
         * ensure that all the file space has really been allocated.  On
         * platforms that allow "holes" in files, just seeking to the end
         * doesn't allocate intermediate space.  This way, we know that we
         * have all the space and (after the fsync below) that all the
         * indirect blocks are down on disk.  Therefore, fdatasync(2) or
         * O_DSYNC will be sufficient to sync future writes to the log file.
         */
        /* (the int wal_segment_size is converted to the size_t parameter) */
        rc = pg_pwrite_zeros(fd, wal_segment_size as usize, 0);

        if rc < 0 {
            save_errno = *errno();
        }
    } else {
        /*
         * Otherwise, seeking to the end and writing a solitary byte is
         * enough.
         */
        *errno() = 0;
        /* "\0": the one byte written is a zero, c"" points to one */
        if pg_pwrite(
            fd,
            c"".as_ptr().cast::<c_void>(),
            1,
            wal_segment_size.wrapping_sub(1) as off_t,
        ) != 1
        {
            /* if write didn't set errno, assume no disk space */
            save_errno = if *errno() != 0 { *errno() } else { ENOSPC };
        }
    }
    pgstat_report_wait_end();

    if save_errno != 0 {
        /*
         * If we fail to make the file, delete it to release disk space
         */
        unlink(tmppath.as_ptr());

        close(fd);

        *errno() = save_errno;

        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write to file \"%s\": %m", tmppath.as_ptr())
        );
    }

    /*
     * A full segment worth of data is written when using wal_init_zero. One
     * byte is written when not using it.
     */
    pgstat_count_io_op_time(
        IOOBJECT_WAL,
        IOCONTEXT_INIT,
        IOOP_WRITE,
        io_start,
        1,
        (if wal_init_zero { wal_segment_size } else { 1 }) as uint64,
    );

    /* Measure I/O timing when flushing segment */
    io_start = pgstat_prepare_io_time(track_wal_io_timing);

    pgstat_report_wait_start(WAIT_EVENT_WAL_INIT_SYNC);
    if pg_fsync(fd) != 0 {
        save_errno = *errno();
        close(fd);
        *errno() = save_errno;
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not fsync file \"%s\": %m", tmppath.as_ptr())
        );
    }
    pgstat_report_wait_end();

    pgstat_count_io_op_time(IOOBJECT_WAL, IOCONTEXT_INIT, IOOP_FSYNC, io_start, 1, 0);

    if close(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", tmppath.as_ptr())
        );
    }

    /*
     * Now move the segment into place with its final name.  Cope with
     * possibility that someone else has created the file while we were
     * filling ours: if so, use ours to pre-create a future log segment.
     */
    installed_segno = logsegno;

    /*
     * XXX: What should we use as max_segno? We used to use XLOGfileslop when
     * that was a constant, but that was always a bit dubious: normally, at a
     * checkpoint, XLOGfileslop was the offset from the checkpoint record, but
     * here, it was the offset from the insert location. We can't do the
     * normal XLOGfileslop calculation here because we don't have access to
     * the prior checkpoint's redo location. So somewhat arbitrarily, just use
     * CheckPointSegments.
     */
    /* (the int CheckPointSegments is converted to uint64) */
    max_segno = logsegno.wrapping_add(CheckPointSegments as uint64);
    if InstallXLogFileSegment(
        &raw mut installed_segno,
        tmppath.as_mut_ptr(),
        true,
        max_segno,
        logtli,
    ) {
        *added = true;
        elog!(DEBUG2, "done creating and filling new WAL file");
    } else {
        /*
         * No need for any more future segments, or InstallXLogFileSegment()
         * failed to rename the file into place. If the rename failed, a
         * caller opening the file may fail.
         */
        unlink(tmppath.as_ptr());
        elog!(DEBUG2, "abandoned new WAL file");
    }

    -1
}

/*
 * Create a new XLOG file segment, or open a pre-existing one.
 *
 * logsegno: identify segment to be created/opened.
 *
 * Returns FD of opened file.
 *
 * Note: errors here are ERROR not PANIC because we might or might not be
 * inside a critical section (eg, during checkpoint there is no reason to
 * take down the system on failure).  They will promote to PANIC if we are
 * in a critical section.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogFileInit(logsegno: XLogSegNo, logtli: TimeLineID) -> c_int {
    pg_func!(XLogFileInit);
    let mut ignore_added: bool = false;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut fd: c_int;

    Assert!(logtli != 0);

    fd = XLogFileInitInternal(logsegno, logtli, &raw mut ignore_added, path.as_mut_ptr());
    if fd >= 0 {
        return fd;
    }

    /* Now open original target segment (might not be file I just made) */
    fd = BasicOpenFile(
        path.as_ptr(),
        O_RDWR | PG_BINARY | O_CLOEXEC | get_sync_bit(wal_sync_method),
    );
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }
    fd
}

/*
 * Create a new XLOG file segment by copying a pre-existing one.
 *
 * destsegno: identify segment to be created.
 *
 * srcTLI, srcsegno: identify segment to be copied (could be from
 *		a different timeline)
 *
 * upto: how much of the source file to copy (the rest is filled with
 *		zeros)
 *
 * Currently this is only used during recovery, and so there are no locking
 * considerations.  But we should be just as tense as XLogFileInit to avoid
 * emplacing a bogus file.
 */
unsafe fn XLogFileCopy(
    destTLI: TimeLineID,
    mut destsegno: XLogSegNo,
    srcTLI: TimeLineID,
    srcsegno: XLogSegNo,
    upto: c_int,
) {
    pg_func!(XLogFileCopy);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    /*
     * uninitialized in the C; zeroed.  Every block written was first
     * cleared or filled by the read, for every upto the caller passes
     * (XLogInitNewTimeline() passes an offset above 0).
     */
    let mut buffer: PGAlignedXLogBlock = core::mem::zeroed();
    let srcfd: c_int;
    let fd: c_int;
    let mut nbytes: c_int;

    /*
     * Open the source file
     */
    XLogFilePath(path.as_mut_ptr(), srcTLI, srcsegno, wal_segment_size);
    srcfd = OpenTransientFile(path.as_ptr(), O_RDONLY | PG_BINARY);
    if srcfd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }

    /*
     * Copy into a temp file name.
     */
    /* XLOGDIR "/xlogtemp.%d" */
    snprintf!(
        tmppath.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/xlogtemp.%d",
        getpid() as c_int
    );

    unlink(tmppath.as_ptr());

    /* do not use get_sync_bit() here --- want to fsync only at end of fill */
    fd = OpenTransientFile(tmppath.as_ptr(), O_RDWR | O_CREAT | O_EXCL | PG_BINARY);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tmppath.as_ptr())
        );
    }

    /*
     * Do the data copying.
     */
    /*
     * for (nbytes = 0; nbytes < wal_segment_size; nbytes += sizeof(buffer)):
     * nbytes stays below wal_segment_size (at most 1 GB) plus one block.
     */
    nbytes = 0;
    while nbytes < wal_segment_size {
        let mut nread: c_int;

        nread = upto.wrapping_sub(nbytes);

        /*
         * The part that is not read from the source file is filled with
         * zeros.
         */
        /*
         * (int < size_t: nread is converted to size_t, so a negative nread,
         * past upto, does not clear the buffer, as in the C)
         */
        if (nread as usize) < size_of::<PGAlignedXLogBlock>() {
            memset(
                (&raw mut buffer.data).cast::<c_void>(),
                0,
                size_of::<PGAlignedXLogBlock>(),
            );
        }

        if nread > 0 {
            let r: c_int;

            if (nread as usize) > size_of::<PGAlignedXLogBlock>() {
                nread = size_of::<PGAlignedXLogBlock>() as c_int;
            }
            pgstat_report_wait_start(WAIT_EVENT_WAL_COPY_READ);
            /* (the ssize_t result is converted to int; nread to size_t) */
            r = read(
                srcfd,
                (&raw mut buffer.data).cast::<c_void>(),
                nread as usize,
            ) as c_int;
            if r != nread {
                if r < 0 {
                    ereport!(
                        ERROR,
                        errcode_for_file_access(),
                        errmsg!("could not read file \"%s\": %m", path.as_ptr())
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATA_CORRUPTED),
                        errmsg!(
                            "could not read file \"%s\": read %d of %zu",
                            path.as_ptr(),
                            r,
                            nread as Size
                        )
                    );
                }
            }
            pgstat_report_wait_end();
        }
        *errno() = 0;
        pgstat_report_wait_start(WAIT_EVENT_WAL_COPY_WRITE);
        if write(
            fd,
            (&raw const buffer.data).cast::<c_void>(),
            size_of::<PGAlignedXLogBlock>(),
        ) as c_int
            != size_of::<PGAlignedXLogBlock>() as c_int
        {
            let save_errno: c_int = *errno();

            /*
             * If we fail to make the file, delete it to release disk space
             */
            unlink(tmppath.as_ptr());
            /* if write didn't set errno, assume problem is no disk space */
            *errno() = if save_errno != 0 { save_errno } else { ENOSPC };

            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not write to file \"%s\": %m", tmppath.as_ptr())
            );
        }
        pgstat_report_wait_end();
        nbytes += size_of::<PGAlignedXLogBlock>() as c_int;
    }

    pgstat_report_wait_start(WAIT_EVENT_WAL_COPY_SYNC);
    if pg_fsync(fd) != 0 {
        ereport!(
            data_sync_elevel(ERROR),
            errcode_for_file_access(),
            errmsg!("could not fsync file \"%s\": %m", tmppath.as_ptr())
        );
    }
    pgstat_report_wait_end();

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", tmppath.as_ptr())
        );
    }

    if CloseTransientFile(srcfd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", path.as_ptr())
        );
    }

    /*
     * Now move the segment into place with its final name.
     */
    if !InstallXLogFileSegment(&raw mut destsegno, tmppath.as_mut_ptr(), false, 0, destTLI) {
        elog!(ERROR, "InstallXLogFileSegment should not have failed");
    }
}

/*
 * Install a new XLOG segment file as a current or future log segment.
 *
 * This is used both to install a newly-created segment (which has a temp
 * filename while it's being created) and to recycle an old segment.
 *
 * *segno: identify segment to install as (or first possible target).
 * When find_free is true, this is modified on return to indicate the
 * actual installation location or last segment searched.
 *
 * tmppath: initial name of file to install.  It will be renamed into place.
 *
 * find_free: if true, install the new segment at the first empty segno
 * number at or after the passed numbers.  If false, install the new segment
 * exactly where specified, deleting any existing segment file there.
 *
 * max_segno: maximum segment number to install the new file as.  Fail if no
 * free slot is found between *segno and max_segno. (Ignored when find_free
 * is false.)
 *
 * tli: The timeline on which the new segment should be installed.
 *
 * Returns true if the file was installed successfully.  false indicates that
 * max_segno limit was exceeded, the startup process has disabled this
 * function for now, or an error occurred while renaming the file into place.
 */
unsafe fn InstallXLogFileSegment(
    segno: *mut XLogSegNo,
    tmppath: *mut c_char,
    find_free: bool,
    max_segno: XLogSegNo,
    tli: TimeLineID,
) -> bool {
    pg_func!(InstallXLogFileSegment);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    Assert!(tli != 0);

    XLogFilePath(path.as_mut_ptr(), tli, *segno, wal_segment_size);

    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
    if !(*XLogCtl).InstallXLogFileSegmentActive {
        LWLockRelease(ControlFileLock());
        return false;
    }

    if !find_free {
        /* Force installation: get rid of any pre-existing segment file */
        durable_unlink(path.as_ptr(), DEBUG1);
    } else {
        /* Find a free slot to put it in */
        while stat(path.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
            if *segno >= max_segno {
                /* Failed to find a free slot within specified range */
                LWLockRelease(ControlFileLock());
                return false;
            }
            *segno = (*segno).wrapping_add(1);
            XLogFilePath(path.as_mut_ptr(), tli, *segno, wal_segment_size);
        }
    }

    Assert!(access(path.as_ptr(), F_OK) != 0 && *errno() == ENOENT);
    if durable_rename(tmppath, path.as_ptr(), LOG) != 0 {
        LWLockRelease(ControlFileLock());
        /* durable_rename already emitted log message */
        return false;
    }

    LWLockRelease(ControlFileLock());

    true
}

/*
 * Open a pre-existing logfile segment for writing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogFileOpen(segno: XLogSegNo, tli: TimeLineID) -> c_int {
    pg_func!(XLogFileOpen);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let fd: c_int;

    XLogFilePath(path.as_mut_ptr(), tli, segno, wal_segment_size);

    fd = BasicOpenFile(
        path.as_ptr(),
        O_RDWR | PG_BINARY | O_CLOEXEC | get_sync_bit(wal_sync_method),
    );
    if fd < 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }

    fd
}

/*
 * Close the current logfile segment for writing.
 */
unsafe fn XLogFileClose() {
    pg_func!(XLogFileClose);
    Assert!(openLogFile >= 0);

    /*
     * WAL segment files will not be re-read in normal operation, so we advise
     * the OS to release any cached pages.  But do not do so if WAL archiving
     * or streaming is active, because archiver and walsender process could
     * use the cache to read the WAL segment.
     */
    /* #if defined(USE_POSIX_FADVISE) && defined(POSIX_FADV_DONTNEED) */
    #[cfg(all(USE_POSIX_FADVISE, POSIX_FADV_DONTNEED))]
    if !XLogIsNeeded() && (io_direct_flags & IO_DIRECT_WAL) == 0 {
        posix_fadvise(openLogFile, 0, 0, POSIX_FADV_DONTNEED);
    }
    /* #endif */

    if close(openLogFile) != 0 {
        let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
        let save_errno: c_int = *errno();

        XLogFileName(
            xlogfname.as_mut_ptr(),
            openLogTLI,
            openLogSegNo,
            wal_segment_size,
        );
        *errno() = save_errno;
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", xlogfname.as_ptr())
        );
    }

    openLogFile = -1;
    ReleaseExternalFD();
}

/*
 * Preallocate log files beyond the specified log endpoint.
 *
 * XXX this is currently extremely conservative, since it forces only one
 * future log segment to exist, and even that only if we are 75% done with
 * the current one.  This is only appropriate for very low-WAL-volume systems.
 * High-volume systems will be OK once they've built up a sufficient set of
 * recycled log segments, but the startup transient is likely to include
 * a lot of segment creations by foreground processes, which is not so good.
 *
 * XLogFileInitInternal() can ereport(ERROR).  All known causes indicate big
 * trouble; for example, a full filesystem is one cause.  The checkpoint WAL
 * and/or ControlFile updates already completed.  If a RequestCheckpoint()
 * initiated the present checkpoint and an ERROR ends this function, the
 * command that called RequestCheckpoint() fails.  That's not ideal, but it's
 * not worth contorting more functions to use caller-specified elevel values.
 * (With or without RequestCheckpoint(), an ERROR forestalls some inessential
 * reporting and resource reclamation.)
 */
unsafe fn PreallocXlogFiles(endptr: XLogRecPtr, tli: TimeLineID) {
    let mut _logSegNo: XLogSegNo = 0;
    let lf: c_int;
    let mut added: bool = false;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let offset: uint64;

    if !(*XLogCtl).InstallXLogFileSegmentActive {
        return; /* unlocked check says no */
    }

    XLByteToPrevSeg(endptr, &raw mut _logSegNo, wal_segment_size);
    offset = XLogSegmentOffset(endptr.wrapping_sub(1), wal_segment_size);
    /*
     * (0.75 * wal_segment_size is a double below 2^30, converted to uint32,
     * then to uint64 for the comparison)
     */
    if offset >= ((0.75 * wal_segment_size as c_double) as uint32) as uint64 {
        _logSegNo = _logSegNo.wrapping_add(1);
        lf = XLogFileInitInternal(_logSegNo, tli, &raw mut added, path.as_mut_ptr());
        if lf >= 0 {
            close(lf);
        }
        if added {
            CheckpointStats.ckpt_segs_added = CheckpointStats.ckpt_segs_added.wrapping_add(1);
        }
    }
}

/*
 * Throws an error if the given log segment has already been removed or
 * recycled. The caller should only pass a segment that it knows to have
 * existed while the server has been running, as this function always
 * succeeds if no WAL segments have been removed since startup.
 * 'tli' is only used in the error message.
 *
 * Note: this function guarantees to keep errno unchanged on return.
 * This supports callers that use this to possibly deliver a better
 * error message about a missing file, while still being able to throw
 * a normal file-access error afterwards, if this does return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckXLogRemoved(segno: XLogSegNo, tli: TimeLineID) {
    pg_func!(CheckXLogRemoved);
    let save_errno: c_int = *errno();
    let lastRemovedSegNo: XLogSegNo;

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    lastRemovedSegNo = (*XLogCtl).lastRemovedSegNo;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    if segno <= lastRemovedSegNo {
        let mut filename: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

        XLogFileName(filename.as_mut_ptr(), tli, segno, wal_segment_size);
        *errno() = save_errno;
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "requested WAL segment %s has already been removed",
                filename.as_ptr()
            )
        );
    }
    *errno() = save_errno;
}

/*
 * Return the last WAL segment removed, or 0 if no segment has been removed
 * since startup.
 *
 * NB: the result can be out of date arbitrarily fast, the caller has to deal
 * with that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogGetLastRemovedSegno() -> XLogSegNo {
    let lastRemovedSegNo: XLogSegNo;

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    lastRemovedSegNo = (*XLogCtl).lastRemovedSegNo;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    lastRemovedSegNo
}

/*
 * Return the oldest WAL segment on the given TLI that still exists in
 * XLOGDIR, or 0 if none.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogGetOldestSegno(tli: TimeLineID) -> XLogSegNo {
    let xldir: *mut DIR;
    let mut xlde: *mut dirent;
    let mut oldest_segno: XLogSegNo = 0;

    xldir = AllocateDir(XLOGDIR.as_ptr());
    /* while ((xlde = ReadDir(xldir, XLOGDIR)) != NULL) */
    loop {
        xlde = ReadDir(xldir, XLOGDIR.as_ptr());
        if xlde.is_null() {
            break;
        }
        let mut file_tli: TimeLineID = 0;
        let mut file_segno: XLogSegNo = 0;

        /* Ignore files that are not XLOG segments. */
        if !IsXLogFileName((*xlde).d_name.as_ptr()) {
            continue;
        }

        /* Parse filename to get TLI and segno. */
        XLogFromFileName(
            (*xlde).d_name.as_ptr(),
            &raw mut file_tli,
            &raw mut file_segno,
            wal_segment_size,
        );

        /* Ignore anything that's not from the TLI of interest. */
        if tli != file_tli {
            continue;
        }

        /* If it's the oldest so far, update oldest_segno. */
        if oldest_segno == 0 || file_segno < oldest_segno {
            oldest_segno = file_segno;
        }
    }

    FreeDir(xldir);
    oldest_segno
}

/*
 * Update the last removed segno pointer in shared memory, to reflect that the
 * given XLOG file has been removed.
 */
unsafe fn UpdateLastRemovedPtr(filename: *mut c_char) {
    let mut tli: uint32 = 0;
    let mut segno: XLogSegNo = 0;

    XLogFromFileName(filename, &raw mut tli, &raw mut segno, wal_segment_size);

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    if segno > (*XLogCtl).lastRemovedSegNo {
        (*XLogCtl).lastRemovedSegNo = segno;
    }
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);
}

/*
 * Remove all temporary log files in pg_wal
 *
 * This is called at the beginning of recovery after a previous crash,
 * at a point where no other processes write fresh WAL data.
 */
unsafe fn RemoveTempXlogFiles() {
    pg_func!(RemoveTempXlogFiles);
    let xldir: *mut DIR;
    let mut xlde: *mut dirent;

    elog!(DEBUG2, "removing all temporary WAL segments");

    xldir = AllocateDir(XLOGDIR.as_ptr());
    /* while ((xlde = ReadDir(xldir, XLOGDIR)) != NULL) */
    loop {
        xlde = ReadDir(xldir, XLOGDIR.as_ptr());
        if xlde.is_null() {
            break;
        }
        let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        if strncmp((*xlde).d_name.as_ptr(), c"xlogtemp.".as_ptr(), 9) != 0 {
            continue;
        }

        /* XLOGDIR "/%s" */
        snprintf!(
            path.as_mut_ptr(),
            MAXPGPATH as usize,
            "pg_wal/%s",
            (*xlde).d_name.as_ptr()
        );
        unlink(path.as_ptr());
        elog!(
            DEBUG2,
            "removed temporary WAL segment \"%s\"",
            path.as_ptr()
        );
    }
    FreeDir(xldir);
}

/*
 * Recycle or remove all log files older or equal to passed segno.
 *
 * endptr is current (or recent) end of xlog, and lastredoptr is the
 * redo pointer of the last checkpoint. These are used to determine
 * whether we want to recycle rather than delete no-longer-wanted log files.
 *
 * insertTLI is the current timeline for XLOG insertion. Any recycled
 * segments should be reused for this timeline.
 */
unsafe fn RemoveOldXlogFiles(
    segno: XLogSegNo,
    lastredoptr: XLogRecPtr,
    endptr: XLogRecPtr,
    insertTLI: TimeLineID,
) {
    pg_func!(RemoveOldXlogFiles);
    let xldir: *mut DIR;
    let mut xlde: *mut dirent;
    let mut lastoff: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut endlogSegNo: XLogSegNo = 0;
    let recycleSegNo: XLogSegNo;

    /* Initialize info about where to try to recycle to */
    XLByteToSeg(endptr, &raw mut endlogSegNo, wal_segment_size);
    recycleSegNo = XLOGfileslop(lastredoptr);

    /*
     * Construct a filename of the last segment to be kept. The timeline ID
     * doesn't matter, we ignore that in the comparison. (During recovery,
     * InsertTimeLineID isn't set, so we can't use that.)
     */
    XLogFileName(lastoff.as_mut_ptr(), 0, segno, wal_segment_size);

    elog!(
        DEBUG2,
        "attempting to remove WAL segments older than log file %s",
        lastoff.as_ptr()
    );

    xldir = AllocateDir(XLOGDIR.as_ptr());

    /* while ((xlde = ReadDir(xldir, XLOGDIR)) != NULL) */
    loop {
        xlde = ReadDir(xldir, XLOGDIR.as_ptr());
        if xlde.is_null() {
            break;
        }
        /* Ignore files that are not XLOG segments */
        if !IsXLogFileName((*xlde).d_name.as_ptr())
            && !IsPartialXLogFileName((*xlde).d_name.as_ptr())
        {
            continue;
        }

        /*
         * We ignore the timeline part of the XLOG segment identifiers in
         * deciding whether a segment is still needed.  This ensures that we
         * won't prematurely remove a segment from a parent timeline. We could
         * probably be a little more proactive about removing segments of
         * non-parent timelines, but that would be a whole lot more
         * complicated.
         *
         * We use the alphanumeric sorting property of the filenames to decide
         * which ones are earlier than the lastoff segment.
         */
        if strcmp((*xlde).d_name.as_ptr().add(8), lastoff.as_ptr().add(8)) <= 0 {
            if XLogArchiveCheckDone((*xlde).d_name.as_ptr()) {
                /* Update the last removed location in shared memory first */
                UpdateLastRemovedPtr((*xlde).d_name.as_mut_ptr());

                RemoveXlogFile(xlde, recycleSegNo, &raw mut endlogSegNo, insertTLI);
            }
        }
    }

    FreeDir(xldir);
}

/*
 * Recycle or remove WAL files that are not part of the given timeline's
 * history.
 *
 * This is called during recovery, whenever we switch to follow a new
 * timeline, and at the end of recovery when we create a new timeline. We
 * wouldn't otherwise care about extra WAL files lying in pg_wal, but they
 * might be leftover pre-allocated or recycled WAL segments on the old timeline
 * that we haven't used yet, and contain garbage. If we just leave them in
 * pg_wal, they will eventually be archived, and we can't let that happen.
 * Files that belong to our timeline history are valid, because we have
 * successfully replayed them, but from others we can't be sure.
 *
 * 'switchpoint' is the current point in WAL where we switch to new timeline,
 * and 'newTLI' is the new timeline we switch to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveNonParentXlogFiles(switchpoint: XLogRecPtr, newTLI: TimeLineID) {
    pg_func!(RemoveNonParentXlogFiles);
    let xldir: *mut DIR;
    let mut xlde: *mut dirent;
    let mut switchseg: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut endLogSegNo: XLogSegNo = 0;
    let mut switchLogSegNo: XLogSegNo = 0;
    let recycleSegNo: XLogSegNo;

    /*
     * Initialize info about where to begin the work.  This will recycle,
     * somewhat arbitrarily, 10 future segments.
     */
    XLByteToPrevSeg(switchpoint, &raw mut switchLogSegNo, wal_segment_size);
    XLByteToSeg(switchpoint, &raw mut endLogSegNo, wal_segment_size);
    recycleSegNo = endLogSegNo.wrapping_add(10);

    /*
     * Construct a filename of the last segment to be kept.
     */
    XLogFileName(
        switchseg.as_mut_ptr(),
        newTLI,
        switchLogSegNo,
        wal_segment_size,
    );

    elog!(
        DEBUG2,
        "attempting to remove WAL segments newer than log file %s",
        switchseg.as_ptr()
    );

    xldir = AllocateDir(XLOGDIR.as_ptr());

    /* while ((xlde = ReadDir(xldir, XLOGDIR)) != NULL) */
    loop {
        xlde = ReadDir(xldir, XLOGDIR.as_ptr());
        if xlde.is_null() {
            break;
        }
        /* Ignore files that are not XLOG segments */
        if !IsXLogFileName((*xlde).d_name.as_ptr()) {
            continue;
        }

        /*
         * Remove files that are on a timeline older than the new one we're
         * switching to, but with a segment number >= the first segment on the
         * new timeline.
         */
        if strncmp((*xlde).d_name.as_ptr(), switchseg.as_ptr(), 8) < 0
            && strcmp((*xlde).d_name.as_ptr().add(8), switchseg.as_ptr().add(8)) > 0
        {
            /*
             * If the file has already been marked as .ready, however, don't
             * remove it yet. It should be OK to remove it - files that are
             * not part of our timeline history are not required for recovery
             * - but seems safer to let them be archived and removed later.
             */
            if !XLogArchiveIsReady((*xlde).d_name.as_ptr()) {
                RemoveXlogFile(xlde, recycleSegNo, &raw mut endLogSegNo, newTLI);
            }
        }
    }

    FreeDir(xldir);
}

/*
 * Recycle or remove a log file that's no longer needed.
 *
 * segment_de is the dirent structure of the segment to recycle or remove.
 * recycleSegNo is the segment number to recycle up to.  endlogSegNo is
 * the segment number of the current (or recent) end of WAL.
 *
 * endlogSegNo gets incremented if the segment is recycled so as it is not
 * checked again with future callers of this function.
 *
 * insertTLI is the current timeline for XLOG insertion. Any recycled segments
 * should be used for this timeline.
 */
unsafe fn RemoveXlogFile(
    segment_de: *const dirent,
    recycleSegNo: XLogSegNo,
    endlogSegNo: *mut XLogSegNo,
    insertTLI: TimeLineID,
) {
    pg_func!(RemoveXlogFile);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    /* #ifdef WIN32 */
    #[cfg(windows)]
    let mut newpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    /* #endif */
    let segname: *const c_char = (*segment_de).d_name.as_ptr();

    /* XLOGDIR "/%s" */
    snprintf!(path.as_mut_ptr(), MAXPGPATH as usize, "pg_wal/%s", segname);

    /*
     * Before deleting the file, see if it can be recycled as a future log
     * segment. Only recycle normal files, because we don't want to recycle
     * symbolic links pointing to a separate archive directory.
     */
    if wal_recycle
        && *endlogSegNo <= recycleSegNo
        && (*XLogCtl).InstallXLogFileSegmentActive /* callee rechecks this */
        && get_dirent_type(path.as_ptr(), segment_de, false, DEBUG2) == PGFILETYPE_REG
        && InstallXLogFileSegment(endlogSegNo, path.as_mut_ptr(), true, recycleSegNo, insertTLI)
    {
        ereport!(
            DEBUG2,
            errmsg_internal!("recycled write-ahead log file \"%s\"", segname)
        );
        CheckpointStats.ckpt_segs_recycled = CheckpointStats.ckpt_segs_recycled.wrapping_add(1);
        /* Needn't recheck that slot on future iterations */
        *endlogSegNo = (*endlogSegNo).wrapping_add(1);
    } else {
        /* No need for any more future segments, or recycling failed ... */
        let rc: c_int;

        ereport!(
            DEBUG2,
            errmsg_internal!("removing write-ahead log file \"%s\"", segname)
        );

        /* #ifdef WIN32 */
        #[cfg(windows)]
        {
            /*
             * On Windows, if another process (e.g another backend) holds the file
             * open in FILE_SHARE_DELETE mode, unlink will succeed, but the file
             * will still show up in directory listing until the last handle is
             * closed. To avoid confusing the lingering deleted file for a live
             * WAL file that needs to be archived, rename it before deleting it.
             *
             * If another process holds the file open without FILE_SHARE_DELETE
             * flag, rename will fail. We'll try again at the next checkpoint.
             */
            snprintf!(
                newpath.as_mut_ptr(),
                MAXPGPATH as usize,
                "%s.deleted",
                path.as_ptr()
            );
            if rename(path.as_ptr(), newpath.as_ptr()) != 0 {
                ereport!(
                    LOG,
                    errcode_for_file_access(),
                    errmsg!("could not rename file \"%s\": %m", path.as_ptr())
                );
                return;
            }
            rc = durable_unlink(newpath.as_ptr(), LOG);
        }
        /* #else */
        #[cfg(not(windows))]
        {
            rc = durable_unlink(path.as_ptr(), LOG);
        }
        /* #endif */
        if rc != 0 {
            /* Message already logged by durable_unlink() */
            return;
        }
        CheckpointStats.ckpt_segs_removed = CheckpointStats.ckpt_segs_removed.wrapping_add(1);
    }

    XLogArchiveCleanup(segname);
}

/*
 * Verify whether pg_wal, pg_wal/archive_status, and pg_wal/summaries exist.
 * If the latter do not exist, recreate them.
 *
 * It is not the goal of this function to verify the contents of these
 * directories, but to help in cases where someone has performed a cluster
 * copy for PITR purposes but omitted pg_wal from the copy.
 *
 * We could also recreate pg_wal if it doesn't exist, but a deliberate
 * policy decision was made not to.  It is fairly common for pg_wal to be
 * a symlink, and if that was the DBA's intent then automatically making a
 * plain directory would result in degraded performance with no notice.
 */
unsafe fn ValidateXLOGDirectoryStructure() {
    pg_func!(ValidateXLOGDirectoryStructure);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    /* Check for pg_wal; if it doesn't exist, error out */
    if stat(XLOGDIR.as_ptr(), stat_buf.as_mut_ptr()) != 0
        || S_ISDIR((*stat_buf.as_ptr()).st_mode) == 0
    {
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!(
                "required WAL directory \"%s\" does not exist",
                XLOGDIR.as_ptr()
            )
        );
    }

    /* Check for archive_status */
    /* XLOGDIR "/archive_status" */
    snprintf!(
        path.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/archive_status"
    );
    if stat(path.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        /* Check for weird cases where it exists but isn't a directory */
        if S_ISDIR((*stat_buf.as_ptr()).st_mode) == 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!(
                    "required WAL directory \"%s\" does not exist",
                    path.as_ptr()
                )
            );
        }
    } else {
        ereport!(
            LOG,
            errmsg!("creating missing WAL directory \"%s\"", path.as_ptr())
        );
        if MakePGDirectory(path.as_ptr()) < 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!(
                    "could not create missing directory \"%s\": %m",
                    path.as_ptr()
                )
            );
        }
    }

    /* Check for summaries */
    /* XLOGDIR "/summaries" */
    snprintf!(path.as_mut_ptr(), MAXPGPATH as usize, "pg_wal/summaries");
    if stat(path.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        /* Check for weird cases where it exists but isn't a directory */
        if S_ISDIR((*stat_buf.as_ptr()).st_mode) == 0 {
            ereport!(
                FATAL,
                errmsg!(
                    "required WAL directory \"%s\" does not exist",
                    path.as_ptr()
                )
            );
        }
    } else {
        ereport!(
            LOG,
            errmsg!("creating missing WAL directory \"%s\"", path.as_ptr())
        );
        if MakePGDirectory(path.as_ptr()) < 0 {
            ereport!(
                FATAL,
                errmsg!(
                    "could not create missing directory \"%s\": %m",
                    path.as_ptr()
                )
            );
        }
    }
}

/*
 * Remove previous backup history files.  This also retries creation of
 * .ready files for any backup history files for which XLogArchiveNotify
 * failed earlier.
 */
unsafe fn CleanupBackupHistory() {
    pg_func!(CleanupBackupHistory);
    let xldir: *mut DIR;
    let mut xlde: *mut dirent;
    /* char path[MAXPGPATH + sizeof(XLOGDIR)]: sizeof counts the NUL */
    let mut path: [c_char; MAXPGPATH as usize + XLOGDIR.count_bytes() + 1] =
        [0; MAXPGPATH as usize + XLOGDIR.count_bytes() + 1];

    xldir = AllocateDir(XLOGDIR.as_ptr());

    /* while ((xlde = ReadDir(xldir, XLOGDIR)) != NULL) */
    loop {
        xlde = ReadDir(xldir, XLOGDIR.as_ptr());
        if xlde.is_null() {
            break;
        }
        if IsBackupHistoryFileName((*xlde).d_name.as_ptr()) {
            if XLogArchiveCheckDone((*xlde).d_name.as_ptr()) {
                elog!(
                    DEBUG2,
                    "removing WAL backup history file \"%s\"",
                    (*xlde).d_name.as_ptr()
                );
                /* XLOGDIR "/%s" */
                snprintf!(
                    path.as_mut_ptr(),
                    size_of_val(&path),
                    "pg_wal/%s",
                    (*xlde).d_name.as_ptr()
                );
                unlink(path.as_ptr());
                XLogArchiveCleanup((*xlde).d_name.as_ptr());
            }
        }
    }

    FreeDir(xldir);
}

/*
 * I/O routines for pg_control
 *
 * *ControlFile is a buffer in shared memory that holds an image of the
 * contents of pg_control.  WriteControlFile() initializes pg_control
 * given a preloaded buffer, ReadControlFile() loads the buffer from
 * the pg_control file (during postmaster or standalone-backend startup),
 * and UpdateControlFile() rewrites pg_control after we modify xlog state.
 * InitControlFile() fills the buffer with initial values.
 *
 * For simplicity, WriteControlFile() initializes the fields of pg_control
 * that are related to checking backend/database compatibility, and
 * ReadControlFile() verifies they are correct.  We could split out the
 * I/O and compatibility-check functions, but there seems no need currently.
 */

unsafe fn InitControlFile(sysidentifier: uint64, data_checksum_version: uint32) {
    pg_func!(InitControlFile);
    let mut mock_auth_nonce: [c_char; MOCK_AUTH_NONCE_LEN as usize] =
        [0; MOCK_AUTH_NONCE_LEN as usize];

    /*
     * Generate a random nonce. This is used for authentication requests that
     * will fail because the user does not exist. The nonce is used to create
     * a genuine-looking password challenge for the non-existent user, in lieu
     * of an actual stored password.
     */
    if !pg_strong_random(
        mock_auth_nonce.as_mut_ptr().cast::<c_void>(),
        MOCK_AUTH_NONCE_LEN as usize,
    ) {
        ereport!(
            PANIC,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!("could not generate secret authorization token")
        );
    }

    memset(
        ControlFile.cast::<c_void>(),
        0,
        size_of::<ControlFileData>(),
    );
    /* Initialize pg_control status fields */
    (*ControlFile).system_identifier = sysidentifier;
    memcpy(
        (&raw mut (*ControlFile).mock_authentication_nonce).cast::<c_void>(),
        mock_auth_nonce.as_ptr().cast::<c_void>(),
        MOCK_AUTH_NONCE_LEN as usize,
    );
    (*ControlFile).state = DB_SHUTDOWNED;
    (*ControlFile).unloggedLSN = FirstNormalUnloggedLSN;

    /* Set important parameter values for use when replaying WAL */
    (*ControlFile).MaxConnections = MaxConnections;
    (*ControlFile).max_worker_processes = max_worker_processes;
    (*ControlFile).max_wal_senders = max_wal_senders;
    (*ControlFile).max_prepared_xacts = max_prepared_xacts;
    (*ControlFile).max_locks_per_xact = max_locks_per_xact;
    (*ControlFile).wal_level = wal_level;
    (*ControlFile).wal_log_hints = wal_log_hints;
    (*ControlFile).track_commit_timestamp = track_commit_timestamp;
    (*ControlFile).data_checksum_version = data_checksum_version;
    (*ControlFile).data_checksum_version_init = data_checksum_version;
}

unsafe fn WriteControlFile() {
    pg_func!(WriteControlFile);
    let fd: c_int;
    let mut buffer: [c_char; PG_CONTROL_FILE_SIZE as usize] = [0; PG_CONTROL_FILE_SIZE as usize]; /* need not be aligned */

    /*
     * Initialize version and compatibility-check fields
     */
    /* (the int constants are converted to the uint32 fields) */
    (*ControlFile).pg_control_version = PG_CONTROL_VERSION as uint32;
    (*ControlFile).catalog_version_no = CATALOG_VERSION_NO as uint32;

    (*ControlFile).maxAlign = MAXIMUM_ALIGNOF as uint32;
    (*ControlFile).floatFormat = FLOATFORMAT_VALUE;

    (*ControlFile).blcksz = BLCKSZ as uint32;
    (*ControlFile).relseg_size = RELSEG_SIZE as uint32;
    (*ControlFile).slru_pages_per_segment = SLRU_PAGES_PER_SEGMENT as uint32;
    (*ControlFile).xlog_blcksz = XLOG_BLCKSZ as uint32;
    (*ControlFile).xlog_seg_size = wal_segment_size as uint32;

    (*ControlFile).nameDataLen = NAMEDATALEN as uint32;
    (*ControlFile).indexMaxKeys = INDEX_MAX_KEYS as uint32;

    /* (TOAST_MAX_CHUNK_SIZE is a size_t) */
    (*ControlFile).toast_max_chunk_size = TOAST_MAX_CHUNK_SIZE as uint32;
    (*ControlFile).loblksize = LOBLKSIZE as uint32;

    (*ControlFile).float8ByVal = true; /* vestigial */

    /*
     * Initialize the default 'char' signedness.
     *
     * The signedness of the char type is implementation-defined. For instance
     * on x86 architecture CPUs, the char data type is typically treated as
     * signed by default, whereas on aarch architecture CPUs, it is typically
     * treated as unsigned by default. In v17 or earlier, we accidentally let
     * C implementation signedness affect persistent data. This led to
     * inconsistent results when comparing char data across different
     * platforms.
     *
     * This flag can be used as a hint to ensure consistent behavior for
     * pre-v18 data files that store data sorted by the 'char' type on disk,
     * especially in cross-platform replication scenarios.
     *
     * Newly created database clusters unconditionally set the default char
     * signedness to true. pg_upgrade changes this flag for clusters that were
     * initialized on signedness=false platforms. As a result,
     * signedness=false setting will become rare over time. If we had known
     * about this problem during the last development cycle that forced initdb
     * (v8.3), we would have made all clusters signed or all clusters
     * unsigned. Making pg_upgrade the only source of signedness=false will
     * cause the population of database clusters to converge toward that
     * retrospective ideal.
     */
    (*ControlFile).default_char_signedness = true;

    /* Contents are protected with a CRC */
    INIT_CRC32C(&raw mut (*ControlFile).crc);
    COMP_CRC32C(
        &raw mut (*ControlFile).crc,
        ControlFile,
        offset_of!(ControlFileData, crc),
    );
    FIN_CRC32C(&raw mut (*ControlFile).crc);

    /*
     * We write out PG_CONTROL_FILE_SIZE bytes into pg_control, zero-padding
     * the excess over sizeof(ControlFileData).  This reduces the odds of
     * premature-EOF errors when reading pg_control.  We'll still fail when we
     * check the contents of the file, but hopefully with a more specific
     * error than "couldn't read pg_control".
     */
    memset(
        buffer.as_mut_ptr().cast::<c_void>(),
        0,
        PG_CONTROL_FILE_SIZE as usize,
    );
    memcpy(
        buffer.as_mut_ptr().cast::<c_void>(),
        ControlFile.cast::<c_void>(),
        size_of::<ControlFileData>(),
    );

    fd = BasicOpenFile(
        XLOG_CONTROL_FILE.as_ptr(),
        O_RDWR | O_CREAT | O_EXCL | PG_BINARY,
    );
    if fd < 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!(
                "could not create file \"%s\": %m",
                XLOG_CONTROL_FILE.as_ptr()
            )
        );
    }

    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_CONTROL_FILE_WRITE);
    if write(
        fd,
        buffer.as_ptr().cast::<c_void>(),
        PG_CONTROL_FILE_SIZE as usize,
    ) != PG_CONTROL_FILE_SIZE as isize
    {
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!(
                "could not write to file \"%s\": %m",
                XLOG_CONTROL_FILE.as_ptr()
            )
        );
    }
    pgstat_report_wait_end();

    pgstat_report_wait_start(WAIT_EVENT_CONTROL_FILE_SYNC);
    if pg_fsync(fd) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!(
                "could not fsync file \"%s\": %m",
                XLOG_CONTROL_FILE.as_ptr()
            )
        );
    }
    pgstat_report_wait_end();

    if close(fd) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!(
                "could not close file \"%s\": %m",
                XLOG_CONTROL_FILE.as_ptr()
            )
        );
    }
}

unsafe fn ReadControlFile() {
    pg_func!(ReadControlFile);
    let mut crc: pg_crc32c = 0;
    let fd: c_int;
    let mut wal_segsz_str: [c_char; 20] = [0; 20];
    let r: c_int;

    /*
     * Read data...
     */
    fd = BasicOpenFile(XLOG_CONTROL_FILE.as_ptr(), O_RDWR | PG_BINARY);
    if fd < 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", XLOG_CONTROL_FILE.as_ptr())
        );
    }

    pgstat_report_wait_start(WAIT_EVENT_CONTROL_FILE_READ);
    /* (the ssize_t result is converted to the int r) */
    r = read(
        fd,
        ControlFile.cast::<c_void>(),
        size_of::<ControlFileData>(),
    ) as c_int;
    /* (int != size_t: r is converted to size_t) */
    if r as usize != size_of::<ControlFileData>() {
        if r < 0 {
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", XLOG_CONTROL_FILE.as_ptr())
            );
        } else {
            ereport!(
                PANIC,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "could not read file \"%s\": read %d of %zu",
                    XLOG_CONTROL_FILE.as_ptr(),
                    r,
                    size_of::<ControlFileData>()
                )
            );
        }
    }
    pgstat_report_wait_end();

    close(fd);

    /*
     * Check for expected pg_control format version.  If this is wrong, the
     * CRC check will likely fail because we'll be checking the wrong number
     * of bytes.  Complaining about wrong version will probably be more
     * enlightening than complaining about wrong CRC.
     */

    /*
     * (pg_control_version is a uint32: the int PG_CONTROL_VERSION is
     * converted to it for the comparison, and each value is passed to %d as
     * an int and to %08x as an unsigned int, as the C's variadic call does)
     */
    if (*ControlFile).pg_control_version != PG_CONTROL_VERSION as uint32
        /* ControlFile->pg_control_version % 65536 == 0 */
        && (*ControlFile).pg_control_version.is_multiple_of(65536)
        && (*ControlFile).pg_control_version / 65536 != 0
    {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            errdetail!(
                "The database cluster was initialized with PG_CONTROL_VERSION %d (0x%08x), but the server was compiled with PG_CONTROL_VERSION %d (0x%08x).",
                (*ControlFile).pg_control_version as c_int,
                (*ControlFile).pg_control_version,
                PG_CONTROL_VERSION,
                PG_CONTROL_VERSION as c_uint
            ),
            errhint!(
                "This could be a problem of mismatched byte ordering.  It looks like you need to initdb."
            )
        );
    }

    if (*ControlFile).pg_control_version != PG_CONTROL_VERSION as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            errdetail!(
                "The database cluster was initialized with PG_CONTROL_VERSION %d, but the server was compiled with PG_CONTROL_VERSION %d.",
                (*ControlFile).pg_control_version as c_int,
                PG_CONTROL_VERSION
            ),
            errhint!("It looks like you need to initdb.")
        );
    }

    /* Now check the CRC. */
    INIT_CRC32C(&raw mut crc);
    COMP_CRC32C(&raw mut crc, ControlFile, offset_of!(ControlFileData, crc));
    FIN_CRC32C(&raw mut crc);

    if !EQ_CRC32C(crc, (*ControlFile).crc) {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("incorrect checksum in control file")
        );
    }

    /*
     * Do compatibility checking immediately.  If the database isn't
     * compatible with the backend executable, we want to abort before we can
     * possibly do any damage.
     */
    /*
     * (each uint32 field is compared with its int constant converted to
     * uint32, and passed to %d as an int; TOAST_MAX_CHUNK_SIZE is a size_t,
     * so that comparison is in size_t)
     */
    if (*ControlFile).catalog_version_no != CATALOG_VERSION_NO as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"CATALOG_VERSION_NO".as_ptr(),
                (*ControlFile).catalog_version_no as c_int,
                c"CATALOG_VERSION_NO".as_ptr(),
                CATALOG_VERSION_NO
            ),
            errhint!("It looks like you need to initdb.")
        );
    }
    if (*ControlFile).maxAlign != MAXIMUM_ALIGNOF as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"MAXALIGN".as_ptr(),
                (*ControlFile).maxAlign as c_int,
                c"MAXALIGN".as_ptr(),
                MAXIMUM_ALIGNOF
            ),
            errhint!("It looks like you need to initdb.")
        );
    }
    if (*ControlFile).floatFormat != FLOATFORMAT_VALUE {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            errdetail!(
                "The database cluster appears to use a different floating-point number format than the server executable."
            ),
            errhint!("It looks like you need to initdb.")
        );
    }
    if (*ControlFile).blcksz != BLCKSZ as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"BLCKSZ".as_ptr(),
                (*ControlFile).blcksz as c_int,
                c"BLCKSZ".as_ptr(),
                BLCKSZ
            ),
            errhint!("It looks like you need to recompile or initdb.")
        );
    }
    if (*ControlFile).relseg_size != RELSEG_SIZE as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"RELSEG_SIZE".as_ptr(),
                (*ControlFile).relseg_size as c_int,
                c"RELSEG_SIZE".as_ptr(),
                RELSEG_SIZE
            ),
            errhint!("It looks like you need to recompile or initdb.")
        );
    }
    if (*ControlFile).slru_pages_per_segment != SLRU_PAGES_PER_SEGMENT as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"SLRU_PAGES_PER_SEGMENT".as_ptr(),
                (*ControlFile).slru_pages_per_segment as c_int,
                c"SLRU_PAGES_PER_SEGMENT".as_ptr(),
                SLRU_PAGES_PER_SEGMENT
            ),
            errhint!("It looks like you need to recompile or initdb.")
        );
    }
    if (*ControlFile).xlog_blcksz != XLOG_BLCKSZ as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"XLOG_BLCKSZ".as_ptr(),
                (*ControlFile).xlog_blcksz as c_int,
                c"XLOG_BLCKSZ".as_ptr(),
                XLOG_BLCKSZ
            ),
            errhint!("It looks like you need to recompile or initdb.")
        );
    }
    if (*ControlFile).nameDataLen != NAMEDATALEN as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"NAMEDATALEN".as_ptr(),
                (*ControlFile).nameDataLen as c_int,
                c"NAMEDATALEN".as_ptr(),
                NAMEDATALEN
            ),
            errhint!("It looks like you need to recompile or initdb.")
        );
    }
    if (*ControlFile).indexMaxKeys != INDEX_MAX_KEYS as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"INDEX_MAX_KEYS".as_ptr(),
                (*ControlFile).indexMaxKeys as c_int,
                c"INDEX_MAX_KEYS".as_ptr(),
                INDEX_MAX_KEYS
            ),
            errhint!("It looks like you need to recompile or initdb.")
        );
    }
    if (*ControlFile).toast_max_chunk_size as Size != TOAST_MAX_CHUNK_SIZE {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"TOAST_MAX_CHUNK_SIZE".as_ptr(),
                (*ControlFile).toast_max_chunk_size as c_int,
                c"TOAST_MAX_CHUNK_SIZE".as_ptr(),
                TOAST_MAX_CHUNK_SIZE as c_int
            ),
            errhint!("It looks like you need to recompile or initdb.")
        );
    }
    if (*ControlFile).loblksize != LOBLKSIZE as uint32 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("database files are incompatible with server"),
            /* translator: %s is a variable name and %d is its value */
            errdetail!(
                "The database cluster was initialized with %s %d, but the server was compiled with %s %d.",
                c"LOBLKSIZE".as_ptr(),
                (*ControlFile).loblksize as c_int,
                c"LOBLKSIZE".as_ptr(),
                LOBLKSIZE
            ),
            errhint!("It looks like you need to recompile or initdb.")
        );
    }

    Assert!((*ControlFile).float8ByVal); /* vestigial, not worth an error msg */

    wal_segment_size = (*ControlFile).xlog_seg_size as c_int;

    if !IsValidWalSegSize(wal_segment_size) {
        /* (n is an unsigned long: the int is converted to it) */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg_plural!(
                "invalid WAL segment size in control file (%d byte)",
                "invalid WAL segment size in control file (%d bytes)",
                wal_segment_size as c_ulong,
                wal_segment_size
            ),
            errdetail!("The WAL segment size must be a power of two between 1 MB and 1 GB.")
        );
    }

    snprintf!(
        wal_segsz_str.as_mut_ptr(),
        size_of_val(&wal_segsz_str),
        "%d",
        wal_segment_size
    );
    SetConfigOption(
        c"wal_segment_size".as_ptr(),
        wal_segsz_str.as_ptr(),
        PGC_INTERNAL,
        PGC_S_DYNAMIC_DEFAULT,
    );

    /* check and update variables dependent on wal_segment_size */
    if ConvertToXSegs(min_wal_size_mb, wal_segment_size) < 2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* translator: both %s are GUC names */
            errmsg!(
                "\"%s\" must be at least twice \"%s\"",
                c"min_wal_size".as_ptr(),
                c"wal_segment_size".as_ptr()
            )
        );
    }

    if ConvertToXSegs(max_wal_size_mb, wal_segment_size) < 2 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* translator: both %s are GUC names */
            errmsg!(
                "\"%s\" must be at least twice \"%s\"",
                c"max_wal_size".as_ptr(),
                c"wal_segment_size".as_ptr()
            )
        );
    }

    /*
     * (the int quotient times the size_t UsableBytesInPage, minus a size_t:
     * computed in size_t and converted to the int UsableBytesInSegment)
     */
    UsableBytesInSegment = ((wal_segment_size / XLOG_BLCKSZ) as usize)
        .wrapping_mul(UsableBytesInPage)
        .wrapping_sub(SizeOfXLogLongPHD - SizeOfXLogShortPHD) as c_int;

    CalculateCheckpointSegments();

    /* Make the initdb settings visible as GUC variables, too */
    SetConfigOption(
        c"data_checksums".as_ptr(),
        if DataChecksumsEnabled() {
            c"yes".as_ptr()
        } else {
            c"no".as_ptr()
        },
        PGC_INTERNAL,
        PGC_S_DYNAMIC_DEFAULT,
    );
}

/*
 * Utility wrapper to update the control file.  Note that the control
 * file gets flushed.
 */
unsafe fn UpdateControlFile() {
    update_controlfile(DataDir, ControlFile, true);
}

/*
 * Returns the unique system identifier from control file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSystemIdentifier() -> uint64 {
    Assert!(!ControlFile.is_null());
    (*ControlFile).system_identifier
}

/*
 * Returns the random nonce from control file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetMockAuthenticationNonce() -> *mut c_char {
    Assert!(!ControlFile.is_null());
    (&raw mut (*ControlFile).mock_authentication_nonce).cast::<c_char>()
}

/*
 * Are checksums enabled for data pages?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DataChecksumsEnabled() -> bool {
    Assert!(!ControlFile.is_null());
    (*ControlFile).data_checksum_version > 0
}

/*
 * Return true if the cluster was initialized on a platform where the
 * default signedness of char is "signed". This function exists for code
 * that deals with pre-v18 data files that store data sorted by the 'char'
 * type on disk (e.g., GIN and GiST indexes). See the comments in
 * WriteControlFile() for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetDefaultCharSignedness() -> bool {
    (*ControlFile).default_char_signedness
}

/*
 * Returns a fake LSN for unlogged relations.
 *
 * Each call generates an LSN that is greater than any previous value
 * returned. The current counter value is saved and restored across clean
 * shutdowns, but like unlogged relations, does not survive a crash. This can
 * be used in lieu of real LSN values returned by XLogInsert, if you need an
 * LSN-like increasing sequence of numbers without writing any WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFakeLSNForUnloggedRel() -> XLogRecPtr {
    pg_atomic_fetch_add_u64(&raw mut (*XLogCtl).unloggedLSN, 1)
}

/*
 * Auto-tune the number of XLOG buffers.
 *
 * The preferred setting for wal_buffers is about 3% of shared_buffers, with
 * a maximum of one XLOG segment (there is little reason to think that more
 * is helpful, at least so long as we force an fsync when switching log files)
 * and a minimum of 8 blocks (which was the default value prior to PostgreSQL
 * 9.1, when auto-tuning was added).
 *
 * This should not be called until NBuffers has received its final value.
 */
unsafe fn XLOGChooseNumBuffers() -> c_int {
    let mut xbuffers: c_int;

    xbuffers = NBuffers / 32;
    if xbuffers > (wal_segment_size / XLOG_BLCKSZ) {
        xbuffers = wal_segment_size / XLOG_BLCKSZ;
    }
    if xbuffers < 8 {
        xbuffers = 8;
    }
    xbuffers
}

/*
 * GUC check_hook for wal_buffers
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_wal_buffers(
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    /*
     * -1 indicates a request for auto-tune.
     */
    if *newval == -1 {
        /*
         * If we haven't yet changed the boot_val default of -1, just let it
         * be.  We'll fix it when XLOGShmemRequest is called.
         */
        if XLOGbuffers == -1 {
            return true;
        }

        /* Otherwise, substitute the auto-tune value */
        *newval = XLOGChooseNumBuffers();
    }

    /*
     * We clamp manually-set values to at least 4 blocks.  Prior to PostgreSQL
     * 9.1, a minimum of 4 was enforced by guc.c, but since that is no longer
     * the case, we just silently treat such values as a request for the
     * minimum.  (We could throw an error instead, but that doesn't seem very
     * helpful.)
     */
    if *newval < 4 {
        *newval = 4;
    }

    true
}

/*
 * GUC check_hook for wal_consistency_checking
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_wal_consistency_checking(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let rawstring: *mut c_char;
    let mut elemlist: *mut List = null_mut();
    let mut l: *mut ListCell;
    let mut newwalconsistency: [bool; RM_MAX_ID as usize + 1] = [false; RM_MAX_ID as usize + 1];

    /* Initialize the array */
    /* ((RM_MAX_ID + 1) * sizeof(bool): an int times a size_t) */
    MemSet(
        newwalconsistency.as_mut_ptr(),
        0,
        ((RM_MAX_ID + 1) as Size) * size_of::<bool>(),
    );

    /* Need a modifiable copy of string */
    rawstring = pstrdup(*newval);

    /* Parse string into list of identifiers */
    if !SplitIdentifierString(rawstring, b',' as c_char, &raw mut elemlist) {
        /* syntax error in list */
        GUC_check_errdetail!("List syntax is invalid.");
        pfree(rawstring.cast::<c_void>());
        list_free(elemlist);
        return false;
    }

    foreach!(l, elemlist, {
        let tok: *mut c_char = (*lfirst(l)).cast::<c_char>();
        let mut rmid: c_int;

        /* Check for 'all'. */
        if pg_strcasecmp(tok, c"all".as_ptr()) == 0 {
            /* for (rmid = 0; rmid <= RM_MAX_ID; rmid++) */
            rmid = 0;
            while rmid <= RM_MAX_ID {
                /* (the int rmid is converted to the uint8 RmgrId) */
                if RmgrIdExists(rmid as RmgrId) && GetRmgr(rmid as RmgrId).rm_mask.is_some() {
                    *newwalconsistency.as_mut_ptr().add(rmid as usize) = true;
                }
                rmid += 1;
            }
        } else {
            /* Check if the token matches any known resource manager. */
            let mut found: bool = false;

            /* for (rmid = 0; rmid <= RM_MAX_ID; rmid++) */
            rmid = 0;
            while rmid <= RM_MAX_ID {
                if RmgrIdExists(rmid as RmgrId)
                    && GetRmgr(rmid as RmgrId).rm_mask.is_some()
                    && pg_strcasecmp(tok, GetRmgr(rmid as RmgrId).rm_name) == 0
                {
                    *newwalconsistency.as_mut_ptr().add(rmid as usize) = true;
                    found = true;
                    break;
                }
                rmid += 1;
            }
            if !found {
                /*
                 * During startup, it might be a not-yet-loaded custom
                 * resource manager.  Defer checking until
                 * InitializeWalConsistencyChecking().
                 */
                if !process_shared_preload_libraries_done {
                    check_wal_consistency_checking_deferred = true;
                } else {
                    GUC_check_errdetail!("Unrecognized key word: \"%s\".", tok);
                    pfree(rawstring.cast::<c_void>());
                    list_free(elemlist);
                    return false;
                }
            }
        }
    });

    pfree(rawstring.cast::<c_void>());
    list_free(elemlist);

    /* assign new value */
    *extra = guc_malloc(LOG, ((RM_MAX_ID + 1) as Size) * size_of::<bool>());
    if (*extra).is_null() {
        return false;
    }
    memcpy(
        *extra,
        newwalconsistency.as_ptr().cast::<c_void>(),
        ((RM_MAX_ID + 1) as Size) * size_of::<bool>(),
    );
    true
}

/*
 * GUC assign_hook for wal_consistency_checking
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_wal_consistency_checking(
    newval: *const c_char,
    extra: *mut c_void,
) {
    /*
     * If some checks were deferred, it's possible that the checks will fail
     * later during InitializeWalConsistencyChecking(). But in that case, the
     * postmaster will exit anyway, so it's safe to proceed with the
     * assignment.
     *
     * Any built-in resource managers specified are assigned immediately,
     * which affects WAL created before shared_preload_libraries are
     * processed. Any custom resource managers specified won't be assigned
     * until after shared_preload_libraries are processed, but that's OK
     * because WAL for a custom resource manager can't be written before the
     * module is loaded anyway.
     */
    wal_consistency_checking = extra.cast::<bool>();
}

/*
 * InitializeWalConsistencyChecking: run after loading custom resource managers
 *
 * If any unknown resource managers were specified in the
 * wal_consistency_checking GUC, processing was deferred.  Now that
 * shared_preload_libraries have been loaded, process wal_consistency_checking
 * again.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeWalConsistencyChecking() {
    Assert!(process_shared_preload_libraries_done);

    if check_wal_consistency_checking_deferred {
        let guc: *mut config_generic;

        guc = find_option(c"wal_consistency_checking".as_ptr(), false, false, ERROR);

        check_wal_consistency_checking_deferred = false;

        set_config_option_ext(
            c"wal_consistency_checking".as_ptr(),
            wal_consistency_checking_string,
            (*guc).scontext,
            (*guc).source,
            (*guc).srole,
            GUC_ACTION_SET,
            true,
            ERROR,
            false,
        );

        /* checking should not be deferred again */
        Assert!(!check_wal_consistency_checking_deferred);
    }
}

/*
 * GUC show_hook for archive_command
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_archive_command() -> *const c_char {
    if XLogArchivingActive() {
        XLogArchiveCommand
    } else {
        c"(disabled)".as_ptr()
    }
}

/*
 * GUC show_hook for in_hot_standby
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_in_hot_standby() -> *const c_char {
    /*
     * We display the actual state based on shared memory, so that this GUC
     * reports up-to-date state if examined intra-query.  The underlying
     * variable (in_hot_standby_guc) changes only when we transmit a new value
     * to the client.
     */
    if RecoveryInProgress() {
        c"on".as_ptr()
    } else {
        c"off".as_ptr()
    }
}

/*
 * GUC show_hook for effective_wal_level
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_effective_wal_level() -> *const c_char {
    if wal_level == WAL_LEVEL_MINIMAL as c_int {
        return c"minimal".as_ptr();
    }

    /*
     * During recovery, effective_wal_level reflects the primary's
     * configuration rather than the local wal_level value.
     */
    if RecoveryInProgress() {
        return if IsXLogLogicalInfoEnabled() {
            c"logical".as_ptr()
        } else {
            c"replica".as_ptr()
        };
    }

    if XLogLogicalInfoActive() {
        c"logical".as_ptr()
    } else {
        c"replica".as_ptr()
    }
}

/*
 * Read the control file, set respective GUCs.
 *
 * This is to be called during startup, including a crash recovery cycle,
 * unless in bootstrap mode, where no control file yet exists.  As there's no
 * usable shared memory yet (its sizing can depend on the contents of the
 * control file!), first store the contents in local memory. XLOGShmemInit()
 * will then copy it to shared memory later.
 *
 * reset just controls whether previous contents are to be expected (in the
 * reset case, there's a dangling pointer into old shared memory), or not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LocalProcessControlFile(reset: bool) {
    Assert!(reset || ControlFile.is_null());
    LocalControlFile = palloc_object::<ControlFileData>();
    ControlFile = LocalControlFile;
    ReadControlFile();
}

/*
 * Get the wal_level from the control file. For a standby, this value should be
 * considered as its active wal_level, because it may be different from what
 * was originally configured on standby.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetActiveWalLevelOnStandby() -> WalLevel {
    /* (the int field is converted to the WalLevel result) */
    (*ControlFile).wal_level as WalLevel
}

/*
 * Register shared memory for XLOG.
 */
#[allow(unused_variables)]
unsafe extern "C" fn XLOGShmemRequest(arg: *mut c_void) {
    let mut size: Size;

    /*
     * If the value of wal_buffers is -1, use the preferred auto-tune value.
     * This isn't an amazingly clean place to do this, but we must wait till
     * NBuffers has received its final value, and must do it before using the
     * value of XLOGbuffers to do anything important.
     *
     * We prefer to report this value's source as PGC_S_DYNAMIC_DEFAULT.
     * However, if the DBA explicitly set wal_buffers = -1 in the config file,
     * then PGC_S_DYNAMIC_DEFAULT will fail to override that and we must force
     * the matter with PGC_S_OVERRIDE.
     */
    if XLOGbuffers == -1 {
        let mut buf: [c_char; 32] = [0; 32];

        snprintf!(
            buf.as_mut_ptr(),
            size_of_val(&buf),
            "%d",
            XLOGChooseNumBuffers()
        );
        SetConfigOption(
            c"wal_buffers".as_ptr(),
            buf.as_ptr(),
            PGC_POSTMASTER,
            PGC_S_DYNAMIC_DEFAULT,
        );
        if XLOGbuffers == -1 {
            /* failed to apply it? */
            SetConfigOption(
                c"wal_buffers".as_ptr(),
                buf.as_ptr(),
                PGC_POSTMASTER,
                PGC_S_OVERRIDE,
            );
        }
    }
    Assert!(XLOGbuffers > 0);

    /* XLogCtl */
    size = size_of::<XLogCtlData>();

    /* WAL insertion locks, plus alignment */
    size = add_size(
        size,
        mul_size(
            size_of::<WALInsertLockPadded>(),
            (NUM_XLOGINSERT_LOCKS + 1) as Size,
        ),
    );
    /* xlblocks array */
    /* (the int XLOGbuffers is converted to the Size parameter) */
    size = add_size(
        size,
        mul_size(size_of::<pg_atomic_uint64>(), XLOGbuffers as Size),
    );
    /* extra alignment padding for XLOG I/O buffers */
    size = add_size(size, Max(XLOG_BLCKSZ, PG_IO_ALIGN_SIZE) as Size);
    /* and the buffers themselves */
    size = add_size(size, mul_size(XLOG_BLCKSZ as Size, XLOGbuffers as Size));

    /* (.size is an ssize_t) */
    ShmemRequestStruct!(
        name: c"XLOG Ctl".as_ptr(),
        size: size as isize,
        ptr: (&raw mut XLogCtl).cast::<*mut c_void>(),
    );
    ShmemRequestStruct!(
        name: c"Control File".as_ptr(),
        size: size_of::<ControlFileData>() as isize,
        ptr: (&raw mut ControlFile).cast::<*mut c_void>(),
    );
}

/*
 * XLOGShmemInit - initialize the XLogCtl shared memory area.
 */
#[allow(unused_variables)]
unsafe extern "C" fn XLOGShmemInit(arg: *mut c_void) {
    let mut allocptr: *mut c_char;
    let mut i: c_int;

    memset(XLogCtl.cast::<c_void>(), 0, size_of::<XLogCtlData>());

    /*
     * Already have read control file locally, unless in bootstrap mode. Move
     * contents into shared memory.
     */
    if !LocalControlFile.is_null() {
        memcpy(
            ControlFile.cast::<c_void>(),
            LocalControlFile.cast::<c_void>(),
            size_of::<ControlFileData>(),
        );
        pfree(LocalControlFile.cast::<c_void>());
        LocalControlFile = null_mut();
    }

    /*
     * Since XLogCtlData contains XLogRecPtr fields, its sizeof should be a
     * multiple of the alignment for same, so no extra alignment padding is
     * needed here.
     */
    allocptr = XLogCtl.cast::<c_char>().add(size_of::<XLogCtlData>());
    (*XLogCtl).xlblocks = allocptr.cast::<pg_atomic_uint64>();
    /* (sizeof times the int XLOGbuffers: computed in size_t) */
    allocptr = allocptr.add(size_of::<pg_atomic_uint64>().wrapping_mul(XLOGbuffers as usize));

    /* for (i = 0; i < XLOGbuffers; i++) */
    i = 0;
    while i < XLOGbuffers {
        pg_atomic_init_u64(
            (*XLogCtl).xlblocks.add(i as usize),
            InvalidXLogRecPtr as uint64,
        );
        i += 1;
    }

    /* WAL insertion locks. Ensure they're aligned to the full padded size */
    allocptr =
        allocptr.add(
            size_of::<WALInsertLockPadded>()
                - (allocptr as usize) % size_of::<WALInsertLockPadded>(), /* (uintptr_t) */
        );
    /*
     * WALInsertLocks = XLogCtl->Insert.WALInsertLocks =
     *     (WALInsertLockPadded *) allocptr;
     */
    (*XLogCtl).Insert.WALInsertLocks = allocptr.cast::<WALInsertLockPadded>();
    WALInsertLocks = (*XLogCtl).Insert.WALInsertLocks;
    allocptr = allocptr.add(size_of::<WALInsertLockPadded>() * NUM_XLOGINSERT_LOCKS as usize);

    /* for (i = 0; i < NUM_XLOGINSERT_LOCKS; i++) */
    i = 0;
    while i < NUM_XLOGINSERT_LOCKS {
        LWLockInitialize(
            &raw mut (*WALInsertLocks.add(i as usize)).l.lock,
            LWTRANCHE_WAL_INSERT as c_int,
        );
        pg_atomic_init_u64(
            &raw mut (*WALInsertLocks.add(i as usize)).l.insertingAt,
            InvalidXLogRecPtr as uint64,
        );
        (*WALInsertLocks.add(i as usize)).l.lastImportantAt = InvalidXLogRecPtr as XLogRecPtr;
        i += 1;
    }

    /*
     * Align the start of the page buffers to a full xlog block size boundary.
     * This simplifies some calculations in XLOG insertion. It is also
     * required for O_DIRECT.
     */
    /* allocptr = (char *) TYPEALIGN(XLOG_BLCKSZ, allocptr); */
    allocptr = allocptr.map_addr(|a| TYPEALIGN(XLOG_BLCKSZ as usize, a));
    (*XLogCtl).pages = allocptr;
    /* ((Size) XLOG_BLCKSZ * XLOGbuffers: the int is converted to Size) */
    memset(
        (*XLogCtl).pages.cast::<c_void>(),
        0,
        (XLOG_BLCKSZ as Size).wrapping_mul(XLOGbuffers as Size),
    );

    /*
     * Do basic initialization of XLogCtl shared data. (StartupXLOG will fill
     * in additional info.)
     */
    (*XLogCtl).XLogCacheBlck = XLOGbuffers - 1;
    (*XLogCtl).SharedRecoveryState = RECOVERY_STATE_CRASH;
    (*XLogCtl).InstallXLogFileSegmentActive = false;
    (*XLogCtl).WalWriterSleeping = false;

    SpinLockInit(&raw mut (*XLogCtl).Insert.insertpos_lck);
    SpinLockInit(&raw mut (*XLogCtl).info_lck);
    pg_atomic_init_u64(
        &raw mut (*XLogCtl).logInsertResult,
        InvalidXLogRecPtr as uint64,
    );
    pg_atomic_init_u64(
        &raw mut (*XLogCtl).logWriteResult,
        InvalidXLogRecPtr as uint64,
    );
    pg_atomic_init_u64(
        &raw mut (*XLogCtl).logFlushResult,
        InvalidXLogRecPtr as uint64,
    );
    pg_atomic_init_u64(&raw mut (*XLogCtl).unloggedLSN, InvalidXLogRecPtr as uint64);
}

/*
 * XLOGShmemAttach - re-establish WALInsertLocks pointer after attaching.
 */
#[allow(unused_variables)]
unsafe extern "C" fn XLOGShmemAttach(arg: *mut c_void) {
    WALInsertLocks = (*XLogCtl).Insert.WALInsertLocks;
}

/*
 * Initialize process-local state needed by wal_debug.
 *
 * This must be called before XLogInsertRecord().
 */
/* #ifdef WAL_DEBUG */
#[cfg(WAL_DEBUG)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitWalDebug() {
    /*
     * Create a memory context for WAL debugging that's exempt from the normal
     * "no pallocs in critical section" rule. Yes, that can lead to a PANIC if
     * an allocation fails, but wal_debug is not for production use anyway.
     */
    if walDebugCxt.is_null() {
        walDebugCxt = AllocSetContextCreate(
            TopMemoryContext,
            c"WAL Debug",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        MemoryContextAllowInCriticalSection(walDebugCxt, true);
    }
}
/* #endif */

/*
 * This func must be called ONCE on system install.  It creates pg_control
 * and the initial XLOG segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BootStrapXLOG(data_checksum_version: uint32) {
    pg_func!(BootStrapXLOG);
    /*
     * uninitialized in the C; zeroed so its padding is deterministic.  The
     * record copies all 96 bytes of it into the first WAL page (and the
     * control file's checkPointCopy is assigned from it): the padding at
     * offsets 17-19, 25-31 and 92-95 is stack garbage in the C.
     */
    let mut checkPoint: CheckPoint = core::mem::zeroed();
    /* uninitialized in the C; the memset below clears it */
    let mut buffer: PGAlignedXLogBlock = core::mem::zeroed();
    let page: XLogPageHeader;
    let longpage: XLogLongPageHeader;
    let record: *mut XLogRecord;
    let mut recptr: *mut c_char;
    let mut sysidentifier: uint64;
    let mut tv = MaybeUninit::<timeval>::uninit();
    let mut crc: pg_crc32c = 0;

    /* allow ordinary WAL segment creation, like StartupXLOG() would */
    SetInstallXLogFileSegmentActive();

    /*
     * Select a hopefully-unique system identifier code for this installation.
     * We use the result of gettimeofday(), including the fractional seconds
     * field, as being about as unique as we can easily get.  (Think not to
     * use random(), since it hasn't been seeded and there's no portable way
     * to seed it other than the system clock value...)  The upper half of the
     * uint64 value is just the tv_sec part, while the lower half contains the
     * tv_usec part (which must fit in 20 bits), plus 12 bits from our current
     * PID for a little extra uniqueness.  A person knowing this encoding can
     * determine the initialization time of the installation, which could
     * perhaps be useful sometimes.
     */
    gettimeofday(tv.as_mut_ptr(), null_mut());
    sysidentifier = ((*tv.as_ptr()).tv_sec as uint64) << 32;
    sysidentifier |= ((*tv.as_ptr()).tv_usec as uint64) << 12;
    /* (the int getpid() & 0xFFF is converted to uint64) */
    sysidentifier |= (getpid() & 0xFFF) as uint64;

    memset(
        (&raw mut buffer).cast::<c_void>(),
        0,
        size_of::<PGAlignedXLogBlock>(),
    );
    page = (&raw mut buffer).cast::<XLogPageHeaderData>();

    /*
     * Set up information for the initial checkpoint record
     *
     * The initial checkpoint record is written to the beginning of the WAL
     * segment with logid=0 logseg=1. The very first WAL segment, 0/0, is not
     * used, so that we can use 0/0 to mean "before any valid WAL segment".
     */
    /* (int plus size_t: computed in size_t, then converted to XLogRecPtr) */
    checkPoint.redo = (wal_segment_size as usize).wrapping_add(SizeOfXLogLongPHD) as XLogRecPtr;
    checkPoint.ThisTimeLineID = BootstrapTimeLineID as TimeLineID;
    checkPoint.PrevTimeLineID = BootstrapTimeLineID as TimeLineID;
    checkPoint.fullPageWrites = fullPageWrites;
    checkPoint.logicalDecodingEnabled = wal_level == WAL_LEVEL_LOGICAL as c_int;
    checkPoint.wal_level = wal_level;
    checkPoint.nextXid = FullTransactionIdFromEpochAndXid(0, FirstNormalTransactionId);
    checkPoint.nextOid = FirstGenbkiObjectId as Oid;
    checkPoint.nextMulti = FirstMultiXactId;
    checkPoint.nextMultiOffset = 1;
    checkPoint.oldestXid = FirstNormalTransactionId;
    checkPoint.oldestXidDB = Template1DbOid as Oid;
    checkPoint.oldestMulti = FirstMultiXactId;
    checkPoint.oldestMultiDB = Template1DbOid as Oid;
    checkPoint.oldestCommitTsXid = InvalidTransactionId;
    checkPoint.newestCommitTsXid = InvalidTransactionId;
    checkPoint.time = time(null_mut()) as pg_time_t;
    checkPoint.oldestActiveXid = InvalidTransactionId;

    (*TransamVariables).nextXid = checkPoint.nextXid;
    (*TransamVariables).nextOid = checkPoint.nextOid;
    (*TransamVariables).oidCount = 0;
    MultiXactSetNextMXact(checkPoint.nextMulti, checkPoint.nextMultiOffset);
    AdvanceOldestClogXid(checkPoint.oldestXid);
    SetTransactionIdLimit(checkPoint.oldestXid, checkPoint.oldestXidDB);
    SetMultiXactIdLimit(checkPoint.oldestMulti, checkPoint.oldestMultiDB);
    SetCommitTsLimit(InvalidTransactionId, InvalidTransactionId);

    /* Set up the XLOG page header */
    /* (the int constants are converted to the fields' types) */
    (*page).xlp_magic = XLOG_PAGE_MAGIC as uint16;
    (*page).xlp_info = XLP_LONG_HEADER as uint16;
    (*page).xlp_tli = BootstrapTimeLineID as TimeLineID;
    (*page).xlp_pageaddr = wal_segment_size as XLogRecPtr;
    longpage = page.cast::<XLogLongPageHeaderData>();
    (*longpage).xlp_sysid = sysidentifier;
    (*longpage).xlp_seg_size = wal_segment_size as uint32;
    (*longpage).xlp_xlog_blcksz = XLOG_BLCKSZ as uint32;

    /* Insert the initial checkpoint record */
    recptr = page.cast::<c_char>().add(SizeOfXLogLongPHD);
    record = recptr.cast::<XLogRecord>();
    (*record).xl_prev = InvalidXLogRecPtr as XLogRecPtr;
    (*record).xl_xid = InvalidTransactionId;
    (*record).xl_tot_len =
        (SizeOfXLogRecord + SizeOfXLogRecordDataHeaderShort + size_of::<CheckPoint>()) as uint32;
    (*record).xl_info = XLOG_CHECKPOINT_SHUTDOWN as uint8;
    (*record).xl_rmid = RM_XLOG_ID as RmgrId;
    recptr = recptr.add(SizeOfXLogRecord);
    /* fill the XLogRecordDataHeaderShort struct */
    /* *(recptr++) = (char) XLR_BLOCK_ID_DATA_SHORT; */
    *recptr = XLR_BLOCK_ID_DATA_SHORT as c_char;
    recptr = recptr.add(1);
    /* *(recptr++) = sizeof(checkPoint); */
    *recptr = size_of::<CheckPoint>() as c_char;
    recptr = recptr.add(1);
    memcpy(
        recptr.cast::<c_void>(),
        (&raw const checkPoint).cast::<c_void>(),
        size_of::<CheckPoint>(),
    );
    recptr = recptr.add(size_of::<CheckPoint>());
    Assert!(recptr.offset_from(record.cast::<c_char>()) == (*record).xl_tot_len as isize);

    INIT_CRC32C(&raw mut crc);
    /* (xl_tot_len - SizeOfXLogRecord: a uint32 minus a size_t) */
    COMP_CRC32C(
        &raw mut crc,
        record.cast::<c_char>().add(SizeOfXLogRecord),
        ((*record).xl_tot_len as usize).wrapping_sub(SizeOfXLogRecord),
    );
    COMP_CRC32C(
        &raw mut crc,
        record.cast::<c_char>(),
        offset_of!(XLogRecord, xl_crc),
    );
    FIN_CRC32C(&raw mut crc);
    (*record).xl_crc = crc;

    /* Create first XLOG segment file */
    openLogTLI = BootstrapTimeLineID as TimeLineID;
    openLogFile = XLogFileInit(1, BootstrapTimeLineID as TimeLineID);

    /*
     * We needn't bother with Reserve/ReleaseExternalFD here, since we'll
     * close the file again in a moment.
     */

    /* Write the first page with the initial record */
    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_WAL_BOOTSTRAP_WRITE);
    if write(
        openLogFile,
        (&raw const buffer).cast::<c_void>(),
        XLOG_BLCKSZ as usize,
    ) != XLOG_BLCKSZ as isize
    {
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not write bootstrap write-ahead log file: %m")
        );
    }
    pgstat_report_wait_end();

    pgstat_report_wait_start(WAIT_EVENT_WAL_BOOTSTRAP_SYNC);
    if pg_fsync(openLogFile) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not fsync bootstrap write-ahead log file: %m")
        );
    }
    pgstat_report_wait_end();

    if close(openLogFile) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not close bootstrap write-ahead log file: %m")
        );
    }

    openLogFile = -1;

    /* Now create pg_control */
    InitControlFile(sysidentifier, data_checksum_version);
    (*ControlFile).time = checkPoint.time;
    (*ControlFile).checkPoint = checkPoint.redo;
    (*ControlFile).checkPointCopy = checkPoint;

    /* some additional ControlFile fields are set in WriteControlFile() */
    WriteControlFile();

    /* Bootstrap the commit log, too */
    BootStrapCLOG();
    BootStrapCommitTs();
    BootStrapSUBTRANS();
    BootStrapMultiXact();

    /*
     * Force control file to be read - in contrast to normal processing we'd
     * otherwise never run the checks and GUC related initializations therein.
     */
    ReadControlFile();
}

unsafe fn str_time(tnow: pg_time_t, buf: *mut c_char, bufsize: usize) -> *mut c_char {
    pg_strftime(
        buf,
        bufsize,
        c"%Y-%m-%d %H:%M:%S %Z".as_ptr(),
        pg_localtime(&raw const tnow, log_timezone),
    );

    buf
}

/*
 * Initialize the first WAL segment on new timeline.
 */
unsafe fn XLogInitNewTimeline(endTLI: TimeLineID, endOfLog: XLogRecPtr, newTLI: TimeLineID) {
    pg_func!(XLogInitNewTimeline);
    let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut endLogSegNo: XLogSegNo = 0;
    let mut startLogSegNo: XLogSegNo = 0;

    /* we always switch to a new timeline after archive recovery */
    Assert!(endTLI != newTLI);

    /*
     * Update min recovery point one last time.
     */
    UpdateMinRecoveryPoint(InvalidXLogRecPtr as XLogRecPtr, true);

    /*
     * Calculate the last segment on the old timeline, and the first segment
     * on the new timeline. If the switch happens in the middle of a segment,
     * they are the same, but if the switch happens exactly at a segment
     * boundary, startLogSegNo will be endLogSegNo + 1.
     */
    XLByteToPrevSeg(endOfLog, &raw mut endLogSegNo, wal_segment_size);
    XLByteToSeg(endOfLog, &raw mut startLogSegNo, wal_segment_size);

    /*
     * Initialize the starting WAL segment for the new timeline. If the switch
     * happens in the middle of a segment, copy data from the last WAL segment
     * of the old timeline up to the switch point, to the starting WAL segment
     * on the new timeline.
     */
    if endLogSegNo == startLogSegNo {
        /*
         * Make a copy of the file on the new timeline.
         *
         * Writing WAL isn't allowed yet, so there are no locking
         * considerations. But we should be just as tense as XLogFileInit to
         * avoid emplacing a bogus file.
         */
        /* (the uint64 offset, below the segment size, is converted to int) */
        XLogFileCopy(
            newTLI,
            endLogSegNo,
            endTLI,
            endLogSegNo,
            XLogSegmentOffset(endOfLog, wal_segment_size) as c_int,
        );
    } else {
        /*
         * The switch happened at a segment boundary, so just create the next
         * segment on the new timeline.
         */
        let fd: c_int;

        fd = XLogFileInit(startLogSegNo, newTLI);

        if close(fd) != 0 {
            let save_errno: c_int = *errno();

            XLogFileName(
                xlogfname.as_mut_ptr(),
                newTLI,
                startLogSegNo,
                wal_segment_size,
            );
            *errno() = save_errno;
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not close file \"%s\": %m", xlogfname.as_ptr())
            );
        }
    }

    /*
     * Let's just make real sure there are not .ready or .done flags posted
     * for the new segment.
     */
    XLogFileName(
        xlogfname.as_mut_ptr(),
        newTLI,
        startLogSegNo,
        wal_segment_size,
    );
    XLogArchiveCleanup(xlogfname.as_ptr());
}

/*
 * Perform cleanup actions at the conclusion of archive recovery.
 */
unsafe fn CleanupAfterArchiveRecovery(
    EndOfLogTLI: TimeLineID,
    EndOfLog: XLogRecPtr,
    newTLI: TimeLineID,
) {
    /*
     * Execute the recovery_end_command, if any.
     */
    if !recoveryEndCommand.is_null() && strcmp(recoveryEndCommand, c"".as_ptr()) != 0 {
        ExecuteRecoveryCommand(
            recoveryEndCommand,
            c"recovery_end_command".as_ptr(),
            true,
            WAIT_EVENT_RECOVERY_END_COMMAND as uint32,
        );
    }

    /*
     * We switched to a new timeline. Clean up segments on the old timeline.
     *
     * If there are any higher-numbered segments on the old timeline, remove
     * them. They might contain valid WAL, but they might also be
     * pre-allocated files containing garbage. In any case, they are not part
     * of the new timeline's history so we don't need them.
     */
    RemoveNonParentXlogFiles(EndOfLog, newTLI);

    /*
     * If the switch happened in the middle of a segment, what to do with the
     * last, partial segment on the old timeline? If we don't archive it, and
     * the server that created the WAL never archives it either (e.g. because
     * it was hit by a meteor), it will never make it to the archive. That's
     * OK from our point of view, because the new segment that we created with
     * the new TLI contains all the WAL from the old timeline up to the switch
     * point. But if you later try to do PITR to the "missing" WAL on the old
     * timeline, recovery won't find it in the archive. It's physically
     * present in the new file with new TLI, but recovery won't look there
     * when it's recovering to the older timeline. On the other hand, if we
     * archive the partial segment, and the original server on that timeline
     * is still running and archives the completed version of the same segment
     * later, it will fail. (We used to do that in 9.4 and below, and it
     * caused such problems).
     *
     * As a compromise, we rename the last segment with the .partial suffix,
     * and archive it. Archive recovery will never try to read .partial
     * segments, so they will normally go unused. But in the odd PITR case,
     * the administrator can copy them manually to the pg_wal directory
     * (removing the suffix). They can be useful in debugging, too.
     *
     * If a .done or .ready file already exists for the old timeline, however,
     * we had already determined that the segment is complete, so we can let
     * it be archived normally. (In particular, if it was restored from the
     * archive to begin with, it's expected to have a .done file).
     */
    if XLogSegmentOffset(EndOfLog, wal_segment_size) != 0 && XLogArchivingActive() {
        let mut origfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
        let mut endLogSegNo: XLogSegNo = 0;

        XLByteToPrevSeg(EndOfLog, &raw mut endLogSegNo, wal_segment_size);
        XLogFileName(
            origfname.as_mut_ptr(),
            EndOfLogTLI,
            endLogSegNo,
            wal_segment_size,
        );

        if !XLogArchiveIsReadyOrDone(origfname.as_ptr()) {
            let mut origpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
            let mut partialfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
            let mut partialpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

            /*
             * If we're summarizing WAL, we can't rename the partial file
             * until the summarizer finishes with it, else it will fail.
             */
            if summarize_wal {
                WaitForWalSummarization(EndOfLog);
            }

            XLogFilePath(
                origpath.as_mut_ptr(),
                EndOfLogTLI,
                endLogSegNo,
                wal_segment_size,
            );
            snprintf!(
                partialfname.as_mut_ptr(),
                MAXFNAMELEN as usize,
                "%s.partial",
                origfname.as_ptr()
            );
            snprintf!(
                partialpath.as_mut_ptr(),
                MAXPGPATH as usize,
                "%s.partial",
                origpath.as_ptr()
            );

            /*
             * Make sure there's no .done or .ready file for the .partial
             * file.
             */
            XLogArchiveCleanup(partialfname.as_ptr());

            durable_rename(origpath.as_ptr(), partialpath.as_ptr(), ERROR);
            XLogArchiveNotify(partialfname.as_ptr());
        }
    }
}

/*
 * Check to see if required parameters are set high enough on this server
 * for various aspects of recovery operation.
 *
 * Note that all the parameters which this function tests need to be
 * listed in Administrator's Overview section in high-availability.sgml.
 * If you change them, don't forget to update the list.
 */
unsafe fn CheckRequiredParameterValues() {
    pg_func!(CheckRequiredParameterValues);
    /*
     * For archive recovery, the WAL must be generated with at least 'replica'
     * wal_level.
     */
    if ArchiveRecoveryRequested && (*ControlFile).wal_level == WAL_LEVEL_MINIMAL as c_int {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("WAL was generated with \"wal_level=minimal\", cannot continue recovering"),
            errdetail!("This happens if you temporarily set \"wal_level=minimal\" on the server."),
            errhint!("Use a backup taken after setting \"wal_level\" to higher than \"minimal\".")
        );
    }

    /*
     * For Hot Standby, the WAL must be generated with 'replica' mode, and we
     * must have at least as many backend slots as the primary.
     */
    if ArchiveRecoveryRequested && EnableHotStandby {
        /* We ignore autovacuum_worker_slots when we make this test. */
        RecoveryRequiresIntParameter(
            c"max_connections".as_ptr(),
            MaxConnections,
            (*ControlFile).MaxConnections,
        );
        RecoveryRequiresIntParameter(
            c"max_worker_processes".as_ptr(),
            max_worker_processes,
            (*ControlFile).max_worker_processes,
        );
        RecoveryRequiresIntParameter(
            c"max_wal_senders".as_ptr(),
            max_wal_senders,
            (*ControlFile).max_wal_senders,
        );
        RecoveryRequiresIntParameter(
            c"max_prepared_transactions".as_ptr(),
            max_prepared_xacts,
            (*ControlFile).max_prepared_xacts,
        );
        RecoveryRequiresIntParameter(
            c"max_locks_per_transaction".as_ptr(),
            max_locks_per_xact,
            (*ControlFile).max_locks_per_xact,
        );
    }
}

/*
 * This must be called ONCE during postmaster or standalone-backend startup
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupXLOG() {
    pg_func!(StartupXLOG);
    let Insert: *mut XLogCtlInsert;
    let checkPoint: CheckPoint;
    /* (the three are set by InitWalRecovery()) */
    let mut wasShutdown: bool = false;
    let didCrash: bool;
    let mut haveTblspcMap: bool = false;
    let mut haveBackupLabel: bool = false;
    let mut EndOfLog: XLogRecPtr;
    let EndOfLogTLI: TimeLineID;
    let mut newTLI: TimeLineID;
    let performedWalRecovery: bool;
    let endOfRecoveryInfo: *mut EndOfWalRecoveryInfo;
    let abortedRecPtr: XLogRecPtr;
    let missingContrecPtr: XLogRecPtr;
    let mut oldestActiveXID: TransactionId;
    let mut promoted: bool = false;
    let mut timebuf: [c_char; 128] = [0; 128];

    /*
     * We should have an aux process resource owner to use, and we should not
     * be in a transaction that's installed some other resowner.
     */
    Assert!(!AuxProcessResourceOwner.is_null());
    Assert!(CurrentResourceOwner.is_null() || CurrentResourceOwner == AuxProcessResourceOwner);
    CurrentResourceOwner = AuxProcessResourceOwner;

    /*
     * Check that contents look valid.
     */
    if !XRecOffIsValid((*ControlFile).checkPoint) {
        ereport!(
            FATAL,
            errcode(ERRCODE_DATA_CORRUPTED),
            errmsg!("control file contains invalid checkpoint location")
        );
    }

    match (*ControlFile).state {
        DB_SHUTDOWNED => {
            /*
             * This is the expected case, so don't be chatty in standalone
             * mode
             */
            ereport!(
                if IsPostmasterEnvironment { LOG } else { NOTICE },
                errmsg!(
                    "database system was shut down at %s",
                    str_time(
                        (*ControlFile).time,
                        timebuf.as_mut_ptr(),
                        size_of_val(&timebuf)
                    )
                )
            );
        }

        DB_SHUTDOWNED_IN_RECOVERY => {
            ereport!(
                LOG,
                errmsg!(
                    "database system was shut down in recovery at %s",
                    str_time(
                        (*ControlFile).time,
                        timebuf.as_mut_ptr(),
                        size_of_val(&timebuf)
                    )
                )
            );
        }

        DB_SHUTDOWNING => {
            ereport!(
                LOG,
                errmsg!(
                    "database system shutdown was interrupted; last known up at %s",
                    str_time(
                        (*ControlFile).time,
                        timebuf.as_mut_ptr(),
                        size_of_val(&timebuf)
                    )
                )
            );
        }

        DB_IN_CRASH_RECOVERY => {
            ereport!(
                LOG,
                errmsg!(
                    "database system was interrupted while in recovery at %s",
                    str_time(
                        (*ControlFile).time,
                        timebuf.as_mut_ptr(),
                        size_of_val(&timebuf)
                    )
                ),
                errhint!(
                    "This probably means that some data is corrupted and you will have to use the last backup for recovery."
                )
            );
        }

        DB_IN_ARCHIVE_RECOVERY => {
            ereport!(
                LOG,
                errmsg!(
                    "database system was interrupted while in recovery at log time %s",
                    str_time(
                        (*ControlFile).checkPointCopy.time,
                        timebuf.as_mut_ptr(),
                        size_of_val(&timebuf)
                    )
                ),
                errhint!(
                    "If this has occurred more than once some data might be corrupted and you might need to choose an earlier recovery target."
                )
            );
        }

        DB_IN_PRODUCTION => {
            ereport!(
                LOG,
                errmsg!(
                    "database system was interrupted; last known up at %s",
                    str_time(
                        (*ControlFile).time,
                        timebuf.as_mut_ptr(),
                        size_of_val(&timebuf)
                    )
                )
            );
        }

        _ => {
            ereport!(
                FATAL,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!("control file contains invalid database cluster state")
            );
        }
    }

    /* This is just to allow attaching to startup process with a debugger */
    /* #ifdef XLOG_REPLAY_DELAY */
    #[cfg(XLOG_REPLAY_DELAY)]
    if (*ControlFile).state != DB_SHUTDOWNED {
        pg_usleep(60000000);
    }
    /* #endif */

    /*
     * Verify that pg_wal, pg_wal/archive_status, and pg_wal/summaries exist.
     * In cases where someone has performed a copy for PITR, these directories
     * may have been excluded and need to be re-created.
     */
    ValidateXLOGDirectoryStructure();

    /* Set up timeout handler needed to report startup progress. */
    if !IsBootstrapProcessingMode() {
        RegisterTimeout(
            STARTUP_PROGRESS_TIMEOUT,
            Some(startup_progress_timeout_handler),
        );
    }

    /*----------
     * If we previously crashed, perform a couple of actions:
     *
     * - The pg_wal directory may still include some temporary WAL segments
     *   used when creating a new segment, so perform some clean up to not
     *   bloat this path.  This is done first as there is no point to sync
     *   this temporary data.
     *
     * - There might be data which we had written, intending to fsync it, but
     *   which we had not actually fsync'd yet.  Therefore, a power failure in
     *   the near future might cause earlier unflushed writes to be lost, even
     *   though more recent data written to disk from here on would be
     *   persisted.  To avoid that, fsync the entire data directory.
     */
    if (*ControlFile).state != DB_SHUTDOWNED && (*ControlFile).state != DB_SHUTDOWNED_IN_RECOVERY {
        RemoveTempXlogFiles();
        SyncDataDirectory();
        didCrash = true;
    } else {
        didCrash = false;
    }

    /*
     * Prepare for WAL recovery if needed.
     *
     * InitWalRecovery analyzes the control file and the backup label file, if
     * any.  It updates the in-memory ControlFile buffer according to the
     * starting checkpoint, and sets InRecovery and ArchiveRecoveryRequested.
     * It also applies the tablespace map file, if any.
     */
    InitWalRecovery(
        ControlFile,
        &raw mut wasShutdown,
        &raw mut haveBackupLabel,
        &raw mut haveTblspcMap,
    );
    checkPoint = (*ControlFile).checkPointCopy;

    /* initialize shared memory variables from the checkpoint record */
    (*TransamVariables).nextXid = checkPoint.nextXid;
    (*TransamVariables).nextOid = checkPoint.nextOid;
    (*TransamVariables).oidCount = 0;
    MultiXactSetNextMXact(checkPoint.nextMulti, checkPoint.nextMultiOffset);
    AdvanceOldestClogXid(checkPoint.oldestXid);
    SetTransactionIdLimit(checkPoint.oldestXid, checkPoint.oldestXidDB);
    SetMultiXactIdLimit(checkPoint.oldestMulti, checkPoint.oldestMultiDB);
    SetCommitTsLimit(checkPoint.oldestCommitTsXid, checkPoint.newestCommitTsXid);

    /*
     * Clear out any old relcache cache files.  This is *necessary* if we do
     * any WAL replay, since that would probably result in the cache files
     * being out of sync with database reality.  In theory we could leave them
     * in place if the database had been cleanly shut down, but it seems
     * safest to just remove them always and let them be rebuilt during the
     * first backend startup.  These files needs to be removed from all
     * directories including pg_tblspc, however the symlinks are created only
     * after reading tablespace_map file in case of archive recovery from
     * backup, so needs to clear old relcache files here after creating
     * symlinks.
     */
    RelationCacheInitFileRemove();

    /*
     * Initialize replication slots, before there's a chance to remove
     * required resources.
     */
    StartupReplicationSlots();

    /*
     * Startup the logical decoding status with the last status stored in the
     * checkpoint record.
     */
    StartupLogicalDecodingStatus(checkPoint.logicalDecodingEnabled);

    /*
     * Startup logical state, needs to be setup now so we have proper data
     * during crash recovery.
     */
    StartupReorderBuffer();

    /*
     * Startup CLOG. This must be done after TransamVariables->nextXid has
     * been initialized and before we accept connections or begin WAL replay.
     */
    StartupCLOG();

    /*
     * Startup MultiXact. We need to do this early to be able to replay
     * truncations.
     */
    StartupMultiXact();

    /*
     * Ditto for commit timestamps.  Activate the facility if the setting is
     * enabled in the control file, as there should be no tracking of commit
     * timestamps done when the setting was disabled.  This facility can be
     * started or stopped when replaying a XLOG_PARAMETER_CHANGE record.
     */
    if (*ControlFile).track_commit_timestamp {
        StartupCommitTs();
    }

    /*
     * Recover knowledge about replay progress of known replication partners.
     */
    StartupReplicationOrigin();

    /*
     * Initialize unlogged LSN. On a clean shutdown, it's restored from the
     * control file. On recovery, all unlogged relations are blown away, so
     * the unlogged LSN counter can be reset too.
     */
    if (*ControlFile).state == DB_SHUTDOWNED {
        pg_atomic_write_membarrier_u64(&raw mut (*XLogCtl).unloggedLSN, (*ControlFile).unloggedLSN);
    } else {
        pg_atomic_write_membarrier_u64(&raw mut (*XLogCtl).unloggedLSN, FirstNormalUnloggedLSN);
    }

    /*
     * Copy any missing timeline history files between 'now' and the recovery
     * target timeline from archive to pg_wal. While we don't need those files
     * ourselves - the history file of the recovery target timeline covers all
     * the previous timelines in the history too - a cascading standby server
     * might be interested in them. Or, if you archive the WAL from this
     * server to a different archive than the primary, it'd be good for all
     * the history files to get archived there after failover, so that you can
     * use one of the old timelines as a PITR target. Timeline history files
     * are small, so it's better to copy them unnecessarily than not copy them
     * and regret later.
     */
    restoreTimeLineHistoryFiles(checkPoint.ThisTimeLineID, recoveryTargetTLI);

    /*
     * Before running in recovery, scan pg_twophase and fill in its status to
     * be able to work on entries generated by redo.  Doing a scan before
     * taking any recovery action has the merit to discard any 2PC files that
     * are newer than the first record to replay, saving from any conflicts at
     * replay.  This avoids as well any subsequent scans when doing recovery
     * of the on-disk two-phase data.
     */
    restoreTwoPhaseData();

    /*
     * When starting with crash recovery, reset pgstat data - it might not be
     * valid. Otherwise restore pgstat data. It's safe to do this here,
     * because postmaster will not yet have started any other processes.
     *
     * NB: Restoring replication slot stats relies on slot state to have
     * already been restored from disk.
     *
     * TODO: With a bit of extra work we could just start with a pgstat file
     * associated with the checkpoint redo location we're starting from.
     */
    if didCrash {
        pgstat_discard_stats();
    } else {
        pgstat_restore_stats();
    }

    lastFullPageWrites = checkPoint.fullPageWrites;

    /* RedoRecPtr = XLogCtl->RedoRecPtr = XLogCtl->Insert.RedoRecPtr = checkPoint.redo; */
    (*XLogCtl).Insert.RedoRecPtr = checkPoint.redo;
    (*XLogCtl).RedoRecPtr = checkPoint.redo;
    RedoRecPtr = checkPoint.redo;
    doPageWrites = lastFullPageWrites;

    /* REDO */
    if InRecovery {
        /* Initialize state for RecoveryInProgress() */
        SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
        if InArchiveRecovery {
            (*XLogCtl).SharedRecoveryState = RECOVERY_STATE_ARCHIVE;
        } else {
            (*XLogCtl).SharedRecoveryState = RECOVERY_STATE_CRASH;
        }
        SpinLockRelease(&raw mut (*XLogCtl).info_lck);

        /*
         * Update pg_control to show that we are recovering and to show the
         * selected checkpoint as the place we are starting from. We also mark
         * pg_control with any minimum recovery stop point obtained from a
         * backup history file.
         *
         * No need to hold ControlFileLock yet, we aren't up far enough.
         */
        UpdateControlFile();

        /*
         * If there was a backup label file, it's done its job and the info
         * has now been propagated into pg_control.  We must get rid of the
         * label file so that if we crash during recovery, we'll pick up at
         * the latest recovery restartpoint instead of going all the way back
         * to the backup start point.  It seems prudent though to just rename
         * the file out of the way rather than delete it completely.
         */
        if haveBackupLabel {
            unlink(BACKUP_LABEL_OLD.as_ptr());
            durable_rename(BACKUP_LABEL_FILE.as_ptr(), BACKUP_LABEL_OLD.as_ptr(), FATAL);
        }

        /*
         * If there was a tablespace_map file, it's done its job and the
         * symlinks have been created.  We must get rid of the map file so
         * that if we crash during recovery, we don't create symlinks again.
         * It seems prudent though to just rename the file out of the way
         * rather than delete it completely.
         */
        if haveTblspcMap {
            unlink(TABLESPACE_MAP_OLD.as_ptr());
            durable_rename(TABLESPACE_MAP.as_ptr(), TABLESPACE_MAP_OLD.as_ptr(), FATAL);
        }

        /*
         * Initialize our local copy of minRecoveryPoint.  When doing crash
         * recovery we want to replay up to the end of WAL.  Particularly, in
         * the case of a promoted standby minRecoveryPoint value in the
         * control file is only updated after the first checkpoint.  However,
         * if the instance crashes before the first post-recovery checkpoint
         * is completed then recovery will use a stale location causing the
         * startup process to think that there are still invalid page
         * references when checking for data consistency.
         */
        if InArchiveRecovery {
            LocalMinRecoveryPoint = (*ControlFile).minRecoveryPoint;
        } else {
            LocalMinRecoveryPoint = InvalidXLogRecPtr as XLogRecPtr;
        }

        /* Check that the GUCs used to generate the WAL allow recovery */
        CheckRequiredParameterValues();

        /*
         * We're in recovery, so unlogged relations may be trashed and must be
         * reset.  This should be done BEFORE allowing Hot Standby
         * connections, so that read-only backends don't try to read whatever
         * garbage is left over from before.
         */
        ResetUnloggedRelations(UNLOGGED_RELATION_CLEANUP);

        /*
         * Likewise, delete any saved transaction snapshot files that got left
         * behind by crashed backends.
         */
        DeleteAllExportedSnapshotFiles();

        /*
         * Initialize for Hot Standby, if enabled. We won't let backends in
         * yet, not until we've reached the min recovery point specified in
         * control file and we've established a recovery snapshot from a
         * running-xacts WAL record.
         */
        if ArchiveRecoveryRequested && EnableHotStandby {
            /* (uninitialized in the C; set by PrescanPreparedTransactions()) */
            let mut xids: *mut TransactionId = null_mut();
            let mut nxids: c_int = 0;

            ereport!(DEBUG1, errmsg_internal!("initializing for hot standby"));

            InitRecoveryTransactionEnvironment();

            if wasShutdown {
                oldestActiveXID = PrescanPreparedTransactions(&raw mut xids, &raw mut nxids);
            } else {
                oldestActiveXID = checkPoint.oldestActiveXid;
            }
            Assert!(TransactionIdIsValid(oldestActiveXID));

            /* Tell procarray about the range of xids it has to deal with */
            ProcArrayInitRecovery(XidFromFullTransactionId((*TransamVariables).nextXid));

            /*
             * Startup subtrans only.  CLOG, MultiXact and commit timestamp
             * have already been started up and other SLRUs are not maintained
             * during recovery and need not be started yet.
             */
            StartupSUBTRANS(oldestActiveXID);
            SetRecoverySubtransInitialized();

            /*
             * If we're beginning at a shutdown checkpoint, we know that
             * nothing was running on the primary at this point. So fake-up an
             * empty running-xacts record and use that here and now. Recover
             * additional standby state for prepared transactions.
             */
            if wasShutdown {
                /*
                 * uninitialized in the C; zeroed (its oldestDatabaseRunningXid
                 * is never set here)
                 */
                let mut running: RunningTransactionsData = core::mem::zeroed();
                let mut latestCompletedXid: TransactionId;

                /* Update pg_subtrans entries for any prepared transactions */
                StandbyRecoverPreparedTransactions();

                /*
                 * Construct a RunningTransactions snapshot representing a
                 * shut down server, with only prepared transactions still
                 * alive. We're never overflowed at this point because all
                 * subxids are listed with their parent prepared transactions.
                 */
                running.xcnt = nxids;
                running.subxcnt = 0;
                running.subxid_status = SUBXIDS_IN_SUBTRANS;
                running.nextXid = XidFromFullTransactionId(checkPoint.nextXid);
                running.oldestRunningXid = oldestActiveXID;
                latestCompletedXid = XidFromFullTransactionId(checkPoint.nextXid);
                TransactionIdRetreat(&raw mut latestCompletedXid);
                Assert!(TransactionIdIsNormal(latestCompletedXid));
                running.latestCompletedXid = latestCompletedXid;
                running.xids = xids;

                ProcArrayApplyRecoveryInfo(&raw mut running);
            }
        }

        /*
         * We're all set for replaying the WAL now. Do it.
         */
        PerformWalRecovery();
        performedWalRecovery = true;
    } else {
        performedWalRecovery = false;
    }

    /*
     * Finish WAL recovery.
     */
    endOfRecoveryInfo = FinishWalRecovery();
    EndOfLog = (*endOfRecoveryInfo).endOfLog;
    EndOfLogTLI = (*endOfRecoveryInfo).endOfLogTLI;
    abortedRecPtr = (*endOfRecoveryInfo).abortedRecPtr;
    missingContrecPtr = (*endOfRecoveryInfo).missingContrecPtr;

    /*
     * Reset ps status display, so as no information related to recovery shows
     * up.
     */
    set_ps_display(c"".as_ptr());

    /*
     * When recovering from a backup (we are in recovery, and archive recovery
     * was requested), complain if we did not roll forward far enough to reach
     * the point where the database is consistent.  For regular online
     * backup-from-primary, that means reaching the end-of-backup WAL record
     * (at which point we reset backupStartPoint to be Invalid), for
     * backup-from-replica (which can't inject records into the WAL stream),
     * that point is when we reach the minRecoveryPoint in pg_control (which
     * we purposefully copy last when backing up from a replica).  For
     * pg_rewind (which creates a backup_label with a method of "pg_rewind")
     * or snapshot-style backups (which don't), backupEndRequired will be set
     * to false.
     *
     * Note: it is indeed okay to look at the local variable
     * LocalMinRecoveryPoint here, even though ControlFile->minRecoveryPoint
     * might be further ahead --- ControlFile->minRecoveryPoint cannot have
     * been advanced beyond the WAL we processed.
     */
    if InRecovery
        && (EndOfLog < LocalMinRecoveryPoint || XLogRecPtrIsValid((*ControlFile).backupStartPoint))
    {
        /*
         * Ran off end of WAL before reaching end-of-backup WAL record, or
         * minRecoveryPoint. That's a bad sign, indicating that you tried to
         * recover from an online backup but never called pg_backup_stop(), or
         * you didn't archive all the WAL needed.
         */
        if ArchiveRecoveryRequested || (*ControlFile).backupEndRequired {
            if XLogRecPtrIsValid((*ControlFile).backupStartPoint)
                || (*ControlFile).backupEndRequired
            {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("WAL ends before end of online backup"),
                    errhint!(
                        "All WAL generated while online backup was taken must be available at recovery."
                    )
                );
            } else {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("WAL ends before consistent recovery point")
                );
            }
        }
    }

    /*
     * Reset unlogged relations to the contents of their INIT fork. This is
     * done AFTER recovery is complete so as to include any unlogged relations
     * created during recovery, but BEFORE recovery is marked as having
     * completed successfully. Otherwise we'd not retry if any of the post
     * end-of-recovery steps fail.
     */
    if InRecovery {
        ResetUnloggedRelations(UNLOGGED_RELATION_INIT);
    }

    /*
     * Pre-scan prepared transactions to find out the range of XIDs present.
     * This information is not quite needed yet, but it is positioned here so
     * as potential problems are detected before any on-disk change is done.
     */
    oldestActiveXID = PrescanPreparedTransactions(null_mut(), null_mut());

    /*
     * Allow ordinary WAL segment creation before possibly switching to a new
     * timeline, which creates a new segment, and after the last ReadRecord().
     */
    SetInstallXLogFileSegmentActive();

    /*
     * Consider whether we need to assign a new timeline ID.
     *
     * If we did archive recovery, we always assign a new ID.  This handles a
     * couple of issues.  If we stopped short of the end of WAL during
     * recovery, then we are clearly generating a new timeline and must assign
     * it a unique new ID.  Even if we ran to the end, modifying the current
     * last segment is problematic because it may result in trying to
     * overwrite an already-archived copy of that segment, and we encourage
     * DBAs to make their archive_commands reject that.  We can dodge the
     * problem by making the new active segment have a new timeline ID.
     *
     * In a normal crash recovery, we can just extend the timeline we were in.
     */
    newTLI = (*endOfRecoveryInfo).lastRecTLI;
    if ArchiveRecoveryRequested {
        newTLI = findNewestTimeLine(recoveryTargetTLI).wrapping_add(1);
        ereport!(LOG, errmsg!("selected new timeline ID: %u", newTLI));

        /*
         * Make a writable copy of the last WAL segment.  (Note that we also
         * have a copy of the last block of the old WAL in
         * endOfRecovery->lastPage; we will use that below.)
         */
        XLogInitNewTimeline(EndOfLogTLI, EndOfLog, newTLI);

        /*
         * Remove the signal files out of the way, so that we don't
         * accidentally re-enter archive recovery mode in a subsequent crash.
         */
        if (*endOfRecoveryInfo).standby_signal_file_found {
            durable_unlink(STANDBY_SIGNAL_FILE.as_ptr(), FATAL);
        }

        if (*endOfRecoveryInfo).recovery_signal_file_found {
            durable_unlink(RECOVERY_SIGNAL_FILE.as_ptr(), FATAL);
        }

        /*
         * Write the timeline history file, and have it archived. After this
         * point (or rather, as soon as the file is archived), the timeline
         * will appear as "taken" in the WAL archive and to any standby
         * servers.  If we crash before actually switching to the new
         * timeline, standby servers will nevertheless think that we switched
         * to the new timeline, and will try to connect to the new timeline.
         * To minimize the window for that, try to do as little as possible
         * between here and writing the end-of-recovery record.
         */
        writeTimeLineHistory(
            newTLI,
            recoveryTargetTLI,
            EndOfLog,
            (*endOfRecoveryInfo).recoveryStopReason,
        );

        ereport!(LOG, errmsg!("archive recovery complete"));
    }

    /* Save the selected TimeLineID in shared memory, too */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    (*XLogCtl).InsertTimeLineID = newTLI;
    (*XLogCtl).PrevTimeLineID = (*endOfRecoveryInfo).lastRecTLI;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    /*
     * Actually, if WAL ended in an incomplete record, skip the parts that
     * made it through and start writing after the portion that persisted.
     * (It's critical to first write an OVERWRITE_CONTRECORD message, which
     * we'll do as soon as we're open for writing new WAL.)
     */
    if XLogRecPtrIsValid(missingContrecPtr) {
        /*
         * We should only have a missingContrecPtr if we're not switching to a
         * new timeline. When a timeline switch occurs, WAL is copied from the
         * old timeline to the new only up to the end of the last complete
         * record, so there can't be an incomplete WAL record that we need to
         * disregard.
         */
        Assert!(newTLI == (*endOfRecoveryInfo).lastRecTLI);
        Assert!(XLogRecPtrIsValid(abortedRecPtr));
        EndOfLog = missingContrecPtr;
    }

    /*
     * Prepare to write WAL starting at EndOfLog location, and init xlog
     * buffer cache using the block containing the last record from the
     * previous incarnation.
     */
    Insert = &raw mut (*XLogCtl).Insert;
    (*Insert).PrevBytePos = XLogRecPtrToBytePos((*endOfRecoveryInfo).lastRec);
    (*Insert).CurrBytePos = XLogRecPtrToBytePos(EndOfLog);

    /*
     * Tricky point here: lastPage contains the *last* block that the LastRec
     * record spans, not the one it starts in.  The last block is indeed the
     * one we want to use.
     */
    if !EndOfLog.is_multiple_of(XLOG_BLCKSZ as uint64) {
        let page: *mut c_char;
        let len: c_int;
        let firstIdx: c_int;

        /* (the uint64 buffer index is converted to int) */
        firstIdx = XLogRecPtrToBufIdx(EndOfLog) as c_int;
        /* (the uint64 difference, below XLOG_BLCKSZ, is converted to int) */
        len = EndOfLog.wrapping_sub((*endOfRecoveryInfo).lastPageBeginPtr) as c_int;
        Assert!(len < XLOG_BLCKSZ);

        /* Copy the valid part of the last block, and zero the rest */
        /* (firstIdx * XLOG_BLCKSZ in int, as in the C) */
        page = (*XLogCtl)
            .pages
            .offset(firstIdx.wrapping_mul(XLOG_BLCKSZ) as isize);
        memcpy(
            page.cast::<c_void>(),
            (*endOfRecoveryInfo).lastPage.cast::<c_void>(),
            len as usize,
        );
        memset(
            page.offset(len as isize).cast::<c_void>(),
            0,
            XLOG_BLCKSZ.wrapping_sub(len) as usize,
        );

        pg_atomic_write_u64(
            (*XLogCtl).xlblocks.offset(firstIdx as isize),
            (*endOfRecoveryInfo)
                .lastPageBeginPtr
                .wrapping_add(XLOG_BLCKSZ as uint64),
        );
        (*XLogCtl).InitializedUpTo = (*endOfRecoveryInfo)
            .lastPageBeginPtr
            .wrapping_add(XLOG_BLCKSZ as uint64);
    } else {
        /*
         * There is no partial block to copy. Just set InitializedUpTo, and
         * let the first attempt to insert a log record to initialize the next
         * buffer.
         */
        (*XLogCtl).InitializedUpTo = EndOfLog;
    }

    /*
     * Update local and shared status.  This is OK to do without any locks
     * because no other process can be reading or writing WAL yet.
     */
    /* LogwrtResult.Write = LogwrtResult.Flush = EndOfLog; */
    LogwrtResult.Flush = EndOfLog;
    LogwrtResult.Write = EndOfLog;
    pg_atomic_write_u64(&raw mut (*XLogCtl).logInsertResult, EndOfLog);
    pg_atomic_write_u64(&raw mut (*XLogCtl).logWriteResult, EndOfLog);
    pg_atomic_write_u64(&raw mut (*XLogCtl).logFlushResult, EndOfLog);
    (*XLogCtl).LogwrtRqst.Write = EndOfLog;
    (*XLogCtl).LogwrtRqst.Flush = EndOfLog;

    /*
     * Preallocate additional log files, if wanted.
     */
    PreallocXlogFiles(EndOfLog, newTLI);

    /*
     * Okay, we're officially UP.
     */
    InRecovery = false;

    /* start the archive_timeout timer and LSN running */
    (*XLogCtl).lastSegSwitchTime = time(null_mut()) as pg_time_t;
    (*XLogCtl).lastSegSwitchLSN = EndOfLog;

    /* also initialize latestCompletedXid, to nextXid - 1 */
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
    (*TransamVariables).latestCompletedXid = (*TransamVariables).nextXid;
    FullTransactionIdRetreat(&raw mut (*TransamVariables).latestCompletedXid);
    LWLockRelease(ProcArrayLock());

    /*
     * Start up subtrans, if not already done for hot standby.  (commit
     * timestamps are started below, if necessary.)
     */
    if standbyState == STANDBY_DISABLED {
        StartupSUBTRANS(oldestActiveXID);
    }

    /*
     * Perform end of recovery actions for any SLRUs that need it.
     */
    TrimCLOG();
    TrimMultiXact();

    /*
     * Reload shared-memory state for prepared transactions.  This needs to
     * happen before renaming the last partial segment of the old timeline as
     * it may be possible that we have to recover some transactions from it.
     */
    RecoverPreparedTransactions();

    /* Shut down xlogreader */
    ShutdownWalRecovery();

    /* Enable WAL writes for this backend only. */
    LocalSetXLogInsertAllowed();

    /* If necessary, write overwrite-contrecord before doing anything else */
    if XLogRecPtrIsValid(abortedRecPtr) {
        Assert!(XLogRecPtrIsValid(missingContrecPtr));
        CreateOverwriteContrecordRecord(abortedRecPtr, missingContrecPtr, newTLI);
    }

    /*
     * Update full_page_writes in shared memory and write an XLOG_FPW_CHANGE
     * record before resource manager writes cleanup WAL records or checkpoint
     * record is written.
     */
    (*Insert).fullPageWrites = lastFullPageWrites;
    UpdateFullPageWrites();

    /*
     * Emit checkpoint or end-of-recovery record in XLOG, if required.
     */
    if performedWalRecovery {
        promoted = PerformRecoveryXLogAction();
    }

    /*
     * If any of the critical GUCs have changed, log them before we allow
     * backends to write WAL.
     */
    XLogReportParameters();

    /* If this is archive recovery, perform post-recovery cleanup actions. */
    if ArchiveRecoveryRequested {
        CleanupAfterArchiveRecovery(EndOfLogTLI, EndOfLog, newTLI);
    }

    INJECTION_POINT(c"promotion-after-wal-segment-cleanup".as_ptr(), null_mut());

    /*
     * Local WAL inserts enabled, so it's time to finish initialization of
     * commit timestamp.
     */
    CompleteCommitTsInitialization();

    /*
     * Update logical decoding status in shared memory and write an
     * XLOG_LOGICAL_DECODING_STATUS_CHANGE, if necessary.
     */
    UpdateLogicalDecodingStatusEndOfRecovery();

    /* Clean up EndOfWalRecoveryInfo data to appease Valgrind leak checking */
    if !(*endOfRecoveryInfo).lastPage.is_null() {
        pfree((*endOfRecoveryInfo).lastPage.cast::<c_void>());
    }
    pfree((*endOfRecoveryInfo).recoveryStopReason.cast::<c_void>());
    pfree(endOfRecoveryInfo.cast::<c_void>());

    /*
     * All done with end-of-recovery actions.
     *
     * Now allow backends to write WAL and update the control file status in
     * consequence.  SharedRecoveryState, that controls if backends can write
     * WAL, is updated while holding ControlFileLock to prevent other backends
     * to look at an inconsistent state of the control file in shared memory.
     * There is still a small window during which backends can write WAL and
     * the control file is still referring to a system not in DB_IN_PRODUCTION
     * state while looking at the on-disk control file.
     *
     * Also, we use info_lck to update SharedRecoveryState to ensure that
     * there are no race conditions concerning visibility of other recent
     * updates to shared memory.
     */
    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
    (*ControlFile).state = DB_IN_PRODUCTION;

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    (*XLogCtl).SharedRecoveryState = RECOVERY_STATE_DONE;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    UpdateControlFile();
    LWLockRelease(ControlFileLock());

    /*
     * Wake up the checkpointer process as there might be a request to disable
     * logical decoding by concurrent slot drop.
     */
    WakeupCheckpointer();

    /*
     * Wake up all waiters.  They need to report an error that recovery was
     * ended before reaching the target LSN.
     */
    WaitLSNWakeup(
        WAIT_LSN_TYPE_STANDBY_REPLAY,
        InvalidXLogRecPtr as XLogRecPtr,
    );
    WaitLSNWakeup(WAIT_LSN_TYPE_STANDBY_WRITE, InvalidXLogRecPtr as XLogRecPtr);
    WaitLSNWakeup(WAIT_LSN_TYPE_STANDBY_FLUSH, InvalidXLogRecPtr as XLogRecPtr);

    /*
     * Shutdown the recovery environment.  This must occur after
     * RecoverPreparedTransactions() (see notes in lock_twophase_recover())
     * and after switching SharedRecoveryState to RECOVERY_STATE_DONE so as
     * any session building a snapshot will not rely on KnownAssignedXids as
     * RecoveryInProgress() would return false at this stage.  This is
     * particularly critical for prepared 2PC transactions, that would still
     * need to be included in snapshots once recovery has ended.
     */
    if standbyState != STANDBY_DISABLED {
        ShutdownRecoveryTransactionEnvironment();
    }

    /*
     * If there were cascading standby servers connected to us, nudge any wal
     * sender processes to notice that we've been promoted.
     */
    WalSndWakeup(true, true);

    /*
     * If this was a promotion, request an (online) checkpoint now. This isn't
     * required for consistency, but the last restartpoint might be far back,
     * and in case of a crash, recovering from it might take a longer than is
     * appropriate now that we're not in standby mode anymore.
     */
    if promoted {
        RequestCheckpoint(CHECKPOINT_FORCE);
    }
}

/*
 * Callback from PerformWalRecovery(), called when we switch from crash
 * recovery to archive recovery mode.  Updates the control file accordingly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SwitchIntoArchiveRecovery(EndRecPtr: XLogRecPtr, replayTLI: TimeLineID) {
    /* initialize minRecoveryPoint to this record */
    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
    (*ControlFile).state = DB_IN_ARCHIVE_RECOVERY;
    if (*ControlFile).minRecoveryPoint < EndRecPtr {
        (*ControlFile).minRecoveryPoint = EndRecPtr;
        (*ControlFile).minRecoveryPointTLI = replayTLI;
    }
    /* update local copy */
    LocalMinRecoveryPoint = (*ControlFile).minRecoveryPoint;

    /*
     * The startup process can update its local copy of minRecoveryPoint from
     * this point.
     */
    updateMinRecoveryPoint = true;

    UpdateControlFile();

    /*
     * We update SharedRecoveryState while holding the lock on ControlFileLock
     * so both states are consistent in shared memory.
     */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    (*XLogCtl).SharedRecoveryState = RECOVERY_STATE_ARCHIVE;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    LWLockRelease(ControlFileLock());
}

/*
 * Callback from PerformWalRecovery(), called when we reach the end of backup.
 * Updates the control file accordingly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReachedEndOfBackup(EndRecPtr: XLogRecPtr, tli: TimeLineID) {
    /*
     * We have reached the end of base backup, as indicated by pg_control. The
     * data on disk is now consistent (unless minRecoveryPoint is further
     * ahead, which can happen if we crashed during previous recovery).  Reset
     * backupStartPoint and backupEndPoint, and update minRecoveryPoint to
     * make sure we don't allow starting up at an earlier point even if
     * recovery is stopped and restarted soon after this.
     */
    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);

    if (*ControlFile).minRecoveryPoint < EndRecPtr {
        (*ControlFile).minRecoveryPoint = EndRecPtr;
        (*ControlFile).minRecoveryPointTLI = tli;
    }

    (*ControlFile).backupStartPoint = InvalidXLogRecPtr as XLogRecPtr;
    (*ControlFile).backupEndPoint = InvalidXLogRecPtr as XLogRecPtr;
    (*ControlFile).backupEndRequired = false;
    UpdateControlFile();

    LWLockRelease(ControlFileLock());
}

/*
 * Perform whatever XLOG actions are necessary at end of REDO.
 *
 * The goal here is to make sure that we'll be able to recover properly if
 * we crash again. If we choose to write a checkpoint, we'll write a shutdown
 * checkpoint rather than an on-line one. This is not particularly critical,
 * but since we may be assigning a new TLI, using a shutdown checkpoint allows
 * us to have the rule that TLI only changes in shutdown checkpoints, which
 * allows some extra error checking in xlog_redo.
 */
unsafe fn PerformRecoveryXLogAction() -> bool {
    let mut promoted: bool = false;

    /*
     * Perform a checkpoint to update all our recovery activity to disk.
     *
     * Note that we write a shutdown checkpoint rather than an on-line one.
     * This is not particularly critical, but since we may be assigning a new
     * TLI, using a shutdown checkpoint allows us to have the rule that TLI
     * only changes in shutdown checkpoints, which allows some extra error
     * checking in xlog_redo.
     *
     * In promotion, only create a lightweight end-of-recovery record instead
     * of a full checkpoint. A checkpoint is requested later, after we're
     * fully out of recovery mode and already accepting queries.
     */
    if ArchiveRecoveryRequested && IsUnderPostmaster && PromoteIsTriggered() {
        promoted = true;

        /*
         * Insert a special WAL record to mark the end of recovery, since we
         * aren't doing a checkpoint. That means that the checkpointer process
         * may likely be in the middle of a time-smoothed restartpoint and
         * could continue to be for minutes after this.  That sounds strange,
         * but the effect is roughly the same and it would be stranger to try
         * to come out of the restartpoint and then checkpoint. We request a
         * checkpoint later anyway, just for safety.
         */
        CreateEndOfRecoveryRecord();
    } else {
        RequestCheckpoint(CHECKPOINT_END_OF_RECOVERY | CHECKPOINT_FAST | CHECKPOINT_WAIT);
    }

    promoted
}

/*
 * Is the system still in recovery?
 *
 * Unlike testing InRecovery, this works in any process that's connected to
 * shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RecoveryInProgress() -> bool {
    /*
     * We check shared state each time only until we leave recovery mode. We
     * can't re-enter recovery, so there's no need to keep checking after the
     * shared variable has once been seen false.
     */
    if !LocalRecoveryInProgress {
        false
    } else {
        /*
         * use volatile pointer to make sure we make a fresh read of the
         * shared variable.
         */
        let xlogctl: *mut XLogCtlData = XLogCtl;

        LocalRecoveryInProgress =
            core::ptr::read_volatile(&raw const (*xlogctl).SharedRecoveryState)
                != RECOVERY_STATE_DONE;

        /*
         * Note: We don't need a memory barrier when we're still in recovery.
         * We might exit recovery immediately after return, so the caller
         * can't rely on 'true' meaning that we're still in recovery anyway.
         */

        LocalRecoveryInProgress
    }
}

/*
 * Returns current recovery state from shared memory.
 *
 * This returned state is kept consistent with the contents of the control
 * file.  See details about the possible values of RecoveryState in xlog.h.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRecoveryState() -> RecoveryState {
    let retval: RecoveryState;

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    retval = (*XLogCtl).SharedRecoveryState;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    retval
}

/*
 * Is this process allowed to insert new WAL records?
 *
 * Ordinarily this is essentially equivalent to !RecoveryInProgress().
 * But we also have provisions for forcing the result "true" or "false"
 * within specific processes regardless of the global state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogInsertAllowed() -> bool {
    /*
     * If value is "unconditionally true" or "unconditionally false", just
     * return it.  This provides the normal fast path once recovery is known
     * done.
     */
    if LocalXLogInsertAllowed >= 0 {
        /* (bool) LocalXLogInsertAllowed */
        return LocalXLogInsertAllowed != 0;
    }

    /*
     * Else, must check to see if we're still in recovery.
     */
    if RecoveryInProgress() {
        return false;
    }

    /*
     * On exit from recovery, reset to "unconditionally true", since there is
     * no need to keep checking.
     */
    LocalXLogInsertAllowed = 1;
    true
}

/*
 * Make XLogInsertAllowed() return true in the current process only.
 *
 * Note: it is allowed to switch LocalXLogInsertAllowed back to -1 later,
 * and even call LocalSetXLogInsertAllowed() again after that.
 *
 * Returns the previous value of LocalXLogInsertAllowed.
 */
unsafe fn LocalSetXLogInsertAllowed() -> c_int {
    let oldXLogAllowed: c_int = LocalXLogInsertAllowed;

    LocalXLogInsertAllowed = 1;

    oldXLogAllowed
}

/*
 * Return the current Redo pointer from shared memory.
 *
 * As a side-effect, the local RedoRecPtr copy is updated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRedoRecPtr() -> XLogRecPtr {
    let ptr: XLogRecPtr;

    /*
     * The possibly not up-to-date copy in XlogCtl is enough. Even if we
     * grabbed a WAL insertion lock to read the authoritative value in
     * Insert->RedoRecPtr, someone might update it just after we've released
     * the lock.
     */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    ptr = (*XLogCtl).RedoRecPtr;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    if RedoRecPtr < ptr {
        RedoRecPtr = ptr;
    }

    RedoRecPtr
}

/*
 * Return information needed to decide whether a modified block needs a
 * full-page image to be included in the WAL record.
 *
 * The returned values are cached copies from backend-private memory, and
 * possibly out-of-date or, indeed, uninitialized, in which case they will
 * be InvalidXLogRecPtr and false, respectively.  XLogInsertRecord will
 * re-check them against up-to-date values, while holding the WAL insert lock.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFullPageWriteInfo(
    RedoRecPtr_p: *mut XLogRecPtr,
    doPageWrites_p: *mut bool,
) {
    *RedoRecPtr_p = RedoRecPtr;
    *doPageWrites_p = doPageWrites;
}

/*
 * GetInsertRecPtr -- Returns the current insert position.
 *
 * NOTE: The value *actually* returned is the position of the last full
 * xlog page. It lags behind the real insert position by at most 1 page.
 * For that, we don't need to scan through WAL insertion locks, and an
 * approximation is enough for the current usage of this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetInsertRecPtr() -> XLogRecPtr {
    let recptr: XLogRecPtr;

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    recptr = (*XLogCtl).LogwrtRqst.Write;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    recptr
}

/*
 * GetFlushRecPtr -- Returns the current flush position, ie, the last WAL
 * position known to be fsync'd to disk. This should only be used on a
 * system that is known not to be in recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFlushRecPtr(insertTLI: *mut TimeLineID) -> XLogRecPtr {
    Assert!((*XLogCtl).SharedRecoveryState == RECOVERY_STATE_DONE);

    RefreshXLogWriteResult(&raw mut LogwrtResult);

    /*
     * If we're writing and flushing WAL, the time line can't be changing, so
     * no lock is required.
     */
    if !insertTLI.is_null() {
        *insertTLI = (*XLogCtl).InsertTimeLineID;
    }

    LogwrtResult.Flush
}

/*
 * GetWALInsertionTimeLine -- Returns the current timeline of a system that
 * is not in recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetWALInsertionTimeLine() -> TimeLineID {
    Assert!((*XLogCtl).SharedRecoveryState == RECOVERY_STATE_DONE);

    /* Since the value can't be changing, no lock is required. */
    (*XLogCtl).InsertTimeLineID
}

/*
 * GetWALInsertionTimeLineIfSet -- If the system is not in recovery, returns
 * the WAL insertion timeline; else, returns 0. Wherever possible, use
 * GetWALInsertionTimeLine() instead, since it's cheaper. Note that this
 * function decides recovery has ended as soon as the insert TLI is set, which
 * happens before we set XLogCtl->SharedRecoveryState to RECOVERY_STATE_DONE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetWALInsertionTimeLineIfSet() -> TimeLineID {
    let insertTLI: TimeLineID;

    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    insertTLI = (*XLogCtl).InsertTimeLineID;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    insertTLI
}

/*
 * GetLastImportantRecPtr -- Returns the LSN of the last important record
 * inserted. All records not explicitly marked as unimportant are considered
 * important.
 *
 * The LSN is determined by computing the maximum of
 * WALInsertLocks[i].lastImportantAt.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLastImportantRecPtr() -> XLogRecPtr {
    let mut res: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut i: c_int;

    /* for (i = 0; i < NUM_XLOGINSERT_LOCKS; i++) */
    i = 0;
    while i < NUM_XLOGINSERT_LOCKS {
        let last_important: XLogRecPtr;

        /*
         * Need to take a lock to prevent torn reads of the LSN, which are
         * possible on some of the supported platforms. WAL insert locks only
         * support exclusive mode, so we have to use that.
         */
        LWLockAcquire(
            &raw mut (*WALInsertLocks.offset(i as isize)).l.lock,
            LW_EXCLUSIVE,
        );
        last_important = (*WALInsertLocks.offset(i as isize)).l.lastImportantAt;
        LWLockRelease(&raw mut (*WALInsertLocks.offset(i as isize)).l.lock);

        if res < last_important {
            res = last_important;
        }
        i += 1;
    }

    res
}

/*
 * Get the time and LSN of the last xlog segment switch
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLastSegSwitchData(lastSwitchLSN: *mut XLogRecPtr) -> pg_time_t {
    let result: pg_time_t;

    /* Need WALWriteLock, but shared lock is sufficient */
    LWLockAcquire(WALWriteLock(), LW_SHARED);
    result = (*XLogCtl).lastSegSwitchTime;
    *lastSwitchLSN = (*XLogCtl).lastSegSwitchLSN;
    LWLockRelease(WALWriteLock());

    result
}

/*
 * This must be called ONCE during postmaster or standalone-backend shutdown
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn ShutdownXLOG(code: c_int, arg: Datum) {
    pg_func!(ShutdownXLOG);

    /*
     * We should have an aux process resource owner to use, and we should not
     * be in a transaction that's installed some other resowner.
     */
    Assert!(!AuxProcessResourceOwner.is_null());
    Assert!(CurrentResourceOwner.is_null() || CurrentResourceOwner == AuxProcessResourceOwner);
    CurrentResourceOwner = AuxProcessResourceOwner;

    /* Don't be chatty in standalone mode */
    ereport!(
        if IsPostmasterEnvironment { LOG } else { NOTICE },
        errmsg!("shutting down")
    );

    /*
     * Signal walsenders to move to stopping state.
     */
    WalSndInitStopping();

    /*
     * Wait for WAL senders to be in stopping state.  This prevents commands
     * from writing new WAL.
     */
    WalSndWaitStopping();

    if RecoveryInProgress() {
        CreateRestartPoint(CHECKPOINT_IS_SHUTDOWN | CHECKPOINT_FAST);
    } else {
        /*
         * If archiving is enabled, rotate the last XLOG file so that all the
         * remaining records are archived (postmaster wakes up the archiver
         * process one more time at the end of shutdown). The checkpoint
         * record will go to the next XLOG file and won't be archived (yet).
         */
        if XLogArchivingActive() {
            RequestXLogSwitch(false);
        }

        CreateCheckPoint(CHECKPOINT_IS_SHUTDOWN | CHECKPOINT_FAST);
    }
}

/*
 * Format checkpoint request flags as a space-separated string for
 * log messages.
 */
unsafe fn CheckpointFlagsString(flags: c_int) -> *const c_char {
    static mut buf: [c_char; 128] = [0; 128];

    snprintf!(
        (&raw mut buf).cast::<c_char>(),
        size_of::<[c_char; 128]>(),
        "%s%s%s%s%s%s%s%s",
        if (flags & CHECKPOINT_IS_SHUTDOWN) != 0 {
            c" shutdown".as_ptr()
        } else {
            c"".as_ptr()
        },
        if (flags & CHECKPOINT_END_OF_RECOVERY) != 0 {
            c" end-of-recovery".as_ptr()
        } else {
            c"".as_ptr()
        },
        if (flags & CHECKPOINT_FAST) != 0 {
            c" fast".as_ptr()
        } else {
            c"".as_ptr()
        },
        if (flags & CHECKPOINT_FORCE) != 0 {
            c" force".as_ptr()
        } else {
            c"".as_ptr()
        },
        if (flags & CHECKPOINT_WAIT) != 0 {
            c" wait".as_ptr()
        } else {
            c"".as_ptr()
        },
        if (flags & CHECKPOINT_CAUSE_XLOG) != 0 {
            c" wal".as_ptr()
        } else {
            c"".as_ptr()
        },
        if (flags & CHECKPOINT_CAUSE_TIME) != 0 {
            c" time".as_ptr()
        } else {
            c"".as_ptr()
        },
        if (flags & CHECKPOINT_FLUSH_UNLOGGED) != 0 {
            c" flush-unlogged".as_ptr()
        } else {
            c"".as_ptr()
        }
    );

    (&raw const buf).cast::<c_char>()
}

/*
 * Log start of a checkpoint.
 */
unsafe fn LogCheckpointStart(flags: c_int, restartpoint: bool) {
    pg_func!(LogCheckpointStart);

    if restartpoint {
        ereport!(
            LOG,
            /* translator: the placeholder shows checkpoint options */
            errmsg!("restartpoint starting:%s", CheckpointFlagsString(flags))
        );
    } else {
        ereport!(
            LOG,
            /* translator: the placeholder shows checkpoint options */
            errmsg!("checkpoint starting:%s", CheckpointFlagsString(flags))
        );
    }
}

/*
 * Log end of a checkpoint.
 */
unsafe fn LogCheckpointEnd(restartpoint: bool, flags: c_int) {
    pg_func!(LogCheckpointEnd);
    let write_msecs: c_long;
    let sync_msecs: c_long;
    let total_msecs: c_long;
    let longest_msecs: c_long;
    let average_msecs: c_long;
    let mut average_sync_time: uint64;

    CheckpointStats.ckpt_end_t = GetCurrentTimestamp();

    write_msecs =
        TimestampDifferenceMilliseconds(CheckpointStats.ckpt_write_t, CheckpointStats.ckpt_sync_t);

    sync_msecs = TimestampDifferenceMilliseconds(
        CheckpointStats.ckpt_sync_t,
        CheckpointStats.ckpt_sync_end_t,
    );

    /* Accumulate checkpoint timing summary data, in milliseconds. */
    PendingCheckpointerStats.write_time = PendingCheckpointerStats
        .write_time
        .wrapping_add(write_msecs as PgStat_Counter);
    PendingCheckpointerStats.sync_time = PendingCheckpointerStats
        .sync_time
        .wrapping_add(sync_msecs as PgStat_Counter);

    /*
     * All of the published timing statistics are accounted for.  Only
     * continue if a log message is to be written.
     */
    if !log_checkpoints {
        return;
    }

    total_msecs =
        TimestampDifferenceMilliseconds(CheckpointStats.ckpt_start_t, CheckpointStats.ckpt_end_t);

    /*
     * Timing values returned from CheckpointStats are in microseconds.
     * Convert to milliseconds for consistent printing.
     */
    longest_msecs = (CheckpointStats.ckpt_longest_sync.wrapping_add(999) / 1000) as c_long;

    average_sync_time = 0;
    if CheckpointStats.ckpt_sync_rels > 0 {
        /* (the int, positive here, is converted to uint64) */
        average_sync_time =
            CheckpointStats.ckpt_agg_sync_time / (CheckpointStats.ckpt_sync_rels as uint64);
    }
    average_msecs = (average_sync_time.wrapping_add(999) / 1000) as c_long;

    /*
     * ControlFileLock is not required to see ControlFile->checkPoint and
     * ->checkPointCopy here as we are the only updator of those variables at
     * this moment.
     */
    /*
     * The two (int) conversions of the distances in kB are
     * double_to_int_as_c: a distance of 2 TB or more between checkpoints
     * (max_wal_size allows it) leaves the int range, where the C's
     * conversion is undefined and compiled C gives the CPU's result.
     */
    if restartpoint {
        ereport!(
            LOG,
            errmsg!(
                "restartpoint complete:%s: wrote %d buffers (%.1f%%), wrote %d SLRU buffers; %d WAL file(s) added, %d removed, %d recycled; write=%ld.%03d s, sync=%ld.%03d s, total=%ld.%03d s; sync files=%d, longest=%ld.%03d s, average=%ld.%03d s; distance=%d kB, estimate=%d kB; lsn=%X/%08X, redo lsn=%X/%08X",
                CheckpointFlagsString(flags),
                CheckpointStats.ckpt_bufs_written,
                CheckpointStats.ckpt_bufs_written as c_double * 100.0 / NBuffers as c_double,
                CheckpointStats.ckpt_slru_written,
                CheckpointStats.ckpt_segs_added,
                CheckpointStats.ckpt_segs_removed,
                CheckpointStats.ckpt_segs_recycled,
                write_msecs / 1000,
                (write_msecs % 1000) as c_int,
                sync_msecs / 1000,
                (sync_msecs % 1000) as c_int,
                total_msecs / 1000,
                (total_msecs % 1000) as c_int,
                CheckpointStats.ckpt_sync_rels,
                longest_msecs / 1000,
                (longest_msecs % 1000) as c_int,
                average_msecs / 1000,
                (average_msecs % 1000) as c_int,
                cconv::double_to_int_as_c(PrevCheckPointDistance / 1024.0),
                cconv::double_to_int_as_c(CheckPointDistanceEstimate / 1024.0),
                /* LSN_FORMAT_ARGS(ControlFile->checkPoint) */
                ((*ControlFile).checkPoint >> 32) as uint32,
                (*ControlFile).checkPoint as uint32,
                /* LSN_FORMAT_ARGS(ControlFile->checkPointCopy.redo) */
                ((*ControlFile).checkPointCopy.redo >> 32) as uint32,
                (*ControlFile).checkPointCopy.redo as uint32
            )
        );
    } else {
        ereport!(
            LOG,
            errmsg!(
                "checkpoint complete:%s: wrote %d buffers (%.1f%%), wrote %d SLRU buffers; %d WAL file(s) added, %d removed, %d recycled; write=%ld.%03d s, sync=%ld.%03d s, total=%ld.%03d s; sync files=%d, longest=%ld.%03d s, average=%ld.%03d s; distance=%d kB, estimate=%d kB; lsn=%X/%08X, redo lsn=%X/%08X",
                CheckpointFlagsString(flags),
                CheckpointStats.ckpt_bufs_written,
                CheckpointStats.ckpt_bufs_written as c_double * 100.0 / NBuffers as c_double,
                CheckpointStats.ckpt_slru_written,
                CheckpointStats.ckpt_segs_added,
                CheckpointStats.ckpt_segs_removed,
                CheckpointStats.ckpt_segs_recycled,
                write_msecs / 1000,
                (write_msecs % 1000) as c_int,
                sync_msecs / 1000,
                (sync_msecs % 1000) as c_int,
                total_msecs / 1000,
                (total_msecs % 1000) as c_int,
                CheckpointStats.ckpt_sync_rels,
                longest_msecs / 1000,
                (longest_msecs % 1000) as c_int,
                average_msecs / 1000,
                (average_msecs % 1000) as c_int,
                cconv::double_to_int_as_c(PrevCheckPointDistance / 1024.0),
                cconv::double_to_int_as_c(CheckPointDistanceEstimate / 1024.0),
                /* LSN_FORMAT_ARGS(ControlFile->checkPoint) */
                ((*ControlFile).checkPoint >> 32) as uint32,
                (*ControlFile).checkPoint as uint32,
                /* LSN_FORMAT_ARGS(ControlFile->checkPointCopy.redo) */
                ((*ControlFile).checkPointCopy.redo >> 32) as uint32,
                (*ControlFile).checkPointCopy.redo as uint32
            )
        );
    }
}

/*
 * Update the estimate of distance between checkpoints.
 *
 * The estimate is used to calculate the number of WAL segments to keep
 * preallocated, see XLOGfileslop().
 */
unsafe fn UpdateCheckPointDistanceEstimate(nbytes: uint64) {
    /*
     * To estimate the number of segments consumed between checkpoints, keep a
     * moving average of the amount of WAL generated in previous checkpoint
     * cycles. However, if the load is bursty, with quiet periods and busy
     * periods, we want to cater for the peak load. So instead of a plain
     * moving average, let the average decline slowly if the previous cycle
     * used less WAL than estimated, but bump it up immediately if it used
     * more.
     *
     * When checkpoints are triggered by max_wal_size, this should converge to
     * CheckpointSegments * wal_segment_size,
     *
     * Note: This doesn't pay any attention to what caused the checkpoint.
     * Checkpoints triggered manually with CHECKPOINT command, or by e.g.
     * starting a base backup, are counted the same as those created
     * automatically. The slow-decline will largely mask them out, if they are
     * not frequent. If they are frequent, it seems reasonable to count them
     * in as any others; if you issue a manual checkpoint every 5 minutes and
     * never let a timed checkpoint happen, it makes sense to base the
     * preallocation on that 5 minute interval rather than whatever
     * checkpoint_timeout is set to.
     */
    PrevCheckPointDistance = nbytes as c_double;
    /* (the uint64 is converted to double for the comparison) */
    if CheckPointDistanceEstimate < nbytes as c_double {
        CheckPointDistanceEstimate = nbytes as c_double;
    } else {
        CheckPointDistanceEstimate =
            0.90 * CheckPointDistanceEstimate + 0.10 * (nbytes as c_double);
    }
}

/*
 * Update the ps display for a process running a checkpoint.  Note that
 * this routine should not do any allocations so as it can be called
 * from a critical section.
 */
unsafe fn update_checkpoint_display(flags: c_int, restartpoint: bool, reset: bool) {
    /*
     * The status is reported only for end-of-recovery and shutdown
     * checkpoints or shutdown restartpoints.  Updating the ps display is
     * useful in those situations as it may not be possible to rely on
     * pg_stat_activity to see the status of the checkpointer or the startup
     * process.
     */
    if (flags & (CHECKPOINT_END_OF_RECOVERY | CHECKPOINT_IS_SHUTDOWN)) == 0 {
        return;
    }

    if reset {
        set_ps_display(c"".as_ptr());
    } else {
        let mut activitymsg: [c_char; 128] = [0; 128];

        snprintf!(
            activitymsg.as_mut_ptr(),
            size_of_val(&activitymsg),
            "performing %s%s%s",
            if (flags & CHECKPOINT_END_OF_RECOVERY) != 0 {
                c"end-of-recovery ".as_ptr()
            } else {
                c"".as_ptr()
            },
            if (flags & CHECKPOINT_IS_SHUTDOWN) != 0 {
                c"shutdown ".as_ptr()
            } else {
                c"".as_ptr()
            },
            if restartpoint {
                c"restartpoint".as_ptr()
            } else {
                c"checkpoint".as_ptr()
            }
        );
        set_ps_display(activitymsg.as_ptr());
    }
}

/*
 * Perform a checkpoint --- either during shutdown, or on-the-fly
 *
 * flags is a bitwise OR of the following:
 *	CHECKPOINT_IS_SHUTDOWN: checkpoint is for database shutdown.
 *	CHECKPOINT_END_OF_RECOVERY: checkpoint is for end of WAL recovery.
 *	CHECKPOINT_FAST: finish the checkpoint ASAP, ignoring
 *		checkpoint_completion_target parameter.
 *	CHECKPOINT_FORCE: force a checkpoint even if no XLOG activity has occurred
 *		since the last one (implied by CHECKPOINT_IS_SHUTDOWN or
 *		CHECKPOINT_END_OF_RECOVERY).
 *	CHECKPOINT_FLUSH_UNLOGGED: also flush buffers of unlogged tables.
 *
 * Note: flags contains other bits, of interest here only for logging purposes.
 * In particular note that this routine is synchronous and does not pay
 * attention to CHECKPOINT_WAIT.
 *
 * If !shutdown then we are writing an online checkpoint. An XLOG_CHECKPOINT_REDO
 * record is inserted into WAL at the logical location of the checkpoint, before
 * flushing anything to disk, and when the checkpoint is eventually completed,
 * and it is from this point that WAL replay will begin in the case of a recovery
 * from this checkpoint. Once everything is written to disk, an
 * XLOG_CHECKPOINT_ONLINE record is written to complete the checkpoint, and
 * points back to the earlier XLOG_CHECKPOINT_REDO record. This mechanism allows
 * other write-ahead log records to be written while the checkpoint is in
 * progress, but we must be very careful about order of operations. This function
 * may take many minutes to execute on a busy system.
 *
 * On the other hand, when shutdown is true, concurrent insertion into the
 * write-ahead log is impossible, so there is no need for two separate records.
 * In this case, we only insert an XLOG_CHECKPOINT_SHUTDOWN record, and it's
 * both the record marking the completion of the checkpoint and the location
 * from which WAL replay would begin if needed.
 *
 * Returns true if a new checkpoint was performed, or false if it was skipped
 * because the system was idle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateCheckPoint(flags: c_int) -> bool {
    pg_func!(CreateCheckPoint);
    let shutdown: bool;
    /*
     * uninitialized in the C, then cleared by the MemSet() below before any
     * field is set: its padding is zero in the record and the control file
     */
    let mut checkPoint: CheckPoint = core::mem::zeroed();
    let recptr: XLogRecPtr;
    let mut _logSegNo: XLogSegNo = 0;
    let Insert: *mut XLogCtlInsert = &raw mut (*XLogCtl).Insert;
    let freespace: uint32;
    let PriorRedoPtr: XLogRecPtr;
    let last_important_lsn: XLogRecPtr;
    let mut vxids: *mut VirtualTransactionId;
    let mut nvxids: c_int = 0;
    let mut oldXLogAllowed: c_int = 0;

    /*
     * An end-of-recovery checkpoint is really a shutdown checkpoint, just
     * issued at a different time.
     */
    #[allow(clippy::needless_bool_assign)] /* the C's if/else */
    if (flags & (CHECKPOINT_IS_SHUTDOWN | CHECKPOINT_END_OF_RECOVERY)) != 0 {
        shutdown = true;
    } else {
        shutdown = false;
    }

    /* sanity check */
    if RecoveryInProgress() && (flags & CHECKPOINT_END_OF_RECOVERY) == 0 {
        elog!(ERROR, "can't create a checkpoint during recovery");
    }

    /*
     * Prepare to accumulate statistics.
     *
     * Note: because it is possible for log_checkpoints to change while a
     * checkpoint proceeds, we always accumulate stats, even if
     * log_checkpoints is currently off.
     */
    MemSet(
        &raw mut CheckpointStats,
        0,
        size_of::<CheckpointStatsData>(),
    );
    CheckpointStats.ckpt_start_t = GetCurrentTimestamp();

    /*
     * Let smgr prepare for checkpoint; this has to happen outside the
     * critical section and before we determine the REDO pointer.  Note that
     * smgr must not do anything that'd have to be undone if we decide no
     * checkpoint is needed.
     */
    SyncPreCheckpoint();

    /* Run these points outside the critical section. */
    INJECTION_POINT(c"create-checkpoint-initial".as_ptr(), null_mut());
    INJECTION_POINT_LOAD(c"create-checkpoint-run".as_ptr());

    /*
     * Use a critical section to force system panic if we have trouble.
     */
    START_CRIT_SECTION();

    if shutdown {
        LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
        (*ControlFile).state = DB_SHUTDOWNING;
        UpdateControlFile();
        LWLockRelease(ControlFileLock());
    }

    /* Begin filling in the checkpoint WAL record */
    MemSet(&raw mut checkPoint, 0, size_of::<CheckPoint>());
    checkPoint.time = time(null_mut()) as pg_time_t;

    /*
     * For Hot Standby, derive the oldestActiveXid before we fix the redo
     * pointer. This allows us to begin accumulating changes to assemble our
     * starting snapshot of locks and transactions.
     */
    if !shutdown && XLogStandbyInfoActive() {
        checkPoint.oldestActiveXid = GetOldestActiveTransactionId(false, true);
    } else {
        checkPoint.oldestActiveXid = InvalidTransactionId;
    }

    /*
     * Get location of last important record before acquiring insert locks (as
     * GetLastImportantRecPtr() also locks WAL locks).
     */
    last_important_lsn = GetLastImportantRecPtr();

    /*
     * If this isn't a shutdown or forced checkpoint, and if there has been no
     * WAL activity requiring a checkpoint, skip it.  The idea here is to
     * avoid inserting duplicate checkpoints when the system is idle.
     */
    if (flags & (CHECKPOINT_IS_SHUTDOWN | CHECKPOINT_END_OF_RECOVERY | CHECKPOINT_FORCE)) == 0 {
        if last_important_lsn == (*ControlFile).checkPoint {
            END_CRIT_SECTION();
            ereport!(
                DEBUG1,
                errmsg_internal!("checkpoint skipped because system is idle")
            );
            return false;
        }
    }

    /*
     * An end-of-recovery checkpoint is created before anyone is allowed to
     * write WAL. To allow us to write the checkpoint record, temporarily
     * enable XLogInsertAllowed.
     */
    if (flags & CHECKPOINT_END_OF_RECOVERY) != 0 {
        oldXLogAllowed = LocalSetXLogInsertAllowed();
    }

    checkPoint.ThisTimeLineID = (*XLogCtl).InsertTimeLineID;
    if (flags & CHECKPOINT_END_OF_RECOVERY) != 0 {
        checkPoint.PrevTimeLineID = (*XLogCtl).PrevTimeLineID;
    } else {
        checkPoint.PrevTimeLineID = checkPoint.ThisTimeLineID;
    }

    /*
     * We must block concurrent insertions while examining insert state.
     */
    WALInsertLockAcquireExclusive();

    checkPoint.fullPageWrites = (*Insert).fullPageWrites;
    checkPoint.wal_level = wal_level;

    if shutdown {
        let mut curInsert: XLogRecPtr = XLogBytePosToRecPtr((*Insert).CurrBytePos);

        /*
         * Compute new REDO record ptr = location of next XLOG record.
         *
         * Since this is a shutdown checkpoint, there can't be any concurrent
         * WAL insertion.
         */
        /* (the uint64 macro value, below XLOG_BLCKSZ, is converted to uint32) */
        freespace = INSERT_FREESPACE(curInsert) as uint32;
        if freespace == 0 {
            if XLogSegmentOffset(curInsert, wal_segment_size) == 0 {
                curInsert = curInsert.wrapping_add(SizeOfXLogLongPHD as uint64);
            } else {
                curInsert = curInsert.wrapping_add(SizeOfXLogShortPHD as uint64);
            }
        }
        checkPoint.redo = curInsert;

        /*
         * Here we update the shared RedoRecPtr for future XLogInsert calls;
         * this must be done while holding all the insertion locks.
         *
         * Note: if we fail to complete the checkpoint, RedoRecPtr will be
         * left pointing past where it really needs to point.  This is okay;
         * the only consequence is that XLogInsert might back up whole buffers
         * that it didn't really need to.  We can't postpone advancing
         * RedoRecPtr because XLogInserts that happen while we are dumping
         * buffers must assume that their buffer changes are not included in
         * the checkpoint.
         */
        /* RedoRecPtr = XLogCtl->Insert.RedoRecPtr = checkPoint.redo; */
        (*XLogCtl).Insert.RedoRecPtr = checkPoint.redo;
        RedoRecPtr = (*XLogCtl).Insert.RedoRecPtr;
    }

    /*
     * Now we can release the WAL insertion locks, allowing other xacts to
     * proceed while we are flushing disk buffers.
     */
    WALInsertLockRelease();

    /*
     * If this is an online checkpoint, we have not yet determined the redo
     * point. We do so now by inserting the special XLOG_CHECKPOINT_REDO
     * record; the LSN at which it starts becomes the new redo pointer. We
     * don't do this for a shutdown checkpoint, because in that case no WAL
     * can be written between the redo point and the insertion of the
     * checkpoint record itself, so the checkpoint record itself serves to
     * mark the redo point.
     */
    if !shutdown {
        /* uninitialized in the C; its one field is set below */
        let mut redo_rec: xl_checkpoint_redo = core::mem::zeroed();

        WALInsertLockAcquire();
        redo_rec.wal_level = wal_level;
        WALInsertLockRelease();

        /* Include WAL level in record for WAL summarizer's benefit. */
        XLogBeginInsert();
        XLogRegisterData(
            (&raw const redo_rec).cast::<c_void>(),
            size_of::<xl_checkpoint_redo>() as uint32,
        );
        XLogInsert(RM_XLOG_ID as RmgrId, XLOG_CHECKPOINT_REDO as uint8);

        /*
         * XLogInsertRecord will have updated XLogCtl->Insert.RedoRecPtr in
         * shared memory and RedoRecPtr in backend-local memory, but we need
         * to copy that into the record that will be inserted when the
         * checkpoint is complete.
         */
        checkPoint.redo = RedoRecPtr;
    }

    /* Update the info_lck-protected copy of RedoRecPtr as well */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    (*XLogCtl).RedoRecPtr = checkPoint.redo;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    /*
     * If enabled, log checkpoint start.  We postpone this until now so as not
     * to log anything if we decided to skip the checkpoint.
     */
    if log_checkpoints {
        LogCheckpointStart(flags, false);
    }

    INJECTION_POINT_CACHED(c"create-checkpoint-run".as_ptr(), null_mut());

    /* Update the process title */
    update_checkpoint_display(flags, false, false);

    /* TRACE_POSTGRESQL_CHECKPOINT_START(flags); */

    /*
     * Get the other info we need for the checkpoint record.
     *
     * We don't need to save oldestClogXid in the checkpoint, it only matters
     * for the short period in which clog is being truncated, and if we crash
     * during that we'll redo the clog truncation and fix up oldestClogXid
     * there.
     */
    LWLockAcquire(XidGenLock(), LW_SHARED);
    checkPoint.nextXid = (*TransamVariables).nextXid;
    checkPoint.oldestXid = (*TransamVariables).oldestXid;
    checkPoint.oldestXidDB = (*TransamVariables).oldestXidDB;
    LWLockRelease(XidGenLock());

    LWLockAcquire(CommitTsLock(), LW_SHARED);
    checkPoint.oldestCommitTsXid = (*TransamVariables).oldestCommitTsXid;
    checkPoint.newestCommitTsXid = (*TransamVariables).newestCommitTsXid;
    LWLockRelease(CommitTsLock());

    LWLockAcquire(OidGenLock(), LW_SHARED);
    checkPoint.nextOid = (*TransamVariables).nextOid;
    if !shutdown {
        checkPoint.nextOid = checkPoint
            .nextOid
            .wrapping_add((*TransamVariables).oidCount);
    }
    LWLockRelease(OidGenLock());

    checkPoint.logicalDecodingEnabled = IsLogicalDecodingEnabled();

    MultiXactGetCheckptMulti(
        shutdown,
        &raw mut checkPoint.nextMulti,
        &raw mut checkPoint.nextMultiOffset,
        &raw mut checkPoint.oldestMulti,
        &raw mut checkPoint.oldestMultiDB,
    );

    /*
     * Having constructed the checkpoint record, ensure all shmem disk buffers
     * and commit-log buffers are flushed to disk.
     *
     * This I/O could fail for various reasons.  If so, we will fail to
     * complete the checkpoint, but there is no reason to force a system
     * panic. Accordingly, exit critical section while doing it.
     */
    END_CRIT_SECTION();

    /*
     * In some cases there are groups of actions that must all occur on one
     * side or the other of a checkpoint record. Before flushing the
     * checkpoint record we must explicitly wait for any backend currently
     * performing those groups of actions.
     *
     * One example is end of transaction, so we must wait for any transactions
     * that are currently in commit critical sections.  If an xact inserted
     * its commit record into XLOG just before the REDO point, then a crash
     * restart from the REDO point would not replay that record, which means
     * that our flushing had better include the xact's update of pg_xact.  So
     * we wait till he's out of his commit critical section before proceeding.
     * See notes in RecordTransactionCommit().
     *
     * Because we've already released the insertion locks, this test is a bit
     * fuzzy: it is possible that we will wait for xacts we didn't really need
     * to wait for.  But the delay should be short and it seems better to make
     * checkpoint take a bit longer than to hold off insertions longer than
     * necessary. (In fact, the whole reason we have this issue is that xact.c
     * does commit record XLOG insertion and clog update as two separate steps
     * protected by different locks, but again that seems best on grounds of
     * minimizing lock contention.)
     *
     * A transaction that has not yet set delayChkptFlags when we look cannot
     * be at risk, since it has not inserted its commit record yet; and one
     * that's already cleared it is not at risk either, since it's done fixing
     * clog and we will correctly flush the update below.  So we cannot miss
     * any xacts we need to wait for.
     */
    vxids = GetVirtualXIDsDelayingChkpt(&raw mut nvxids, DELAY_CHKPT_START);
    if nvxids > 0 {
        /* do { ... } while (HaveVirtualXIDsDelayingChkpt(...)); */
        loop {
            /*
             * Keep absorbing fsync requests while we wait. There could even
             * be a deadlock if we don't, if the process that prevents the
             * checkpoint is trying to add a request to the queue.
             */
            AbsorbSyncRequests();

            pgstat_report_wait_start(WAIT_EVENT_CHECKPOINT_DELAY_START as uint32);
            pg_usleep(10000); /* wait for 10 msec */
            pgstat_report_wait_end();
            if !HaveVirtualXIDsDelayingChkpt(vxids, nvxids, DELAY_CHKPT_START) {
                break;
            }
        }
    }
    pfree(vxids.cast::<c_void>());

    CheckPointGuts(checkPoint.redo, flags);

    vxids = GetVirtualXIDsDelayingChkpt(&raw mut nvxids, DELAY_CHKPT_COMPLETE);
    if nvxids > 0 {
        /* do { ... } while (HaveVirtualXIDsDelayingChkpt(...)); */
        loop {
            AbsorbSyncRequests();

            pgstat_report_wait_start(WAIT_EVENT_CHECKPOINT_DELAY_COMPLETE as uint32);
            pg_usleep(10000); /* wait for 10 msec */
            pgstat_report_wait_end();
            if !HaveVirtualXIDsDelayingChkpt(vxids, nvxids, DELAY_CHKPT_COMPLETE) {
                break;
            }
        }
    }
    pfree(vxids.cast::<c_void>());

    /*
     * Take a snapshot of running transactions and write this to WAL. This
     * allows us to reconstruct the state of running transactions during
     * archive recovery, if required. Skip, if this info disabled.
     *
     * If we are shutting down, or Startup process is completing crash
     * recovery we don't need to write running xact data.
     */
    if !shutdown && XLogStandbyInfoActive() {
        LogStandbySnapshot();
    }

    START_CRIT_SECTION();

    /*
     * Now insert the checkpoint record into XLOG.
     */
    XLogBeginInsert();
    XLogRegisterData(
        (&raw const checkPoint).cast::<c_void>(),
        size_of::<CheckPoint>() as uint32,
    );
    recptr = XLogInsert(
        RM_XLOG_ID as RmgrId,
        if shutdown {
            XLOG_CHECKPOINT_SHUTDOWN as uint8
        } else {
            XLOG_CHECKPOINT_ONLINE as uint8
        },
    );

    XLogFlush(recptr);

    /*
     * We mustn't write any new WAL after a shutdown checkpoint, or it will be
     * overwritten at next startup.  No-one should even try, this just allows
     * sanity-checking.  In the case of an end-of-recovery checkpoint, we want
     * to just temporarily disable writing until the system has exited
     * recovery.
     */
    if shutdown {
        if (flags & CHECKPOINT_END_OF_RECOVERY) != 0 {
            LocalXLogInsertAllowed = oldXLogAllowed;
        } else {
            LocalXLogInsertAllowed = 0; /* never again write WAL */
        }
    }

    /*
     * We now have ProcLastRecPtr = start of actual checkpoint record, recptr
     * = end of actual checkpoint record.
     */
    if shutdown && checkPoint.redo != ProcLastRecPtr {
        ereport!(
            PANIC,
            errmsg!("concurrent write-ahead log activity while database system is shutting down")
        );
    }

    /*
     * Remember the prior checkpoint's redo ptr for
     * UpdateCheckPointDistanceEstimate()
     */
    PriorRedoPtr = (*ControlFile).checkPointCopy.redo;

    /*
     * Update the control file.
     */
    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
    if shutdown {
        (*ControlFile).state = DB_SHUTDOWNED;
    }
    (*ControlFile).checkPoint = ProcLastRecPtr;
    (*ControlFile).checkPointCopy = checkPoint;
    /* crash recovery should always recover to the end of WAL */
    (*ControlFile).minRecoveryPoint = InvalidXLogRecPtr as XLogRecPtr;
    (*ControlFile).minRecoveryPointTLI = 0;

    /*
     * Persist unloggedLSN value. It's reset on crash recovery, so this goes
     * unused on non-shutdown checkpoints, but seems useful to store it always
     * for debugging purposes.
     */
    (*ControlFile).unloggedLSN = pg_atomic_read_membarrier_u64(&raw mut (*XLogCtl).unloggedLSN);

    UpdateControlFile();
    LWLockRelease(ControlFileLock());

    /*
     * We are now done with critical updates; no need for system panic if we
     * have trouble while fooling with old log segments.
     */
    END_CRIT_SECTION();

    /*
     * WAL summaries end when the next XLOG_CHECKPOINT_REDO or
     * XLOG_CHECKPOINT_SHUTDOWN record is reached. This is the first point
     * where (a) we're not inside of a critical section and (b) we can be
     * certain that the relevant record has been flushed to disk, which must
     * happen before it can be summarized.
     *
     * If this is a shutdown checkpoint, then this happens reasonably
     * promptly: we've only just inserted and flushed the
     * XLOG_CHECKPOINT_SHUTDOWN record. If this is not a shutdown checkpoint,
     * then this might not be very prompt at all: the XLOG_CHECKPOINT_REDO
     * record was written before we began flushing data to disk, and that
     * could be many minutes ago at this point. However, we don't XLogFlush()
     * after inserting that record, so we're not guaranteed that it's on disk
     * until after the above call that flushes the XLOG_CHECKPOINT_ONLINE
     * record.
     */
    WakeupWalSummarizer();

    /*
     * Let smgr do post-checkpoint cleanup (eg, deleting old files).
     */
    SyncPostCheckpoint();

    /*
     * Update the average distance between checkpoints if the prior checkpoint
     * exists.
     */
    if XLogRecPtrIsValid(PriorRedoPtr) {
        UpdateCheckPointDistanceEstimate(RedoRecPtr.wrapping_sub(PriorRedoPtr));
    }

    INJECTION_POINT(c"checkpoint-before-old-wal-removal".as_ptr(), null_mut());

    /*
     * Delete old log files, those no longer needed for last checkpoint to
     * prevent the disk holding the xlog from growing full.
     */
    XLByteToSeg(RedoRecPtr, &raw mut _logSegNo, wal_segment_size);
    KeepLogSeg(recptr, &raw mut _logSegNo);
    if InvalidateObsoleteReplicationSlots(
        (RS_INVAL_WAL_REMOVED | RS_INVAL_IDLE_TIMEOUT) as uint32,
        _logSegNo,
        InvalidOid,
        InvalidTransactionId,
    ) {
        /*
         * Some slots have been invalidated; recalculate the old-segment
         * horizon, starting again from RedoRecPtr.
         */
        XLByteToSeg(RedoRecPtr, &raw mut _logSegNo, wal_segment_size);
        KeepLogSeg(recptr, &raw mut _logSegNo);
    }
    _logSegNo = _logSegNo.wrapping_sub(1);
    RemoveOldXlogFiles(_logSegNo, RedoRecPtr, recptr, checkPoint.ThisTimeLineID);

    /*
     * Make more log segments if needed.  (Do this after recycling old log
     * segments, since that may supply some of the needed files.)
     */
    if !shutdown {
        PreallocXlogFiles(recptr, checkPoint.ThisTimeLineID);
    }

    /*
     * Truncate pg_subtrans if possible.  We can throw away all data before
     * the oldest XMIN of any running transaction.  No future transaction will
     * attempt to reference any pg_subtrans entry older than that (see Asserts
     * in subtrans.c).  During recovery, though, we mustn't do this because
     * StartupSUBTRANS hasn't been called yet.
     */
    if !RecoveryInProgress() {
        TruncateSUBTRANS(GetOldestTransactionIdConsideredRunning());
    }

    /* Real work is done; log and update stats. */
    LogCheckpointEnd(false, flags);

    /* Reset the process title */
    update_checkpoint_display(flags, false, true);

    /*
     * TRACE_POSTGRESQL_CHECKPOINT_DONE(CheckpointStats.ckpt_bufs_written,
     *								 NBuffers,
     *								 CheckpointStats.ckpt_segs_added,
     *								 CheckpointStats.ckpt_segs_removed,
     *								 CheckpointStats.ckpt_segs_recycled);
     */

    true
}

/*
 * Mark the end of recovery in WAL though without running a full checkpoint.
 * We can expect that a restartpoint is likely to be in progress as we
 * do this, though we are unwilling to wait for it to complete.
 *
 * CreateRestartPoint() allows for the case where recovery may end before
 * the restartpoint completes so there is no concern of concurrent behaviour.
 */
unsafe fn CreateEndOfRecoveryRecord() {
    pg_func!(CreateEndOfRecoveryRecord);
    /*
     * uninitialized in the C; zeroed so its padding (bytes 20 to 23, inside
     * the registered size) is deterministic.  Every field is set below.
     */
    let mut xlrec: xl_end_of_recovery = core::mem::zeroed();
    let recptr: XLogRecPtr;

    /* sanity check */
    if !RecoveryInProgress() {
        elog!(ERROR, "can only be used to end recovery");
    }

    xlrec.end_time = GetCurrentTimestamp();
    xlrec.wal_level = wal_level;

    WALInsertLockAcquireExclusive();
    xlrec.ThisTimeLineID = (*XLogCtl).InsertTimeLineID;
    xlrec.PrevTimeLineID = (*XLogCtl).PrevTimeLineID;
    WALInsertLockRelease();

    START_CRIT_SECTION();

    XLogBeginInsert();
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        size_of::<xl_end_of_recovery>() as uint32,
    );
    recptr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_END_OF_RECOVERY as uint8);

    XLogFlush(recptr);

    /*
     * Update the control file so that crash recovery can follow the timeline
     * changes to this point.
     */
    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
    (*ControlFile).minRecoveryPoint = recptr;
    (*ControlFile).minRecoveryPointTLI = xlrec.ThisTimeLineID;
    UpdateControlFile();
    LWLockRelease(ControlFileLock());

    END_CRIT_SECTION();
}

/*
 * Write an OVERWRITE_CONTRECORD message.
 *
 * When on WAL replay we expect a continuation record at the start of a page
 * that is not there, recovery ends and WAL writing resumes at that point.
 * But it's wrong to resume writing new WAL back at the start of the record
 * that was broken, because downstream consumers of that WAL (physical
 * replicas) are not prepared to "rewind".  So the first action after
 * finishing replay of all valid WAL must be to write a record of this type
 * at the point where the contrecord was missing; to support xlogreader
 * detecting the special case, XLP_FIRST_IS_OVERWRITE_CONTRECORD is also added
 * to the page header where the record occurs.  xlogreader has an ad-hoc
 * mechanism to report metadata about the broken record, which is what we
 * use here.
 *
 * At replay time, XLP_FIRST_IS_OVERWRITE_CONTRECORD instructs xlogreader to
 * skip the record it was reading, and pass back the LSN of the skipped
 * record, so that its caller can verify (on "replay" of that record) that the
 * XLOG_OVERWRITE_CONTRECORD matches what was effectively overwritten.
 *
 * 'aborted_lsn' is the beginning position of the record that was incomplete.
 * It is included in the WAL record.  'pagePtr' and 'newTLI' point to the
 * beginning of the XLOG page where the record is to be inserted.  They must
 * match the current WAL insert position, they're passed here just so that we
 * can verify that.
 */
unsafe fn CreateOverwriteContrecordRecord(
    aborted_lsn: XLogRecPtr,
    pagePtr: XLogRecPtr,
    newTLI: TimeLineID,
) -> XLogRecPtr {
    pg_func!(CreateOverwriteContrecordRecord);
    /* uninitialized in the C; both fields are set below, and it has no padding */
    let mut xlrec: xl_overwrite_contrecord = core::mem::zeroed();
    let mut recptr: XLogRecPtr;
    let pagehdr: XLogPageHeader;
    let mut startPos: XLogRecPtr;

    /* sanity checks */
    if !RecoveryInProgress() {
        elog!(ERROR, "can only be used at end of recovery");
    }
    /* pagePtr % XLOG_BLCKSZ != 0 */
    if !pagePtr.is_multiple_of(XLOG_BLCKSZ as uint64) {
        elog!(
            ERROR,
            "invalid position for missing continuation record %X/%08X",
            /* LSN_FORMAT_ARGS(pagePtr) */
            (pagePtr >> 32) as uint32,
            pagePtr as uint32
        );
    }

    /* The current WAL insert position should be right after the page header */
    startPos = pagePtr;
    if XLogSegmentOffset(startPos, wal_segment_size) == 0 {
        startPos = startPos.wrapping_add(SizeOfXLogLongPHD as uint64);
    } else {
        startPos = startPos.wrapping_add(SizeOfXLogShortPHD as uint64);
    }
    recptr = GetXLogInsertRecPtr();
    if recptr != startPos {
        elog!(
            ERROR,
            "invalid WAL insert position %X/%08X for OVERWRITE_CONTRECORD",
            /* LSN_FORMAT_ARGS(recptr) */
            (recptr >> 32) as uint32,
            recptr as uint32
        );
    }

    START_CRIT_SECTION();

    /*
     * Initialize the XLOG page header (by GetXLogBuffer), and set the
     * XLP_FIRST_IS_OVERWRITE_CONTRECORD flag.
     *
     * No other backend is allowed to write WAL yet, so acquiring the WAL
     * insertion lock is just pro forma.
     */
    WALInsertLockAcquire();
    pagehdr = GetXLogBuffer(pagePtr, newTLI) as XLogPageHeader;
    (*pagehdr).xlp_info |= XLP_FIRST_IS_OVERWRITE_CONTRECORD as uint16;
    WALInsertLockRelease();

    /*
     * Insert the XLOG_OVERWRITE_CONTRECORD record as the first record on the
     * page.  We know it becomes the first record, because no other backend is
     * allowed to write WAL yet.
     */
    XLogBeginInsert();
    xlrec.overwritten_lsn = aborted_lsn;
    xlrec.overwrite_time = GetCurrentTimestamp();
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        size_of::<xl_overwrite_contrecord>() as uint32,
    );
    recptr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_OVERWRITE_CONTRECORD as uint8);

    /* check that the record was inserted to the right place */
    if ProcLastRecPtr != startPos {
        elog!(
            ERROR,
            "OVERWRITE_CONTRECORD was inserted to unexpected position %X/%08X",
            /* LSN_FORMAT_ARGS(ProcLastRecPtr) */
            (ProcLastRecPtr >> 32) as uint32,
            ProcLastRecPtr as uint32
        );
    }

    XLogFlush(recptr);

    END_CRIT_SECTION();

    recptr
}

/*
 * Flush all data in shared memory to disk, and fsync
 *
 * This is the common code shared between regular checkpoints and
 * recovery restartpoints.
 */
unsafe fn CheckPointGuts(checkPointRedo: XLogRecPtr, flags: c_int) {
    CheckPointRelationMap();
    /* (the int is converted to bool) */
    CheckPointReplicationSlots((flags & CHECKPOINT_IS_SHUTDOWN) != 0);
    CheckPointSnapBuild();
    CheckPointLogicalRewriteHeap();
    CheckPointReplicationOrigin();

    /* Write out all dirty data in SLRUs and the main buffer pool */
    /* TRACE_POSTGRESQL_BUFFER_CHECKPOINT_START(flags); */
    CheckpointStats.ckpt_write_t = GetCurrentTimestamp();
    CheckPointCLOG();
    CheckPointCommitTs();
    CheckPointSUBTRANS();
    CheckPointMultiXact();
    CheckPointPredicate();
    CheckPointBuffers(flags);

    /* Perform all queued up fsyncs */
    /* TRACE_POSTGRESQL_BUFFER_CHECKPOINT_SYNC_START(); */
    CheckpointStats.ckpt_sync_t = GetCurrentTimestamp();
    ProcessSyncRequests();
    CheckpointStats.ckpt_sync_end_t = GetCurrentTimestamp();
    /* TRACE_POSTGRESQL_BUFFER_CHECKPOINT_DONE(); */

    /* We deliberately delay 2PC checkpointing as long as possible */
    CheckPointTwoPhase(checkPointRedo);
}

/*
 * Save a checkpoint for recovery restart if appropriate
 *
 * This function is called each time a checkpoint record is read from XLOG.
 * It must determine whether the checkpoint represents a safe restartpoint or
 * not.  If so, the checkpoint record is stashed in shared memory so that
 * CreateRestartPoint can consult it.  (Note that the latter function is
 * executed by the checkpointer, while this one will be executed by the
 * startup process.)
 */
unsafe fn RecoveryRestartPoint(checkPoint: *const CheckPoint, record: *mut XLogReaderState) {
    pg_func!(RecoveryRestartPoint);

    /*
     * Also refrain from creating a restartpoint if we have seen any
     * references to non-existent pages. Restarting recovery from the
     * restartpoint would not see the references, so we would lose the
     * cross-check that the pages belonged to a relation that was dropped
     * later.
     */
    if XLogHaveInvalidPages() {
        elog!(
            DEBUG2,
            "could not record restart point at %X/%08X because there are unresolved references to invalid pages",
            /* LSN_FORMAT_ARGS(checkPoint->redo) */
            ((*checkPoint).redo >> 32) as uint32,
            (*checkPoint).redo as uint32
        );
        return;
    }

    /*
     * Copy the checkpoint record to shared memory, so that checkpointer can
     * work out the next time it wants to perform a restartpoint.
     */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    (*XLogCtl).lastCheckPointRecPtr = (*record).ReadRecPtr;
    (*XLogCtl).lastCheckPointEndPtr = (*record).EndRecPtr;
    (*XLogCtl).lastCheckPoint = *checkPoint;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);
}

/*
 * Establish a restartpoint if possible.
 *
 * This is similar to CreateCheckPoint, but is used during WAL recovery
 * to establish a point from which recovery can roll forward without
 * replaying the entire recovery log.
 *
 * Returns true if a new restartpoint was established. We can only establish
 * a restartpoint if we have replayed a safe checkpoint record since last
 * restartpoint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateRestartPoint(flags: c_int) -> bool {
    pg_func!(CreateRestartPoint);
    let lastCheckPointRecPtr: XLogRecPtr;
    let lastCheckPointEndPtr: XLogRecPtr;
    let lastCheckPoint: CheckPoint;
    let PriorRedoPtr: XLogRecPtr;
    let receivePtr: XLogRecPtr;
    let replayPtr: XLogRecPtr;
    let mut replayTLI: TimeLineID = 0;
    let endptr: XLogRecPtr;
    let mut _logSegNo: XLogSegNo = 0;
    let xtime: TimestampTz;

    /* Concurrent checkpoint/restartpoint cannot happen */
    Assert!(!IsUnderPostmaster || MyBackendType == B_CHECKPOINTER);

    /* Get a local copy of the last safe checkpoint record. */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    lastCheckPointRecPtr = (*XLogCtl).lastCheckPointRecPtr;
    lastCheckPointEndPtr = (*XLogCtl).lastCheckPointEndPtr;
    lastCheckPoint = (*XLogCtl).lastCheckPoint;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    /*
     * Check that we're still in recovery mode. It's ok if we exit recovery
     * mode after this check, the restart point is valid anyway.
     */
    if !RecoveryInProgress() {
        ereport!(
            DEBUG2,
            errmsg_internal!("skipping restartpoint, recovery has already ended")
        );
        return false;
    }

    /*
     * If the last checkpoint record we've replayed is already our last
     * restartpoint, we can't perform a new restart point. We still update
     * minRecoveryPoint in that case, so that if this is a shutdown restart
     * point, we won't start up earlier than before. That's not strictly
     * necessary, but when hot standby is enabled, it would be rather weird if
     * the database opened up for read-only connections at a point-in-time
     * before the last shutdown. Such time travel is still possible in case of
     * immediate shutdown, though.
     *
     * We don't explicitly advance minRecoveryPoint when we do create a
     * restartpoint. It's assumed that flushing the buffers will do that as a
     * side-effect.
     */
    if !XLogRecPtrIsValid(lastCheckPointRecPtr)
        || lastCheckPoint.redo <= (*ControlFile).checkPointCopy.redo
    {
        ereport!(
            DEBUG2,
            errmsg_internal!(
                "skipping restartpoint, already performed at %X/%08X",
                /* LSN_FORMAT_ARGS(lastCheckPoint.redo) */
                (lastCheckPoint.redo >> 32) as uint32,
                lastCheckPoint.redo as uint32
            )
        );

        UpdateMinRecoveryPoint(InvalidXLogRecPtr as XLogRecPtr, true);
        if (flags & CHECKPOINT_IS_SHUTDOWN) != 0 {
            LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
            (*ControlFile).state = DB_SHUTDOWNED_IN_RECOVERY;
            UpdateControlFile();
            LWLockRelease(ControlFileLock());
        }
        return false;
    }

    /*
     * Update the shared RedoRecPtr so that the startup process can calculate
     * the number of segments replayed since last restartpoint, and request a
     * restartpoint if it exceeds CheckPointSegments.
     *
     * Like in CreateCheckPoint(), hold off insertions to update it, although
     * during recovery this is just pro forma, because no WAL insertions are
     * happening.
     */
    WALInsertLockAcquireExclusive();
    /* RedoRecPtr = XLogCtl->Insert.RedoRecPtr = lastCheckPoint.redo; */
    (*XLogCtl).Insert.RedoRecPtr = lastCheckPoint.redo;
    RedoRecPtr = (*XLogCtl).Insert.RedoRecPtr;
    WALInsertLockRelease();

    /* Also update the info_lck-protected copy */
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    (*XLogCtl).RedoRecPtr = lastCheckPoint.redo;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);

    /*
     * Prepare to accumulate statistics.
     *
     * Note: because it is possible for log_checkpoints to change while a
     * checkpoint proceeds, we always accumulate stats, even if
     * log_checkpoints is currently off.
     */
    MemSet(
        &raw mut CheckpointStats,
        0,
        size_of::<CheckpointStatsData>(),
    );
    CheckpointStats.ckpt_start_t = GetCurrentTimestamp();

    if log_checkpoints {
        LogCheckpointStart(flags, true);
    }

    /* Update the process title */
    update_checkpoint_display(flags, true, false);

    CheckPointGuts(lastCheckPoint.redo, flags);

    /*
     * This location needs to be after CheckPointGuts() to ensure that some
     * work has already happened during this checkpoint.
     */
    INJECTION_POINT(c"create-restart-point".as_ptr(), null_mut());

    /*
     * Remember the prior checkpoint's redo ptr for
     * UpdateCheckPointDistanceEstimate()
     */
    PriorRedoPtr = (*ControlFile).checkPointCopy.redo;

    /*
     * Update pg_control, using current time.  Check that it still shows an
     * older checkpoint, else do nothing; this is a quick hack to make sure
     * nothing really bad happens if somehow we get here after the
     * end-of-recovery checkpoint.
     */
    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
    if (*ControlFile).checkPointCopy.redo < lastCheckPoint.redo {
        /*
         * Update the checkpoint information.  We do this even if the cluster
         * does not show DB_IN_ARCHIVE_RECOVERY to match with the set of WAL
         * segments recycled below.
         */
        (*ControlFile).checkPoint = lastCheckPointRecPtr;
        (*ControlFile).checkPointCopy = lastCheckPoint;

        /*
         * Ensure minRecoveryPoint is past the checkpoint record and update it
         * if the control file still shows DB_IN_ARCHIVE_RECOVERY.  Normally,
         * this will have happened already while writing out dirty buffers,
         * but not necessarily - e.g. because no buffers were dirtied.  We do
         * this because a backup performed in recovery uses minRecoveryPoint
         * to determine which WAL files must be included in the backup, and
         * the file (or files) containing the checkpoint record must be
         * included, at a minimum.  Note that for an ordinary restart of
         * recovery there's no value in having the minimum recovery point any
         * earlier than this anyway, because redo will begin just after the
         * checkpoint record.
         */
        if (*ControlFile).state == DB_IN_ARCHIVE_RECOVERY {
            if (*ControlFile).minRecoveryPoint < lastCheckPointEndPtr {
                (*ControlFile).minRecoveryPoint = lastCheckPointEndPtr;
                (*ControlFile).minRecoveryPointTLI = lastCheckPoint.ThisTimeLineID;

                /* update local copy */
                LocalMinRecoveryPoint = (*ControlFile).minRecoveryPoint;
            }
            if (flags & CHECKPOINT_IS_SHUTDOWN) != 0 {
                (*ControlFile).state = DB_SHUTDOWNED_IN_RECOVERY;
            }
        }
        UpdateControlFile();
    }
    LWLockRelease(ControlFileLock());

    /*
     * Update the average distance between checkpoints/restartpoints if the
     * prior checkpoint exists.
     */
    if XLogRecPtrIsValid(PriorRedoPtr) {
        UpdateCheckPointDistanceEstimate(RedoRecPtr.wrapping_sub(PriorRedoPtr));
    }

    /*
     * Delete old log files, those no longer needed for last restartpoint to
     * prevent the disk holding the xlog from growing full.
     */
    XLByteToSeg(RedoRecPtr, &raw mut _logSegNo, wal_segment_size);

    /*
     * Retreat _logSegNo using the current end of xlog replayed or received,
     * whichever is later.
     */
    receivePtr = GetWalRcvFlushRecPtr(null_mut(), null_mut());
    replayPtr = GetXLogReplayRecPtr(&raw mut replayTLI);
    endptr = if receivePtr < replayPtr {
        replayPtr
    } else {
        receivePtr
    };
    KeepLogSeg(endptr, &raw mut _logSegNo);

    INJECTION_POINT(
        c"restartpoint-before-slot-invalidation".as_ptr(),
        null_mut(),
    );

    if InvalidateObsoleteReplicationSlots(
        (RS_INVAL_WAL_REMOVED | RS_INVAL_IDLE_TIMEOUT) as uint32,
        _logSegNo,
        InvalidOid,
        InvalidTransactionId,
    ) {
        /*
         * Some slots have been invalidated; recalculate the old-segment
         * horizon, starting again from RedoRecPtr.
         */
        XLByteToSeg(RedoRecPtr, &raw mut _logSegNo, wal_segment_size);
        KeepLogSeg(endptr, &raw mut _logSegNo);
    }
    _logSegNo = _logSegNo.wrapping_sub(1);

    /*
     * Try to recycle segments on a useful timeline. If we've been promoted
     * since the beginning of this restartpoint, use the new timeline chosen
     * at end of recovery.  If we're still in recovery, use the timeline we're
     * currently replaying.
     *
     * There is no guarantee that the WAL segments will be useful on the
     * current timeline; if recovery proceeds to a new timeline right after
     * this, the pre-allocated WAL segments on this timeline will not be used,
     * and will go wasted until recycled on the next restartpoint. We'll live
     * with that.
     */
    if !RecoveryInProgress() {
        replayTLI = (*XLogCtl).InsertTimeLineID;
    }

    RemoveOldXlogFiles(_logSegNo, RedoRecPtr, endptr, replayTLI);

    /*
     * Make more log segments if needed.  (Do this after recycling old log
     * segments, since that may supply some of the needed files.)
     */
    PreallocXlogFiles(endptr, replayTLI);

    /*
     * Truncate pg_subtrans if possible.  We can throw away all data before
     * the oldest XMIN of any running transaction.  No future transaction will
     * attempt to reference any pg_subtrans entry older than that (see Asserts
     * in subtrans.c).  During recovery, don't truncate pg_subtrans until hot
     * standby initialization has started it.
     */
    if RecoverySubtransInitialized() {
        TruncateSUBTRANS(GetOldestTransactionIdConsideredRunning());
    }

    /* Real work is done; log and update stats. */
    LogCheckpointEnd(true, flags);

    /* Reset the process title */
    update_checkpoint_display(flags, true, true);

    xtime = GetLatestXTime();
    ereport!(
        if log_checkpoints { LOG } else { DEBUG2 },
        errmsg!(
            "recovery restart point at %X/%08X",
            /* LSN_FORMAT_ARGS(lastCheckPoint.redo) */
            (lastCheckPoint.redo >> 32) as uint32,
            lastCheckPoint.redo as uint32
        ),
        if xtime != 0 {
            errdetail!(
                "Last completed transaction was at log time %s.",
                timestamptz_to_str(xtime)
            )
        } else {
            0
        }
    );

    /*
     * Finally, execute archive_cleanup_command, if any.
     */
    if !archiveCleanupCommand.is_null() && strcmp(archiveCleanupCommand, c"".as_ptr()) != 0 {
        ExecuteRecoveryCommand(
            archiveCleanupCommand,
            c"archive_cleanup_command".as_ptr(),
            false,
            WAIT_EVENT_ARCHIVE_CLEANUP_COMMAND as uint32,
        );
    }

    true
}

/*
 * Report availability of WAL for the given target LSN
 *		(typically a slot's restart_lsn)
 *
 * Returns one of the following enum values:
 *
 * * WALAVAIL_RESERVED means targetLSN is available and it is in the range of
 *   max_wal_size.
 *
 * * WALAVAIL_EXTENDED means it is still available by preserving extra
 *   segments beyond max_wal_size. If max_slot_wal_keep_size is smaller
 *   than max_wal_size, this state is not returned.
 *
 * * WALAVAIL_UNRESERVED means it is being lost and the next checkpoint will
 *   remove reserved segments. The walsender using this slot may return to the
 *   above.
 *
 * * WALAVAIL_REMOVED means it has been removed. A replication stream on
 *   a slot with this LSN cannot continue.  (Any associated walsender
 *   processes should have been terminated already.)
 *
 * * WALAVAIL_INVALID_LSN means the slot hasn't been set to reserve WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetWALAvailability(targetLSN: XLogRecPtr) -> WALAvailability {
    let currpos: XLogRecPtr; /* current write LSN */
    let mut currSeg: XLogSegNo = 0; /* segid of currpos */
    let mut targetSeg: XLogSegNo = 0; /* segid of targetLSN */
    let oldestSeg: XLogSegNo; /* actual oldest segid */
    let oldestSegMaxWalSize: XLogSegNo; /* oldest segid kept by max_wal_size */
    let mut oldestSlotSeg: XLogSegNo = 0; /* oldest segid kept by slot */
    let keepSegs: uint64;

    /*
     * slot does not reserve WAL. Either deactivated, or has never been active
     */
    if !XLogRecPtrIsValid(targetLSN) {
        return WALAVAIL_INVALID_LSN;
    }

    /*
     * Calculate the oldest segment currently reserved by all slots,
     * considering wal_keep_size and max_slot_wal_keep_size.  Initialize
     * oldestSlotSeg to the current segment.
     */
    currpos = GetXLogWriteRecPtr();
    XLByteToSeg(currpos, &raw mut oldestSlotSeg, wal_segment_size);
    KeepLogSeg(currpos, &raw mut oldestSlotSeg);

    /*
     * Find the oldest extant segment file. We get 1 until checkpoint removes
     * the first WAL segment file since startup, which causes the status being
     * wrong under certain abnormal conditions but that doesn't actually harm.
     */
    oldestSeg = XLogGetLastRemovedSegno().wrapping_add(1);

    /* calculate oldest segment by max_wal_size */
    XLByteToSeg(currpos, &raw mut currSeg, wal_segment_size);
    /* (the int sum, which wraps at INT_MAX, is converted to uint64) */
    keepSegs = ConvertToXSegs(max_wal_size_mb, wal_segment_size).wrapping_add(1) as uint64;

    if currSeg > keepSegs {
        oldestSegMaxWalSize = currSeg.wrapping_sub(keepSegs);
    } else {
        oldestSegMaxWalSize = 1;
    }

    /* the segment we care about */
    XLByteToSeg(targetLSN, &raw mut targetSeg, wal_segment_size);

    /*
     * No point in returning reserved or extended status values if the
     * targetSeg is known to be lost.
     */
    if targetSeg >= oldestSlotSeg {
        /* show "reserved" when targetSeg is within max_wal_size */
        if targetSeg >= oldestSegMaxWalSize {
            return WALAVAIL_RESERVED;
        }

        /* being retained by slots exceeding max_wal_size */
        return WALAVAIL_EXTENDED;
    }

    /* WAL segments are no longer retained but haven't been removed yet */
    if targetSeg >= oldestSeg {
        return WALAVAIL_UNRESERVED;
    }

    /* Definitely lost */
    WALAVAIL_REMOVED
}

/*
 * Retreat *logSegNo to the last segment that we need to retain because of
 * either wal_keep_size or replication slots.
 *
 * This is calculated by subtracting wal_keep_size from the given xlog
 * location, recptr and by making sure that that result is below the
 * requirement of replication slots.  For the latter criterion we do consider
 * the effects of max_slot_wal_keep_size: reserve at most that much space back
 * from recptr.
 *
 * Note about replication slots: if this function calculates a value
 * that's further ahead than what slots need reserved, then affected
 * slots need to be invalidated and this function invoked again.
 * XXX it might be a good idea to rewrite this function so that
 * invalidation is optionally done here, instead.
 */
unsafe fn KeepLogSeg(recptr: XLogRecPtr, logSegNo: *mut XLogSegNo) {
    let mut currSegNo: XLogSegNo = 0;
    let mut segno: XLogSegNo;
    let mut keep: XLogRecPtr;

    XLByteToSeg(recptr, &raw mut currSegNo, wal_segment_size);
    segno = currSegNo;

    /* Calculate how many segments are kept by slots. */
    keep = XLogGetReplicationSlotMinimumLSN();
    if XLogRecPtrIsValid(keep) && keep < recptr {
        XLByteToSeg(keep, &raw mut segno, wal_segment_size);

        /*
         * Account for max_slot_wal_keep_size to avoid keeping more than
         * configured.  However, don't do that during a binary upgrade: if
         * slots were to be invalidated because of this, it would not be
         * possible to preserve logical ones during the upgrade.
         */
        if max_slot_wal_keep_size_mb >= 0 && !IsBinaryUpgrade {
            let slot_keep_segs: uint64;

            /* (the int is converted to uint64) */
            slot_keep_segs = ConvertToXSegs(max_slot_wal_keep_size_mb, wal_segment_size) as uint64;

            if currSegNo.wrapping_sub(segno) > slot_keep_segs {
                segno = currSegNo.wrapping_sub(slot_keep_segs);
            }
        }
    }

    /*
     * If WAL summarization is in use, don't remove WAL that has yet to be
     * summarized.
     */
    keep = GetOldestUnsummarizedLSN(null_mut(), null_mut());
    if XLogRecPtrIsValid(keep) {
        let mut unsummarized_segno: XLogSegNo = 0;

        XLByteToSeg(keep, &raw mut unsummarized_segno, wal_segment_size);
        if unsummarized_segno < segno {
            segno = unsummarized_segno;
        }
    }

    /* but, keep at least wal_keep_size if that's set */
    if wal_keep_size_mb > 0 {
        let keep_segs: uint64;

        /* (the int is converted to uint64) */
        keep_segs = ConvertToXSegs(wal_keep_size_mb, wal_segment_size) as uint64;
        if currSegNo.wrapping_sub(segno) < keep_segs {
            /* avoid underflow, don't go below 1 */
            if currSegNo <= keep_segs {
                segno = 1;
            } else {
                segno = currSegNo.wrapping_sub(keep_segs);
            }
        }
    }

    /* don't delete WAL segments newer than the calculated segment */
    if segno < *logSegNo {
        *logSegNo = segno;
    }
}

/*
 * Write a NEXTOID log record
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogPutNextOid(nextOid: Oid) {
    XLogBeginInsert();
    XLogRegisterData(
        (&raw const nextOid).cast::<c_void>(),
        size_of::<Oid>() as uint32,
    );
    XLogInsert(RM_XLOG_ID as RmgrId, XLOG_NEXTOID as uint8);

    /*
     * We need not flush the NEXTOID record immediately, because any of the
     * just-allocated OIDs could only reach disk as part of a tuple insert or
     * update that would have its own XLOG record that must follow the NEXTOID
     * record.  Therefore, the standard buffer LSN interlock applied to those
     * records will ensure no such OID reaches disk before the NEXTOID record
     * does.
     *
     * Note, however, that the above statement only covers state "within" the
     * database.  When we use a generated OID as a file or directory name, we
     * are in a sense violating the basic WAL rule, because that filesystem
     * change may reach disk before the NEXTOID WAL record does.  The impact
     * of this is that if a database crash occurs immediately afterward, we
     * might after restart re-generate the same OID and find that it conflicts
     * with the leftover file or directory.  But since for safety's sake we
     * always loop until finding a nonconflicting filename, this poses no real
     * problem in practice. See pgsql-hackers discussion 27-Sep-2006.
     */
}

/*
 * Write an XLOG SWITCH record.
 *
 * Here we just blindly issue an XLogInsert request for the record.
 * All the magic happens inside XLogInsert.
 *
 * The return value is either the end+1 address of the switch record,
 * or the end+1 address of the prior segment if we did not need to
 * write a switch record because we are already at segment start.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RequestXLogSwitch(mark_unimportant: bool) -> XLogRecPtr {
    let RecPtr: XLogRecPtr;

    /* XLOG SWITCH has no data */
    XLogBeginInsert();

    if mark_unimportant {
        XLogSetRecordFlags(XLOG_MARK_UNIMPORTANT as uint8);
    }
    RecPtr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_SWITCH as uint8);

    RecPtr
}

/*
 * Write a RESTORE POINT record
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRestorePoint(rpName: *const c_char) -> XLogRecPtr {
    pg_func!(XLogRestorePoint);
    let RecPtr: XLogRecPtr;
    /*
     * uninitialized in the C; zeroed so that the bytes of rp_name after the
     * terminator strlcpy() writes, inside the registered size, are
     * deterministic.  Both fields are set below.
     */
    let mut xlrec: xl_restore_point = core::mem::zeroed();

    xlrec.rp_time = GetCurrentTimestamp();
    strlcpy(xlrec.rp_name.as_mut_ptr(), rpName, MAXFNAMELEN as _);

    XLogBeginInsert();
    XLogRegisterData(
        (&raw const xlrec).cast::<c_void>(),
        size_of::<xl_restore_point>() as uint32,
    );

    RecPtr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_RESTORE_POINT as uint8);

    ereport!(
        LOG,
        errmsg!(
            "restore point \"%s\" created at %X/%08X",
            rpName,
            /* LSN_FORMAT_ARGS(RecPtr) */
            (RecPtr >> 32) as uint32,
            RecPtr as uint32
        )
    );

    RecPtr
}

/*
 * Write an empty XLOG record to assign a distinct LSN.
 *
 * This is used by some index AMs when building indexes on permanent relations
 * with wal_level=minimal.  In that scenario, WAL-logging will start after
 * commit, but the index AM needs distinct LSNs to detect concurrent page
 * modifications.  When the current WAL insert position hasn't advanced since
 * the last call, we emit a dummy record to ensure we get a new, distinct LSN.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogAssignLSN() -> XLogRecPtr {
    let dummy: c_int = 0;

    /*
     * Records other than XLOG_SWITCH must have content.  We use an integer 0
     * to satisfy this restriction.
     */
    XLogBeginInsert();
    XLogSetRecordFlags(XLOG_MARK_UNIMPORTANT as uint8);
    XLogRegisterData(
        (&raw const dummy).cast::<c_void>(),
        size_of::<c_int>() as uint32,
    );
    XLogInsert(RM_XLOG_ID as RmgrId, XLOG_ASSIGN_LSN as uint8)
}

/*
 * Check if any of the GUC parameters that are critical for hot standby
 * have changed, and update the value in pg_control file if necessary.
 */
unsafe fn XLogReportParameters() {
    if wal_level != (*ControlFile).wal_level
        || wal_log_hints != (*ControlFile).wal_log_hints
        || MaxConnections != (*ControlFile).MaxConnections
        || max_worker_processes != (*ControlFile).max_worker_processes
        || max_wal_senders != (*ControlFile).max_wal_senders
        || max_prepared_xacts != (*ControlFile).max_prepared_xacts
        || max_locks_per_xact != (*ControlFile).max_locks_per_xact
        || track_commit_timestamp != (*ControlFile).track_commit_timestamp
    {
        /*
         * The change in number of backend slots doesn't need to be WAL-logged
         * if archiving is not enabled, as you can't start archive recovery
         * with wal_level=minimal anyway. We don't really care about the
         * values in pg_control either if wal_level=minimal, but seems better
         * to keep them up-to-date to avoid confusion.
         */
        if wal_level != (*ControlFile).wal_level || XLogIsNeeded() {
            /*
             * uninitialized in the C; zeroed so its padding (bytes 26 and 27,
             * inside the registered size) is deterministic.  Every field is
             * set below.
             */
            let mut xlrec: xl_parameter_change = core::mem::zeroed();
            let recptr: XLogRecPtr;

            xlrec.MaxConnections = MaxConnections;
            xlrec.max_worker_processes = max_worker_processes;
            xlrec.max_wal_senders = max_wal_senders;
            xlrec.max_prepared_xacts = max_prepared_xacts;
            xlrec.max_locks_per_xact = max_locks_per_xact;
            xlrec.wal_level = wal_level;
            xlrec.wal_log_hints = wal_log_hints;
            xlrec.track_commit_timestamp = track_commit_timestamp;

            XLogBeginInsert();
            XLogRegisterData(
                (&raw const xlrec).cast::<c_void>(),
                size_of::<xl_parameter_change>() as uint32,
            );

            recptr = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_PARAMETER_CHANGE as uint8);
            XLogFlush(recptr);
        }

        LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);

        (*ControlFile).MaxConnections = MaxConnections;
        (*ControlFile).max_worker_processes = max_worker_processes;
        (*ControlFile).max_wal_senders = max_wal_senders;
        (*ControlFile).max_prepared_xacts = max_prepared_xacts;
        (*ControlFile).max_locks_per_xact = max_locks_per_xact;
        (*ControlFile).wal_level = wal_level;
        (*ControlFile).wal_log_hints = wal_log_hints;
        (*ControlFile).track_commit_timestamp = track_commit_timestamp;
        UpdateControlFile();

        LWLockRelease(ControlFileLock());
    }
}

/*
 * Update full_page_writes in shared memory, and write an
 * XLOG_FPW_CHANGE record if necessary.
 *
 * Note: this function assumes there is no other process running
 * concurrently that could update it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateFullPageWrites() {
    let Insert: *mut XLogCtlInsert = &raw mut (*XLogCtl).Insert;
    let recoveryInProgress: bool;

    /*
     * Do nothing if full_page_writes has not been changed.
     *
     * It's safe to check the shared full_page_writes without the lock,
     * because we assume that there is no concurrently running process which
     * can update it.
     */
    if fullPageWrites == (*Insert).fullPageWrites {
        return;
    }

    /*
     * Perform this outside critical section so that the WAL insert
     * initialization done by RecoveryInProgress() doesn't trigger an
     * assertion failure.
     */
    recoveryInProgress = RecoveryInProgress();

    START_CRIT_SECTION();

    /*
     * It's always safe to take full page images, even when not strictly
     * required, but not the other round. So if we're setting full_page_writes
     * to true, first set it true and then write the WAL record. If we're
     * setting it to false, first write the WAL record and then set the global
     * flag.
     */
    if fullPageWrites {
        WALInsertLockAcquireExclusive();
        (*Insert).fullPageWrites = true;
        WALInsertLockRelease();
    }

    /*
     * Write an XLOG_FPW_CHANGE record. This allows us to keep track of
     * full_page_writes during archive recovery, if required.
     */
    if XLogStandbyInfoActive() && !recoveryInProgress {
        XLogBeginInsert();
        XLogRegisterData(
            (&raw const fullPageWrites).cast::<c_void>(),
            size_of::<bool>() as uint32,
        );

        XLogInsert(RM_XLOG_ID as RmgrId, XLOG_FPW_CHANGE as uint8);
    }

    if !fullPageWrites {
        WALInsertLockAcquireExclusive();
        (*Insert).fullPageWrites = false;
        WALInsertLockRelease();
    }
    END_CRIT_SECTION();
}

/*
 * XLOG resource manager's routines
 *
 * Definitions of info values are in include/catalog/pg_control.h, though
 * not all record types are related to control file updates.
 *
 * NOTE: Some XLOG record types that are directly related to WAL recovery
 * are handled in xlogrecovery_redo().
 */
#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* the C's empty branches, one per record type */
pub unsafe extern "C" fn xlog_redo(record: *mut XLogReaderState) {
    pg_func!(xlog_redo);
    /* (XLogRecGetInfo(record) & ~XLR_INFO_MASK: an int, truncated to uint8) */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    let lsn: XLogRecPtr = (*record).EndRecPtr;

    /*
     * In XLOG rmgr, backup blocks are only used by XLOG_FPI and
     * XLOG_FPI_FOR_HINT records.
     */
    Assert!(
        info == XLOG_FPI as uint8
            || info == XLOG_FPI_FOR_HINT as uint8
            || !XLogRecHasAnyBlockRefs(record)
    );

    if info == XLOG_NEXTOID as uint8 {
        /* uninitialized in the C; filled by the memcpy() */
        let mut nextOid: Oid = 0;

        /*
         * We used to try to take the maximum of TransamVariables->nextOid and
         * the recorded nextOid, but that fails if the OID counter wraps
         * around.  Since no OID allocation should be happening during replay
         * anyway, better to just believe the record exactly.  We still take
         * OidGenLock while setting the variable, just in case.
         */
        memcpy(
            (&raw mut nextOid).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<Oid>(),
        );
        LWLockAcquire(OidGenLock(), LW_EXCLUSIVE);
        (*TransamVariables).nextOid = nextOid;
        (*TransamVariables).oidCount = 0;
        LWLockRelease(OidGenLock());
    } else if info == XLOG_CHECKPOINT_SHUTDOWN as uint8 {
        /* uninitialized in the C; filled by the memcpy() */
        let mut checkPoint: CheckPoint = core::mem::zeroed();
        let mut replayTLI: TimeLineID = 0;

        memcpy(
            (&raw mut checkPoint).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<CheckPoint>(),
        );
        /* In a SHUTDOWN checkpoint, believe the counters exactly */
        LWLockAcquire(XidGenLock(), LW_EXCLUSIVE);
        (*TransamVariables).nextXid = checkPoint.nextXid;
        LWLockRelease(XidGenLock());
        LWLockAcquire(OidGenLock(), LW_EXCLUSIVE);
        (*TransamVariables).nextOid = checkPoint.nextOid;
        (*TransamVariables).oidCount = 0;
        LWLockRelease(OidGenLock());
        MultiXactSetNextMXact(checkPoint.nextMulti, checkPoint.nextMultiOffset);

        MultiXactAdvanceOldest(checkPoint.oldestMulti, checkPoint.oldestMultiDB);

        /*
         * No need to set oldestClogXid here as well; it'll be set when we
         * redo an xl_clog_truncate if it changed since initialization.
         */
        SetTransactionIdLimit(checkPoint.oldestXid, checkPoint.oldestXidDB);

        /*
         * If we see a shutdown checkpoint while waiting for an end-of-backup
         * record, the backup was canceled and the end-of-backup record will
         * never arrive.
         */
        if ArchiveRecoveryRequested
            && XLogRecPtrIsValid((*ControlFile).backupStartPoint)
            && !XLogRecPtrIsValid((*ControlFile).backupEndPoint)
        {
            ereport!(
                PANIC,
                errmsg!("online backup was canceled, recovery cannot continue")
            );
        }

        /*
         * If we see a shutdown checkpoint, we know that nothing was running
         * on the primary at this point. So fake-up an empty running-xacts
         * record and use that here and now. Recover additional standby state
         * for prepared transactions.
         */
        if standbyState >= STANDBY_INITIALIZED {
            let mut xids: *mut TransactionId = null_mut();
            let mut nxids: c_int = 0;
            let oldestActiveXID: TransactionId;
            let mut latestCompletedXid: TransactionId;
            /*
             * uninitialized in the C; zeroed (its oldestDatabaseRunningXid
             * is never set here)
             */
            let mut running: RunningTransactionsData = core::mem::zeroed();

            oldestActiveXID = PrescanPreparedTransactions(&raw mut xids, &raw mut nxids);

            /* Update pg_subtrans entries for any prepared transactions */
            StandbyRecoverPreparedTransactions();

            /*
             * Construct a RunningTransactions snapshot representing a shut
             * down server, with only prepared transactions still alive. We're
             * never overflowed at this point because all subxids are listed
             * with their parent prepared transactions.
             */
            running.xcnt = nxids;
            running.subxcnt = 0;
            running.subxid_status = SUBXIDS_IN_SUBTRANS;
            running.nextXid = XidFromFullTransactionId(checkPoint.nextXid);
            running.oldestRunningXid = oldestActiveXID;
            latestCompletedXid = XidFromFullTransactionId(checkPoint.nextXid);
            TransactionIdRetreat(&raw mut latestCompletedXid);
            Assert!(TransactionIdIsNormal(latestCompletedXid));
            running.latestCompletedXid = latestCompletedXid;
            running.xids = xids;

            ProcArrayApplyRecoveryInfo(&raw mut running);
        }

        /* ControlFile->checkPointCopy always tracks the latest ckpt XID */
        LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
        (*ControlFile).checkPointCopy.nextXid = checkPoint.nextXid;
        LWLockRelease(ControlFileLock());

        /*
         * We should've already switched to the new TLI before replaying this
         * record.
         */
        GetCurrentReplayRecPtr(&raw mut replayTLI);
        if checkPoint.ThisTimeLineID != replayTLI {
            ereport!(
                PANIC,
                errmsg!(
                    "unexpected timeline ID %u (should be %u) in shutdown checkpoint record",
                    checkPoint.ThisTimeLineID,
                    replayTLI
                )
            );
        }

        RecoveryRestartPoint(&raw const checkPoint, record);

        /*
         * After replaying a checkpoint record, free all smgr objects.
         * Otherwise we would never do so for dropped relations, as the
         * startup does not process shared invalidation messages or call
         * AtEOXact_SMgr().
         */
        smgrdestroyall();
    } else if info == XLOG_CHECKPOINT_ONLINE as uint8 {
        /* uninitialized in the C; filled by the memcpy() */
        let mut checkPoint: CheckPoint = core::mem::zeroed();
        let mut replayTLI: TimeLineID = 0;

        memcpy(
            (&raw mut checkPoint).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<CheckPoint>(),
        );
        /* In an ONLINE checkpoint, treat the XID counter as a minimum */
        LWLockAcquire(XidGenLock(), LW_EXCLUSIVE);
        if FullTransactionIdPrecedes((*TransamVariables).nextXid, checkPoint.nextXid) {
            (*TransamVariables).nextXid = checkPoint.nextXid;
        }
        LWLockRelease(XidGenLock());

        /*
         * We ignore the nextOid counter in an ONLINE checkpoint, preferring
         * to track OID assignment through XLOG_NEXTOID records.  The nextOid
         * counter is from the start of the checkpoint and might well be stale
         * compared to later XLOG_NEXTOID records.  We could try to take the
         * maximum of the nextOid counter and our latest value, but since
         * there's no particular guarantee about the speed with which the OID
         * counter wraps around, that's a risky thing to do.  In any case,
         * users of the nextOid counter are required to avoid assignment of
         * duplicates, so that a somewhat out-of-date value should be safe.
         */

        /* Handle multixact */
        MultiXactAdvanceNextMXact(checkPoint.nextMulti, checkPoint.nextMultiOffset);

        /*
         * NB: This may perform multixact truncation when replaying WAL
         * generated by an older primary.
         */
        MultiXactAdvanceOldest(checkPoint.oldestMulti, checkPoint.oldestMultiDB);
        if TransactionIdPrecedes((*TransamVariables).oldestXid, checkPoint.oldestXid) {
            SetTransactionIdLimit(checkPoint.oldestXid, checkPoint.oldestXidDB);
        }
        /* ControlFile->checkPointCopy always tracks the latest ckpt XID */
        LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
        (*ControlFile).checkPointCopy.nextXid = checkPoint.nextXid;
        LWLockRelease(ControlFileLock());

        /* TLI should not change in an on-line checkpoint */
        GetCurrentReplayRecPtr(&raw mut replayTLI);
        if checkPoint.ThisTimeLineID != replayTLI {
            ereport!(
                PANIC,
                errmsg!(
                    "unexpected timeline ID %u (should be %u) in online checkpoint record",
                    checkPoint.ThisTimeLineID,
                    replayTLI
                )
            );
        }

        RecoveryRestartPoint(&raw const checkPoint, record);

        /*
         * After replaying a checkpoint record, free all smgr objects.
         * Otherwise we would never do so for dropped relations, as the
         * startup does not process shared invalidation messages or call
         * AtEOXact_SMgr().
         */
        smgrdestroyall();
    } else if info == XLOG_OVERWRITE_CONTRECORD as uint8 {
        /* nothing to do here, handled in xlogrecovery_redo() */
    } else if info == XLOG_END_OF_RECOVERY as uint8 {
        /* uninitialized in the C; filled by the memcpy() */
        let mut xlrec: xl_end_of_recovery = core::mem::zeroed();
        let mut replayTLI: TimeLineID = 0;

        memcpy(
            (&raw mut xlrec).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<xl_end_of_recovery>(),
        );

        /*
         * For Hot Standby, we could treat this like a Shutdown Checkpoint,
         * but this case is rarer and harder to test, so the benefit doesn't
         * outweigh the potential extra cost of maintenance.
         */

        /*
         * We should've already switched to the new TLI before replaying this
         * record.
         */
        GetCurrentReplayRecPtr(&raw mut replayTLI);
        if xlrec.ThisTimeLineID != replayTLI {
            ereport!(
                PANIC,
                errmsg!(
                    "unexpected timeline ID %u (should be %u) in end-of-recovery record",
                    xlrec.ThisTimeLineID,
                    replayTLI
                )
            );
        }
    } else if info == XLOG_NOOP as uint8 {
        /* nothing to do here */
    } else if info == XLOG_SWITCH as uint8 {
        /* nothing to do here */
    } else if info == XLOG_RESTORE_POINT as uint8 {
        /* nothing to do here, handled in xlogrecovery.c */
    } else if info == XLOG_ASSIGN_LSN as uint8 {
        /* nothing to do here, see XLogGetFakeLSN() */
    } else if info == XLOG_FPI as uint8 || info == XLOG_FPI_FOR_HINT as uint8 {
        /*
         * XLOG_FPI records contain nothing else but one or more block
         * references. Every block reference must include a full-page image
         * even if full_page_writes was disabled when the record was generated
         * - otherwise there would be no point in this record.
         *
         * XLOG_FPI_FOR_HINT records are generated when a page needs to be
         * WAL-logged because of a hint bit update. They are only generated
         * when checksums and/or wal_log_hints are enabled. They may include
         * no full-page images if full_page_writes was disabled when they were
         * generated. In this case there is nothing to do here.
         *
         * No recovery conflicts are generated by these generic records - if a
         * resource manager needs to generate conflicts, it has to define a
         * separate WAL record type and redo routine.
         */
        /* for (uint8 block_id = 0; block_id <= XLogRecMaxBlockId(record); block_id++) */
        let mut block_id: uint8 = 0;
        while block_id as c_int <= XLogRecMaxBlockId(record) {
            let mut buffer: Buffer = 0;

            if !XLogRecHasBlockImage(record, block_id as c_int) {
                if info == XLOG_FPI as uint8 {
                    elog!(ERROR, "XLOG_FPI record did not contain a full-page image");
                }
                block_id += 1;
                continue;
            }

            if XLogReadBufferForRedo(record, block_id, &raw mut buffer) != BLK_RESTORED {
                elog!(
                    ERROR,
                    "unexpected XLogReadBufferForRedo result when restoring backup block"
                );
            }
            UnlockReleaseBuffer(buffer);
            block_id += 1;
        }
    } else if info == XLOG_BACKUP_END as uint8 {
        /* nothing to do here, handled in xlogrecovery_redo() */
    } else if info == XLOG_PARAMETER_CHANGE as uint8 {
        /* uninitialized in the C; filled by the memcpy() */
        let mut xlrec: xl_parameter_change = core::mem::zeroed();

        /* Update our copy of the parameters in pg_control */
        memcpy(
            (&raw mut xlrec).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<xl_parameter_change>(),
        );

        LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
        (*ControlFile).MaxConnections = xlrec.MaxConnections;
        (*ControlFile).max_worker_processes = xlrec.max_worker_processes;
        (*ControlFile).max_wal_senders = xlrec.max_wal_senders;
        (*ControlFile).max_prepared_xacts = xlrec.max_prepared_xacts;
        (*ControlFile).max_locks_per_xact = xlrec.max_locks_per_xact;
        (*ControlFile).wal_level = xlrec.wal_level;
        (*ControlFile).wal_log_hints = xlrec.wal_log_hints;

        /*
         * Update minRecoveryPoint to ensure that if recovery is aborted, we
         * recover back up to this point before allowing hot standby again.
         * This is important if the max_* settings are decreased, to ensure
         * you don't run queries against the WAL preceding the change. The
         * local copies cannot be updated as long as crash recovery is
         * happening and we expect all the WAL to be replayed.
         */
        if InArchiveRecovery {
            LocalMinRecoveryPoint = (*ControlFile).minRecoveryPoint;
        }
        if XLogRecPtrIsValid(LocalMinRecoveryPoint) && LocalMinRecoveryPoint < lsn {
            let mut replayTLI: TimeLineID = 0;

            GetCurrentReplayRecPtr(&raw mut replayTLI);
            (*ControlFile).minRecoveryPoint = lsn;
            (*ControlFile).minRecoveryPointTLI = replayTLI;
        }

        CommitTsParameterChange(
            xlrec.track_commit_timestamp,
            (*ControlFile).track_commit_timestamp,
        );
        (*ControlFile).track_commit_timestamp = xlrec.track_commit_timestamp;

        UpdateControlFile();
        LWLockRelease(ControlFileLock());

        /* Check to see if any parameter change gives a problem on recovery */
        CheckRequiredParameterValues();
    } else if info == XLOG_FPW_CHANGE as uint8 {
        /* uninitialized in the C; filled by the memcpy() */
        let mut fpw: bool = false;

        memcpy(
            (&raw mut fpw).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<bool>(),
        );

        /*
         * Update the LSN of the last replayed XLOG_FPW_CHANGE record so that
         * do_pg_backup_start() and do_pg_backup_stop() can check whether
         * full_page_writes has been disabled during online backup.
         */
        if !fpw {
            SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
            if (*XLogCtl).lastFpwDisableRecPtr < (*record).ReadRecPtr {
                (*XLogCtl).lastFpwDisableRecPtr = (*record).ReadRecPtr;
            }
            SpinLockRelease(&raw mut (*XLogCtl).info_lck);
        }

        /* Keep track of full_page_writes */
        lastFullPageWrites = fpw;
    } else if info == XLOG_CHECKPOINT_REDO as uint8 {
        /* nothing to do here, just for informational purposes */
    } else if info == XLOG_LOGICAL_DECODING_STATUS_CHANGE as uint8 {
        /* uninitialized in the C; filled by the memcpy() */
        let mut status: bool = false;

        memcpy(
            (&raw mut status).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<bool>(),
        );

        /*
         * We need to toggle the logical decoding status and update the
         * XLogLogicalInfo cache of processes synchronously because
         * XLogLogicalInfoActive() is used even during read-only queries
         * (e.g., via RelationIsAccessibleInLogicalDecoding()). In the
         * 'disable' case, it is safe to invalidate existing slots after
         * disabling logical decoding because logical decoding cannot process
         * subsequent WAL records, which may not contain logical information.
         */
        if status {
            EnableLogicalDecoding(lsn);
        } else {
            DisableLogicalDecoding();
        }

        elog!(
            DEBUG1,
            "update logical decoding status to %d during recovery",
            status as c_int
        );

        if InRecovery && InHotStandby() {
            if !status {
                /*
                 * Invalidate logical slots if we are in hot standby and the
                 * primary disabled logical decoding.
                 */
                InvalidateObsoleteReplicationSlots(
                    RS_INVAL_WAL_LEVEL as uint32,
                    0,
                    InvalidOid,
                    InvalidTransactionId,
                );
            } else if sync_replication_slots {
                /*
                 * Signal the postmaster to launch the slotsync worker.
                 *
                 * XXX: For simplicity, we keep the slotsync worker running
                 * even after logical decoding is disabled. A future
                 * improvement can consider starting and stopping the worker
                 * based on logical decoding status change.
                 */
                kill(PostmasterPid, SIGUSR1);
            }
        }
    }
}

/*
 * Return the extra open flags used for opening a file, depending on the
 * value of the GUCs wal_sync_method, fsync and debug_io_direct.
 */
unsafe fn get_sync_bit(method: c_int) -> c_int {
    pg_func!(get_sync_bit);
    let mut o_direct_flag: c_int = 0;

    /*
     * Use O_DIRECT if requested, except in walreceiver process.  The WAL
     * written by walreceiver is normally read by the startup process soon
     * after it's written.  Also, walreceiver performs unaligned writes, which
     * don't work with O_DIRECT, so it is required for correctness too.
     */
    if (io_direct_flags & IO_DIRECT_WAL) != 0 && !AmWalReceiverProcess() {
        /* (PG_O_DIRECT is an unsigned int on macOS: the same bits) */
        o_direct_flag = PG_O_DIRECT as c_int;
    }

    /* If fsync is disabled, never open in sync mode */
    if !enableFsync {
        return o_direct_flag;
    }

    match method {
        /*
         * enum values for all sync options are defined even if they are
         * not supported on the current platform.  But if not, they are
         * not included in the enum option array, and therefore will never
         * be seen here.
         */
        m if m == WAL_SYNC_METHOD_FSYNC as c_int
            || m == WAL_SYNC_METHOD_FSYNC_WRITETHROUGH as c_int
            || m == WAL_SYNC_METHOD_FDATASYNC as c_int =>
        {
            o_direct_flag
        }
        /* #ifdef O_SYNC */
        #[cfg(O_SYNC)]
        m if m == WAL_SYNC_METHOD_OPEN as c_int => O_SYNC | o_direct_flag,
        /* #endif */
        /* #ifdef O_DSYNC */
        #[cfg(O_DSYNC)]
        m if m == WAL_SYNC_METHOD_OPEN_DSYNC as c_int => O_DSYNC | o_direct_flag,
        /* #endif */
        _ => {
            /* can't happen (unless we are out of sync with option array) */
            elog!(ERROR, "unrecognized \"wal_sync_method\": %d", method);
            /* return 0; silence warning */
        }
    }
}

/*
 * GUC support
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_wal_sync_method(new_wal_sync_method: c_int, extra: *mut c_void) {
    pg_func!(assign_wal_sync_method);

    if wal_sync_method != new_wal_sync_method {
        /*
         * To ensure that no blocks escape unsynced, force an fsync on the
         * currently open log segment (if any).  Also, if the open flag is
         * changing, close the log file so it will be reopened (with new flag
         * bit) at next use.
         */
        if openLogFile >= 0 {
            pgstat_report_wait_start(WAIT_EVENT_WAL_SYNC_METHOD_ASSIGN as uint32);
            if pg_fsync(openLogFile) != 0 {
                let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
                let save_errno: c_int;

                save_errno = *errno();
                XLogFileName(
                    xlogfname.as_mut_ptr(),
                    openLogTLI,
                    openLogSegNo,
                    wal_segment_size,
                );
                *errno() = save_errno;
                ereport!(
                    PANIC,
                    errcode_for_file_access(),
                    errmsg!("could not fsync file \"%s\": %m", xlogfname.as_ptr())
                );
            }

            pgstat_report_wait_end();
            if get_sync_bit(wal_sync_method) != get_sync_bit(new_wal_sync_method) {
                XLogFileClose();
            }
        }
    }
}

/*
 * Issue appropriate kind of fsync (if any) for an XLOG output file.
 *
 * 'fd' is a file descriptor for the XLOG file to be fsync'd.
 * 'segno' is for error reporting purposes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn issue_xlog_fsync(fd: c_int, segno: XLogSegNo, tli: TimeLineID) {
    pg_func!(issue_xlog_fsync);
    let mut msg: *mut c_char = null_mut();
    let start: instr_time;

    Assert!(tli != 0);

    /*
     * Quick exit if fsync is disabled or write() has already synced the WAL
     * file.
     */
    if !enableFsync
        || wal_sync_method == WAL_SYNC_METHOD_OPEN as c_int
        || wal_sync_method == WAL_SYNC_METHOD_OPEN_DSYNC as c_int
    {
        return;
    }

    /*
     * Measure I/O timing to sync the WAL file for pg_stat_io.
     */
    start = pgstat_prepare_io_time(track_wal_io_timing);

    pgstat_report_wait_start(WAIT_EVENT_WAL_SYNC as uint32);
    match wal_sync_method {
        m if m == WAL_SYNC_METHOD_FSYNC as c_int => {
            if pg_fsync_no_writethrough(fd) != 0 {
                msg = gettext(c"could not fsync file \"%s\": %m".as_ptr());
            }
        }
        /* #ifdef HAVE_FSYNC_WRITETHROUGH */
        #[cfg(HAVE_FSYNC_WRITETHROUGH)]
        m if m == WAL_SYNC_METHOD_FSYNC_WRITETHROUGH as c_int => {
            if pg_fsync_writethrough(fd) != 0 {
                msg = gettext(c"could not fsync write-through file \"%s\": %m".as_ptr());
            }
        }
        /* #endif */
        m if m == WAL_SYNC_METHOD_FDATASYNC as c_int => {
            if pg_fdatasync(fd) != 0 {
                msg = gettext(c"could not fdatasync file \"%s\": %m".as_ptr());
            }
        }
        m if m == WAL_SYNC_METHOD_OPEN as c_int || m == WAL_SYNC_METHOD_OPEN_DSYNC as c_int => {
            /* not reachable */
            Assert!(false);
        }
        _ => {
            ereport!(
                PANIC,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg_internal!("unrecognized \"wal_sync_method\": %d", wal_sync_method)
            );
        }
    }

    /* PANIC if failed to fsync */
    if !msg.is_null() {
        let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
        let save_errno: c_int = *errno();

        XLogFileName(xlogfname.as_mut_ptr(), tli, segno, wal_segment_size);
        *errno() = save_errno;
        /*
         * errmsg(msg, xlogfname): the format is a variable, so the C
         * errmsg() is called directly (port/RULES.md, section 4).  It is one
         * of the three messages above, each with one %s, given xlogfname.
         */
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg(msg, xlogfname.as_ptr())
        );
    }

    pgstat_report_wait_end();

    pgstat_count_io_op_time(IOOBJECT_WAL, IOCONTEXT_NORMAL, IOOP_FSYNC, start, 1, 0);
}

/*
 * do_pg_backup_start is the workhorse of the user-visible pg_backup_start()
 * function. It creates the necessary starting checkpoint and constructs the
 * backup state and tablespace map.
 *
 * Input parameters are "state" (the backup state), "fast" (if true, we do
 * the checkpoint in fast mode), and "tablespaces" (if non-NULL, indicates a
 * list of tablespaceinfo structs describing the cluster's tablespaces.).
 *
 * The tablespace map contents are appended to passed-in parameter
 * tablespace_map and the caller is responsible for including it in the backup
 * archive as 'tablespace_map'. The tablespace_map file is required mainly for
 * tar format in windows as native windows utilities are not able to create
 * symlinks while extracting files from tar. However for consistency and
 * platform-independence, we do it the same way everywhere.
 *
 * It fills in "state" with the information required for the backup, such
 * as the minimum WAL location that must be present to restore from this
 * backup (starttli) and the corresponding timeline ID (starttli).
 *
 * Every successfully started backup must be stopped by calling
 * do_pg_backup_stop() or do_pg_abort_backup(). There can be many
 * backups active at the same time.
 *
 * It is the responsibility of the caller of this function to verify the
 * permissions of the calling user!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn do_pg_backup_start(
    backupidstr: *const c_char,
    fast: bool,
    tablespaces: *mut *mut List,
    state: *mut BackupState,
    tblspcmapfile: StringInfo,
) {
    pg_func!(do_pg_backup_start);
    let backup_started_in_recovery: bool;

    Assert!(!state.is_null());
    backup_started_in_recovery = RecoveryInProgress();

    /*
     * During recovery, we don't need to check WAL level. Because, if WAL
     * level is not sufficient, it's impossible to get here during recovery.
     */
    if !backup_started_in_recovery && !XLogIsNeeded() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("WAL level not sufficient for making an online backup"),
            errhint!("\"wal_level\" must be set to \"replica\" or \"logical\" at server start.")
        );
    }

    /* (strlen()'s size_t against the int MAXPGPATH, converted to size_t) */
    if strlen(backupidstr) > MAXPGPATH as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("backup label too long (max %d bytes)", MAXPGPATH as c_int)
        );
    }

    strlcpy(
        (*state).name.as_mut_ptr(),
        backupidstr,
        size_of_val(&(*state).name) as _,
    );

    /*
     * Mark backup active in shared memory.  We must do full-page WAL writes
     * during an on-line backup even if not doing so at other times, because
     * it's quite possible for the backup dump to obtain a "torn" (partially
     * written) copy of a database page if it reads the page concurrently with
     * our write to the same page.  This can be fixed as long as the first
     * write to the page in the WAL sequence is a full-page write. Hence, we
     * increment runningBackups then force a CHECKPOINT, to ensure there are
     * no dirty pages in shared memory that might get dumped while the backup
     * is in progress without having a corresponding WAL record.  (Once the
     * backup is complete, we need not force full-page writes anymore, since
     * we expect that any pages not modified during the backup interval must
     * have been correctly captured by the backup.)
     *
     * Note that forcing full-page writes has no effect during an online
     * backup from the standby.
     *
     * We must hold all the insertion locks to change the value of
     * runningBackups, to ensure adequate interlocking against
     * XLogInsertRecord().
     */
    WALInsertLockAcquireExclusive();
    (*XLogCtl).Insert.runningBackups = (*XLogCtl).Insert.runningBackups.wrapping_add(1);
    WALInsertLockRelease();

    /*
     * Ensure we decrement runningBackups if we fail below. NB -- for this to
     * work correctly, it is critical that sessionBackupState is only updated
     * after this block is over.
     */
    /*
     * PG_ENSURE_ERROR_CLEANUP(do_pg_abort_backup, BoolGetDatum(true));
     * { ... }
     * PG_END_ENSURE_ERROR_CLEANUP(do_pg_abort_backup, BoolGetDatum(true));
     *
     * One call of the twin in storage/ipc.rs, the block as its closure.  The
     * body writes no local of this function: every local it writes is its
     * own (declared inside it, as in the C's block), and the rest goes
     * through the pointers state, tablespaces and tblspcmapfile.
     */
    PG_ENSURE_ERROR_CLEANUP(Some(do_pg_abort_backup), BoolGetDatum(true), || {
        let mut gotUniqueStartpoint: bool = false;
        let tblspcdir: *mut DIR;
        let mut de: *mut dirent;
        let mut ti: *mut tablespaceinfo;
        let datadirpathlen: c_int;

        /*
         * Force an XLOG file switch before the checkpoint, to ensure that the
         * WAL segment the checkpoint is written to doesn't contain pages with
         * old timeline IDs.  That would otherwise happen if you called
         * pg_backup_start() right after restoring from a PITR archive: the
         * first WAL segment containing the startup checkpoint has pages in
         * the beginning with the old timeline ID.  That can cause trouble at
         * recovery: we won't have a history file covering the old timeline if
         * pg_wal directory was not included in the base backup and the WAL
         * archive was cleared too before starting the backup.
         *
         * During recovery, we skip forcing XLOG file switch, which means that
         * the backup taken during recovery is not available for the special
         * recovery case described above.
         */
        if !backup_started_in_recovery {
            RequestXLogSwitch(false);
        }

        /* do { ... } while (!gotUniqueStartpoint); */
        loop {
            let checkpointfpw: bool;

            /*
             * Force a CHECKPOINT.  Aside from being necessary to prevent torn
             * page problems, this guarantees that two successive backup runs
             * will have different checkpoint positions and hence different
             * history file names, even if nothing happened in between.
             *
             * During recovery, establish a restartpoint if possible. We use
             * the last restartpoint as the backup starting checkpoint. This
             * means that two successive backup runs can have same checkpoint
             * positions.
             *
             * Since the fact that we are executing do_pg_backup_start()
             * during recovery means that checkpointer is running, we can use
             * RequestCheckpoint() to establish a restartpoint.
             *
             * We use CHECKPOINT_FAST only if requested by user (via passing
             * fast = true).  Otherwise this can take awhile.
             */
            RequestCheckpoint(
                CHECKPOINT_FORCE | CHECKPOINT_WAIT | if fast { CHECKPOINT_FAST } else { 0 },
            );

            /*
             * Now we need to fetch the checkpoint record location, and also
             * its REDO pointer.  The oldest point in WAL that would be needed
             * to restore starting from the checkpoint is precisely the REDO
             * pointer.
             */
            LWLockAcquire(ControlFileLock(), LW_SHARED);
            (*state).checkpointloc = (*ControlFile).checkPoint;
            (*state).startpoint = (*ControlFile).checkPointCopy.redo;
            (*state).starttli = (*ControlFile).checkPointCopy.ThisTimeLineID;
            checkpointfpw = (*ControlFile).checkPointCopy.fullPageWrites;
            LWLockRelease(ControlFileLock());

            if backup_started_in_recovery {
                let recptr: XLogRecPtr;

                /*
                 * Check to see if all WAL replayed during online backup
                 * (i.e., since last restartpoint used as backup starting
                 * checkpoint) contain full-page writes.
                 */
                SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
                recptr = (*XLogCtl).lastFpwDisableRecPtr;
                SpinLockRelease(&raw mut (*XLogCtl).info_lck);

                if !checkpointfpw || (*state).startpoint <= recptr {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!(
                            "WAL generated with \"full_page_writes=off\" was replayed since last restartpoint"
                        ),
                        errhint!(
                            "This means that the backup being taken on the standby is corrupt and should not be used. Enable \"full_page_writes\" and run CHECKPOINT on the primary, and then try an online backup again."
                        )
                    );
                }

                /*
                 * During recovery, since we don't use the end-of-backup WAL
                 * record and don't write the backup history file, the
                 * starting WAL location doesn't need to be unique. This means
                 * that two base backups started at the same time might use
                 * the same checkpoint as starting locations.
                 */
                gotUniqueStartpoint = true;
            }

            /*
             * If two base backups are started at the same time (in WAL sender
             * processes), we need to make sure that they use different
             * checkpoints as starting locations, because we use the starting
             * WAL location as a unique identifier for the base backup in the
             * end-of-backup WAL record and when we write the backup history
             * file. Perhaps it would be better generate a separate unique ID
             * for each backup instead of forcing another checkpoint, but
             * taking a checkpoint right after another is not that expensive
             * either because only few buffers have been dirtied yet.
             */
            WALInsertLockAcquireExclusive();
            if (*XLogCtl).Insert.lastBackupStart < (*state).startpoint {
                (*XLogCtl).Insert.lastBackupStart = (*state).startpoint;
                gotUniqueStartpoint = true;
            }
            WALInsertLockRelease();
            if gotUniqueStartpoint {
                break;
            }
        }

        /*
         * Construct tablespace_map file.
         */
        /* (strlen()'s size_t, below MAXPGPATH, is converted to int) */
        datadirpathlen = strlen(DataDir) as c_int;

        /* Collect information about all tablespaces */
        tblspcdir = AllocateDir(PG_TBLSPC_DIR.as_ptr());
        loop {
            de = ReadDir(tblspcdir, PG_TBLSPC_DIR.as_ptr());
            if de.is_null() {
                break;
            }
            /* char fullpath[MAXPGPATH + sizeof(PG_TBLSPC_DIR)]; */
            let mut fullpath: [c_char; MAXPGPATH as usize + PG_TBLSPC_DIR.count_bytes() + 1] =
                [0; MAXPGPATH as usize + PG_TBLSPC_DIR.count_bytes() + 1];
            let mut linkpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
            let mut relpath: *mut c_char = null_mut();
            let mut s: *mut c_char;
            let de_type: PGFileType;
            let mut badp: *mut c_char = null_mut();
            let tsoid: Oid;

            /*
             * Try to parse the directory name as an unsigned integer.
             *
             * Tablespace directories should be positive integers that can be
             * represented in 32 bits, with no leading zeroes or trailing
             * garbage. If we come across a name that doesn't meet those
             * criteria, skip it.
             */
            if (*de).d_name[0] < b'1' as c_char || (*de).d_name[1] > b'9' as c_char {
                continue;
            }
            *errno() = 0;
            /* (the unsigned long is truncated to Oid) */
            tsoid = strtoul((*de).d_name.as_ptr(), &raw mut badp, 10) as Oid;
            if *badp != 0 as c_char || *errno() == EINVAL || *errno() == ERANGE {
                continue;
            }

            snprintf!(
                fullpath.as_mut_ptr(),
                size_of_val(&fullpath),
                "%s/%s",
                PG_TBLSPC_DIR.as_ptr(),
                (*de).d_name.as_ptr()
            );

            de_type = get_dirent_type(fullpath.as_ptr(), de, false, ERROR);

            if de_type == PGFILETYPE_LNK {
                /* uninitialized in the C; set up by initStringInfo() */
                let mut escapedpath: StringInfoData = core::mem::zeroed();
                let rllen: c_int;

                /* (readlink()'s ssize_t, at most sizeof(linkpath), is converted to int) */
                rllen = readlink(
                    fullpath.as_ptr(),
                    linkpath.as_mut_ptr(),
                    size_of_val(&linkpath) as _,
                ) as c_int;
                if rllen < 0 {
                    ereport!(
                        WARNING,
                        errmsg!("could not read symbolic link \"%s\": %m", fullpath.as_ptr())
                    );
                    continue;
                } else if rllen as usize >= size_of_val(&linkpath) {
                    /* (the int, not negative here, is converted to size_t) */
                    ereport!(
                        WARNING,
                        errmsg!("symbolic link \"%s\" target is too long", fullpath.as_ptr())
                    );
                    continue;
                }
                *linkpath.as_mut_ptr().offset(rllen as isize) = 0;

                /*
                 * Relpath holds the relative path of the tablespace directory
                 * when it's located within PGDATA, or NULL if it's located
                 * elsewhere.
                 */
                if rllen > datadirpathlen
                    && strncmp(linkpath.as_ptr(), DataDir, datadirpathlen as usize) == 0
                    && IS_DIR_SEP(*linkpath.as_ptr().offset(datadirpathlen as isize)) != 0
                {
                    relpath = pstrdup(linkpath.as_ptr().offset(datadirpathlen as isize).offset(1));
                }

                /*
                 * Add a backslash-escaped version of the link path to the
                 * tablespace map file.
                 */
                initStringInfo(&raw mut escapedpath);
                /* for (s = linkpath; *s; s++) */
                s = linkpath.as_mut_ptr();
                while *s != 0 {
                    if *s == b'\n' as c_char || *s == b'\r' as c_char || *s == b'\\' as c_char {
                        appendStringInfoChar(&raw mut escapedpath, b'\\' as c_char);
                    }
                    appendStringInfoChar(&raw mut escapedpath, *s);
                    s = s.add(1);
                }
                appendStringInfo!(
                    tblspcmapfile,
                    "%s %s\n",
                    (*de).d_name.as_ptr(),
                    escapedpath.data
                );
                pfree(escapedpath.data.cast::<c_void>());
            } else if de_type == PGFILETYPE_DIR {
                /*
                 * It's possible to use allow_in_place_tablespaces to create
                 * directories directly under pg_tblspc, for testing purposes
                 * only.
                 *
                 * In this case, we store a relative path rather than an
                 * absolute path into the tablespaceinfo.
                 */
                snprintf!(
                    linkpath.as_mut_ptr(),
                    size_of_val(&linkpath),
                    "%s/%s",
                    PG_TBLSPC_DIR.as_ptr(),
                    (*de).d_name.as_ptr()
                );
                relpath = pstrdup(linkpath.as_ptr());
            } else {
                /* Skip any other file type that appears here. */
                continue;
            }

            ti = palloc_object::<tablespaceinfo>();
            (*ti).oid = tsoid;
            (*ti).path = pstrdup(linkpath.as_ptr());
            (*ti).rpath = relpath;
            (*ti).size = -1;

            if !tablespaces.is_null() {
                *tablespaces = lappend(*tablespaces, ti.cast::<c_void>());
            }
        }
        FreeDir(tblspcdir);

        (*state).starttime = time(null_mut()) as pg_time_t;
    });

    (*state).started_in_recovery = backup_started_in_recovery;

    /*
     * Mark that the start phase has correctly finished for the backup.
     */
    sessionBackupState = SESSION_BACKUP_RUNNING;
}

/*
 * Utility routine to fetch the session-level status of a backup running.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_backup_status() -> SessionBackupState {
    sessionBackupState
}

/*
 * do_pg_backup_stop
 *
 * Utility function called at the end of an online backup.  It creates history
 * file (if required), resets sessionBackupState and so on.  It can optionally
 * wait for WAL segments to be archived.
 *
 * "state" is filled with the information necessary to restore from this
 * backup with its stop LSN (stoppoint), its timeline ID (stoptli), etc.
 *
 * It is the responsibility of the caller of this function to verify the
 * permissions of the calling user!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn do_pg_backup_stop(state: *mut BackupState, waitforarchive: bool) {
    pg_func!(do_pg_backup_stop);
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut backup_stopped_in_recovery: bool = false;
    let mut histfilepath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut lastxlogfilename: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut histfilename: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut _logSegNo: XLogSegNo = 0;
    let fp: *mut FILE;
    let mut seconds_before_warning: c_int;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */ let mut waits: c_int =
        0;
    let mut reported_waiting: bool = false;

    Assert!(!state.is_null());

    backup_stopped_in_recovery = RecoveryInProgress();

    /*
     * During recovery, we don't need to check WAL level. Because, if WAL
     * level is not sufficient, it's impossible to get here during recovery.
     */
    if !backup_stopped_in_recovery && !XLogIsNeeded() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("WAL level not sufficient for making an online backup"),
            errhint!("\"wal_level\" must be set to \"replica\" or \"logical\" at server start.")
        );
    }

    /*
     * OK to update backup counter and session-level lock.
     *
     * Note that CHECK_FOR_INTERRUPTS() must not occur while updating them,
     * otherwise they can be updated inconsistently, which might cause
     * do_pg_abort_backup() to fail.
     */
    WALInsertLockAcquireExclusive();

    /*
     * It is expected that each do_pg_backup_start() call is matched by
     * exactly one do_pg_backup_stop() call.
     */
    Assert!((*XLogCtl).Insert.runningBackups > 0);
    (*XLogCtl).Insert.runningBackups = (*XLogCtl).Insert.runningBackups.wrapping_sub(1);

    /*
     * Clean up session-level lock.
     *
     * You might think that WALInsertLockRelease() can be called before
     * cleaning up session-level lock because session-level lock doesn't need
     * to be protected with WAL insertion lock. But since
     * CHECK_FOR_INTERRUPTS() can occur in it, session-level lock must be
     * cleaned up before it.
     */
    sessionBackupState = SESSION_BACKUP_NONE;

    WALInsertLockRelease();

    /*
     * If we are taking an online backup from the standby, we confirm that the
     * standby has not been promoted during the backup.
     */
    if (*state).started_in_recovery && !backup_stopped_in_recovery {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("the standby was promoted during online backup"),
            errhint!(
                "This means that the backup being taken is corrupt and should not be used. Try taking another online backup."
            )
        );
    }

    /*
     * During recovery, we don't write an end-of-backup record. We assume that
     * pg_control was backed up last and its minimum recovery point can be
     * available as the backup end location. Since we don't have an
     * end-of-backup record, we use the pg_control value to check whether
     * we've reached the end of backup when starting recovery from this
     * backup. We have no way of checking if pg_control wasn't backed up last
     * however.
     *
     * We don't force a switch to new WAL file but it is still possible to
     * wait for all the required files to be archived if waitforarchive is
     * true. This is okay if we use the backup to start a standby and fetch
     * the missing WAL using streaming replication. But in the case of an
     * archive recovery, a user should set waitforarchive to true and wait for
     * them to be archived to ensure that all the required files are
     * available.
     *
     * We return the current minimum recovery point as the backup end
     * location. Note that it can be greater than the exact backup end
     * location if the minimum recovery point is updated after the backup of
     * pg_control. This is harmless for current uses.
     *
     * XXX currently a backup history file is for informational and debug
     * purposes only. It's not essential for an online backup. Furthermore,
     * even if it's created, it will not be archived during recovery because
     * an archiver is not invoked. So it doesn't seem worthwhile to write a
     * backup history file during recovery.
     */
    if backup_stopped_in_recovery {
        let recptr: XLogRecPtr;

        /*
         * Check to see if all WAL replayed during online backup contain
         * full-page writes.
         */
        SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
        recptr = (*XLogCtl).lastFpwDisableRecPtr;
        SpinLockRelease(&raw mut (*XLogCtl).info_lck);

        if (*state).startpoint <= recptr {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "WAL generated with \"full_page_writes=off\" was replayed during online backup"
                ),
                errhint!(
                    "This means that the backup being taken on the standby is corrupt and should not be used. Enable \"full_page_writes\" and run CHECKPOINT on the primary, and then try an online backup again."
                )
            );
        }

        LWLockAcquire(ControlFileLock(), LW_SHARED);
        (*state).stoppoint = (*ControlFile).minRecoveryPoint;
        (*state).stoptli = (*ControlFile).minRecoveryPointTLI;
        LWLockRelease(ControlFileLock());
    } else {
        let history_file: *mut c_char;

        /*
         * Write the backup-end xlog record
         */
        XLogBeginInsert();
        XLogRegisterData(
            (&raw const (*state).startpoint).cast::<c_void>(),
            size_of::<XLogRecPtr>() as uint32,
        );
        (*state).stoppoint = XLogInsert(RM_XLOG_ID as RmgrId, XLOG_BACKUP_END as uint8);

        /*
         * Given that we're not in recovery, InsertTimeLineID is set and can't
         * change, so we can read it without a lock.
         */
        (*state).stoptli = (*XLogCtl).InsertTimeLineID;

        /*
         * Force a switch to a new xlog segment file, so that the backup is
         * valid as soon as archiver moves out the current segment file.
         */
        RequestXLogSwitch(false);

        (*state).stoptime = time(null_mut()) as pg_time_t;

        /*
         * Write the backup history file
         */
        XLByteToSeg((*state).startpoint, &raw mut _logSegNo, wal_segment_size);
        BackupHistoryFilePath(
            histfilepath.as_mut_ptr(),
            (*state).stoptli,
            _logSegNo,
            (*state).startpoint,
            wal_segment_size,
        );
        fp = AllocateFile(histfilepath.as_ptr(), c"w".as_ptr());
        if fp.is_null() {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not create file \"%s\": %m", histfilepath.as_ptr())
            );
        }

        /* Build and save the contents of the backup history file */
        history_file = build_backup_content(state, true);
        fprintf!(fp, "%s", history_file);
        pfree(history_file.cast::<c_void>());

        if fflush(fp) != 0 || ferror(fp) != 0 || FreeFile(fp) != 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not write file \"%s\": %m", histfilepath.as_ptr())
            );
        }

        /*
         * Clean out any no-longer-needed history files.  As a side effect,
         * this will post a .ready file for the newly created history file,
         * notifying the archiver that history file may be archived
         * immediately.
         */
        CleanupBackupHistory();
    }

    /*
     * If archiving is enabled, wait for all the required WAL files to be
     * archived before returning. If archiving isn't enabled, the required WAL
     * needs to be transported via streaming replication (hopefully with
     * wal_keep_size set high enough), or some more exotic mechanism like
     * polling and copying files from pg_wal with script. We have no knowledge
     * of those mechanisms, so it's up to the user to ensure that he gets all
     * the required WAL.
     *
     * We wait until both the last WAL file filled during backup and the
     * history file have been archived, and assume that the alphabetic sorting
     * property of the WAL files ensures any earlier WAL files are safely
     * archived as well.
     *
     * We wait forever, since archive_command is supposed to work and we
     * assume the admin wanted his backup to work completely. If you don't
     * wish to wait, then either waitforarchive should be passed in as false,
     * or you can set statement_timeout.  Also, some notices are issued to
     * clue in anyone who might be doing this interactively.
     */

    if waitforarchive
        && ((!backup_stopped_in_recovery && XLogArchivingActive())
            || (backup_stopped_in_recovery && XLogArchivingAlways()))
    {
        XLByteToPrevSeg((*state).stoppoint, &raw mut _logSegNo, wal_segment_size);
        XLogFileName(
            lastxlogfilename.as_mut_ptr(),
            (*state).stoptli,
            _logSegNo,
            wal_segment_size,
        );

        XLByteToSeg((*state).startpoint, &raw mut _logSegNo, wal_segment_size);
        BackupHistoryFileName(
            histfilename.as_mut_ptr(),
            (*state).stoptli,
            _logSegNo,
            (*state).startpoint,
            wal_segment_size,
        );

        seconds_before_warning = 60;
        waits = 0;

        while XLogArchiveIsBusy(lastxlogfilename.as_ptr())
            || XLogArchiveIsBusy(histfilename.as_ptr())
        {
            CHECK_FOR_INTERRUPTS();

            if !reported_waiting && waits > 5 {
                ereport!(
                    NOTICE,
                    errmsg!("base backup done, waiting for required WAL segments to be archived")
                );
                reported_waiting = true;
            }

            WaitLatch(
                MyLatch,
                WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
                1000,
                WAIT_EVENT_BACKUP_WAIT_WAL_ARCHIVE as uint32,
            );
            ResetLatch(MyLatch);

            /* ++waits >= seconds_before_warning */
            waits = waits.wrapping_add(1);
            if waits >= seconds_before_warning {
                /* This wraps in >10 years... */
                seconds_before_warning = seconds_before_warning.wrapping_mul(2);
                ereport!(
                    WARNING,
                    errmsg!(
                        "still waiting for all required WAL segments to be archived (%d seconds elapsed)",
                        waits
                    ),
                    errhint!(
                        "Check that your \"archive_command\" is executing properly.  You can safely cancel this backup, but the database backup will not be usable without all the WAL segments."
                    )
                );
            }
        }

        ereport!(
            NOTICE,
            errmsg!("all required WAL segments have been archived")
        );
    } else if waitforarchive {
        ereport!(
            NOTICE,
            errmsg!(
                "WAL archiving is not enabled; you must ensure that all required WAL segments are copied through other means to complete the backup"
            )
        );
    }
}

/*
 * do_pg_abort_backup: abort a running backup
 *
 * This does just the most basic steps of do_pg_backup_stop(), by taking the
 * system out of backup mode, thus making it a lot more safe to call from
 * an error handler.
 *
 * 'arg' indicates that it's being called during backup setup; so
 * sessionBackupState has not been modified yet, but runningBackups has
 * already been incremented.  When it's false, then it's invoked as a
 * before_shmem_exit handler, and therefore we must not change state
 * unless sessionBackupState indicates that a backup is actually running.
 *
 * NB: This gets used as a PG_ENSURE_ERROR_CLEANUP callback and
 * before_shmem_exit handler, hence the odd-looking signature.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn do_pg_abort_backup(code: c_int, arg: Datum) {
    pg_func!(do_pg_abort_backup);
    let during_backup_start: bool = DatumGetBool(arg);

    /* If called during backup start, there shouldn't be one already running */
    Assert!(!during_backup_start || sessionBackupState == SESSION_BACKUP_NONE);

    if during_backup_start || sessionBackupState != SESSION_BACKUP_NONE {
        WALInsertLockAcquireExclusive();
        Assert!((*XLogCtl).Insert.runningBackups > 0);
        (*XLogCtl).Insert.runningBackups = (*XLogCtl).Insert.runningBackups.wrapping_sub(1);

        sessionBackupState = SESSION_BACKUP_NONE;
        WALInsertLockRelease();

        if !during_backup_start {
            ereport!(
                WARNING,
                errmsg!("aborting backup due to backend exiting before pg_backup_stop was called")
            );
        }
    }
}

/*
 * Register a handler that will warn about unterminated backups at end of
 * session, unless this has already been done.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn register_persistent_abort_backup_handler() {
    static mut already_done: bool = false;

    if already_done {
        return;
    }
    before_shmem_exit(Some(do_pg_abort_backup), BoolGetDatum(false));
    already_done = true;
}

/*
 * Get latest WAL insert pointer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetXLogInsertRecPtr() -> XLogRecPtr {
    let Insert: *mut XLogCtlInsert = &raw mut (*XLogCtl).Insert;
    let current_bytepos: uint64;

    SpinLockAcquire(&raw mut (*Insert).insertpos_lck);
    current_bytepos = (*Insert).CurrBytePos;
    SpinLockRelease(&raw mut (*Insert).insertpos_lck);

    XLogBytePosToRecPtr(current_bytepos)
}

/*
 * Get latest WAL record end pointer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetXLogInsertEndRecPtr() -> XLogRecPtr {
    let Insert: *mut XLogCtlInsert = &raw mut (*XLogCtl).Insert;
    let current_bytepos: uint64;

    SpinLockAcquire(&raw mut (*Insert).insertpos_lck);
    current_bytepos = (*Insert).CurrBytePos;
    SpinLockRelease(&raw mut (*Insert).insertpos_lck);

    XLogBytePosToEndRecPtr(current_bytepos)
}

/*
 * Get latest WAL write pointer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetXLogWriteRecPtr() -> XLogRecPtr {
    RefreshXLogWriteResult(&raw mut LogwrtResult);

    LogwrtResult.Write
}

/*
 * Returns the redo pointer of the last checkpoint or restartpoint. This is
 * the oldest point in WAL that we still need, if we have to restart recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOldestRestartPoint(
    oldrecptr: *mut XLogRecPtr,
    oldtli: *mut TimeLineID,
) {
    LWLockAcquire(ControlFileLock(), LW_SHARED);
    *oldrecptr = (*ControlFile).checkPointCopy.redo;
    *oldtli = (*ControlFile).checkPointCopy.ThisTimeLineID;
    LWLockRelease(ControlFileLock());
}

/* Thin wrapper around ShutdownWalRcv(). */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogShutdownWalRcv() {
    Assert!(AmStartupProcess() || !IsUnderPostmaster);

    ShutdownWalRcv();
    ResetInstallXLogFileSegmentActive();
}

/* Enable WAL file recycling and preallocation. */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetInstallXLogFileSegmentActive() {
    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
    (*XLogCtl).InstallXLogFileSegmentActive = true;
    LWLockRelease(ControlFileLock());
}

/* Disable WAL file recycling and preallocation. */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetInstallXLogFileSegmentActive() {
    LWLockAcquire(ControlFileLock(), LW_EXCLUSIVE);
    (*XLogCtl).InstallXLogFileSegmentActive = false;
    LWLockRelease(ControlFileLock());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn IsInstallXLogFileSegmentActive() -> bool {
    let result: bool;

    LWLockAcquire(ControlFileLock(), LW_SHARED);
    result = (*XLogCtl).InstallXLogFileSegmentActive;
    LWLockRelease(ControlFileLock());

    result
}

/*
 * Update the WalWriterSleeping flag.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetWalWriterSleeping(sleeping: bool) {
    SpinLockAcquire(&raw mut (*XLogCtl).info_lck);
    (*XLogCtl).WalWriterSleeping = sleeping;
    SpinLockRelease(&raw mut (*XLogCtl).info_lck);
}
