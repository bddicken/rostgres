/*-------------------------------------------------------------------------
 *
 * xlogrecovery.rs
 *		Functions for WAL recovery, standby mode
 *
 * This source file contains functions controlling WAL recovery.
 * InitWalRecovery() initializes the system for crash or archive recovery,
 * or standby mode, depending on configuration options and the state of
 * the control file and possible backup label file.  PerformWalRecovery()
 * performs the actual WAL replay, calling the rmgr-specific redo routines.
 * FinishWalRecovery() performs end-of-recovery checks and cleanup actions,
 * and prepares information needed to initialize the WAL for writes.  In
 * addition to these three main functions, there are a bunch of functions
 * for interrogating recovery state and controlling the recovery process.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/xlogrecovery.rs
 *
 * Ported from xlogrecovery.c.
 *
 * Port notes.
 *
 * WAL_DEBUG is a developer-only symbol of pg_config_manual.h that no
 * supported build defines; its blocks are under the cfg of that name.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, align_of, offset_of, size_of, size_of_val};
use core::ptr::{null, null_mut, read_volatile};

use pg_sys::libc::{
    EINVAL, ENOENT, ERANGE, errno, isspace, memcmp, memcpy, memset, strcmp, strlen, strspn, strtoul,
};
use pg_sys::*;

pg_check_decl!(InitWalRecovery(_, _, _, _));
pg_check_decl!(FinishWalRecovery());
pg_check_decl!(ShutdownWalRecovery());
pg_check_decl!(PerformWalRecovery());
pg_check_decl!(xlog_outdesc(_, _));
pg_check_decl!(GetRecoveryPauseState());
pg_check_decl!(SetRecoveryPause(_));
pg_check_decl!(StartupRequestWalReceiverRestart());
pg_check_decl!(PromoteIsTriggered());
pg_check_decl!(RemovePromoteSignalFiles());
pg_check_decl!(CheckPromoteSignal());
pg_check_decl!(RecoverySubtransInitialized());
pg_check_decl!(SetRecoverySubtransInitialized());
pg_check_decl!(WakeupRecovery());
pg_check_decl!(XLogRequestWalReceiverReply());
pg_check_decl!(HotStandbyActive());
pg_check_decl!(GetXLogReplayRecPtr(_));
pg_check_decl!(GetCurrentReplayRecPtr(_));
pg_check_decl!(GetLatestXTime());
pg_check_decl!(GetCurrentChunkReplayStartTime());
pg_check_decl!(GetXLogReceiptTime(_, _));
pg_check_decl!(RecoveryRequiresIntParameter(_, _, _));
pg_check_decl!(check_primary_slot_name(_, _, _));
pg_check_decl!(check_recovery_target(_, _, _));
pg_check_decl!(assign_recovery_target(_, _));
pg_check_decl!(check_recovery_target_lsn(_, _, _));
pg_check_decl!(assign_recovery_target_lsn(_, _));
pg_check_decl!(check_recovery_target_name(_, _, _));
pg_check_decl!(assign_recovery_target_name(_, _));
pg_check_decl!(check_recovery_target_time(_, _, _));
pg_check_decl!(assign_recovery_target_time(_, _));
pg_check_decl!(check_recovery_target_timeline(_, _, _));
pg_check_decl!(assign_recovery_target_timeline(_, _));
pg_check_decl!(check_recovery_target_xid(_, _, _));
pg_check_decl!(assign_recovery_target_xid(_, _));

/* Unsupported old recovery command file names (relative to $PGDATA) */
const RECOVERY_COMMAND_FILE: &CStr = c"recovery.conf";
const RECOVERY_COMMAND_DONE: &CStr = c"recovery.done";

/*
 * GUC support
 */
/*
 * The option table is a const array in the C.  A Rust static must be Sync,
 * which config_enum_entry (it holds a raw pointer) is not; every name points
 * to a string literal and nothing writes through it.  The wrapper is
 * transparent, so the exported table has the layout of the C array, whose
 * element type is the one utils/guc.h declares.
 */
#[repr(transparent)]
pub struct ConfigEnumEntries<const N: usize>([config_enum_entry; N]);

unsafe impl<const N: usize> Sync for ConfigEnumEntries<N> {}

/* (the RecoveryTargetAction enumerators are converted to the int field) */
#[unsafe(no_mangle)]
pub static recovery_target_action_options: ConfigEnumEntries<4> = ConfigEnumEntries([
    config_enum_entry {
        name: c"pause".as_ptr(),
        val: RECOVERY_TARGET_ACTION_PAUSE as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"promote".as_ptr(),
        val: RECOVERY_TARGET_ACTION_PROMOTE as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: c"shutdown".as_ptr(),
        val: RECOVERY_TARGET_ACTION_SHUTDOWN as c_int,
        hidden: false,
    },
    config_enum_entry {
        name: null(),
        val: 0,
        hidden: false,
    },
]);

/* recovery_target_action_options has the element type utils/guc_tables.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [config_enum_entry; 0] = &raw const pg_sys::recovery_target_action_options;
        let _: *const config_enum_entry = &raw const recovery_target_action_options.0[0];
    }
};

/* options formerly taken from recovery.conf for archive recovery */
#[unsafe(no_mangle)]
pub static mut recoveryRestoreCommand: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut recoveryEndCommand: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut archiveCleanupCommand: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut recoveryTarget: RecoveryTargetType = RECOVERY_TARGET_UNSET;
#[unsafe(no_mangle)]
pub static mut recoveryTargetInclusive: bool = true;
/* (the RecoveryTargetAction enumerator is converted to the int) */
#[unsafe(no_mangle)]
pub static mut recoveryTargetAction: c_int = RECOVERY_TARGET_ACTION_PAUSE as c_int;
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut recoveryTargetXid: TransactionId = 0;
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut recovery_target_time_string: *mut c_char = null_mut();
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut recoveryTargetTime: TimestampTz = 0;
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut recoveryTargetName: *const c_char = null();
/* a tentative definition in the C (a common symbol, zero-initialized) */
#[unsafe(no_mangle)]
pub static mut recoveryTargetLSN: XLogRecPtr = 0;
#[unsafe(no_mangle)]
pub static mut recovery_min_apply_delay: c_int = 0;

/* options formerly taken from recovery.conf for XLOG streaming */
#[unsafe(no_mangle)]
pub static mut PrimaryConnInfo: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut PrimarySlotName: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut wal_receiver_create_temp_slot: bool = false;

/* the variables above have the types access/xlogrecovery.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 6] = [
            &raw mut pg_sys::recoveryRestoreCommand,
            &raw mut recoveryRestoreCommand,
            &raw mut pg_sys::recoveryEndCommand,
            &raw mut recoveryEndCommand,
            &raw mut pg_sys::archiveCleanupCommand,
            &raw mut archiveCleanupCommand,
        ];
        let _: [*mut RecoveryTargetType; 2] =
            [&raw mut pg_sys::recoveryTarget, &raw mut recoveryTarget];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::recoveryTargetInclusive,
            &raw mut recoveryTargetInclusive,
        ];
        let _: [*mut c_int; 4] = [
            &raw mut pg_sys::recoveryTargetAction,
            &raw mut recoveryTargetAction,
            &raw mut pg_sys::recovery_min_apply_delay,
            &raw mut recovery_min_apply_delay,
        ];
        let _: [*mut TransactionId; 2] = [
            &raw mut pg_sys::recoveryTargetXid,
            &raw mut recoveryTargetXid,
        ];
        let _: [*mut *mut c_char; 6] = [
            &raw mut pg_sys::recovery_target_time_string,
            &raw mut recovery_target_time_string,
            &raw mut pg_sys::PrimaryConnInfo,
            &raw mut PrimaryConnInfo,
            &raw mut pg_sys::PrimarySlotName,
            &raw mut PrimarySlotName,
        ];
        let _: [*mut TimestampTz; 2] = [
            &raw mut pg_sys::recoveryTargetTime,
            &raw mut recoveryTargetTime,
        ];
        let _: [*mut *const c_char; 2] = [
            &raw mut pg_sys::recoveryTargetName,
            &raw mut recoveryTargetName,
        ];
        let _: [*mut XLogRecPtr; 2] = [
            &raw mut pg_sys::recoveryTargetLSN,
            &raw mut recoveryTargetLSN,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::wal_receiver_create_temp_slot,
            &raw mut wal_receiver_create_temp_slot,
        ];
    }
};

/*
 * recoveryTargetTimeLineGoal: what the user requested, if any
 *
 * recoveryTargetTLIRequested: numeric value of requested timeline, if constant
 *
 * recoveryTargetTLI: the currently understood target timeline; changes
 *
 * expectedTLEs: a list of TimeLineHistoryEntries for recoveryTargetTLI and
 * the timelines of its known parents, newest first (so recoveryTargetTLI is
 * always the first list member).  Only these TLIs are expected to be seen in
 * the WAL segments we read, and indeed only these TLIs will be considered as
 * candidate WAL files to open at all.
 *
 * curFileTLI: the TLI appearing in the name of the current input WAL file.
 * (This is not necessarily the same as the timeline from which we are
 * replaying WAL, which StartupXLOG calls replayTLI, because we could be
 * scanning data that was copied from an ancestor timeline when the current
 * file was created.)  During a sequential scan we do not allow this value
 * to decrease.
 */
#[unsafe(no_mangle)]
pub static mut recoveryTargetTimeLineGoal: RecoveryTargetTimeLineGoal =
    RECOVERY_TARGET_TIMELINE_LATEST;
#[unsafe(no_mangle)]
pub static mut recoveryTargetTLIRequested: TimeLineID = 0;
#[unsafe(no_mangle)]
pub static mut recoveryTargetTLI: TimeLineID = 0;
static mut expectedTLEs: *mut List = null_mut();
static mut curFileTLI: TimeLineID = 0;

/* the variables above have the types access/xlogrecovery.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut RecoveryTargetTimeLineGoal; 2] = [
            &raw mut pg_sys::recoveryTargetTimeLineGoal,
            &raw mut recoveryTargetTimeLineGoal,
        ];
        let _: [*mut TimeLineID; 4] = [
            &raw mut pg_sys::recoveryTargetTLIRequested,
            &raw mut recoveryTargetTLIRequested,
            &raw mut pg_sys::recoveryTargetTLI,
            &raw mut recoveryTargetTLI,
        ];
    }
};

/*
 * When ArchiveRecoveryRequested is set, archive recovery was requested,
 * ie. signal files were present.  When InArchiveRecovery is set, we are
 * currently recovering using offline XLOG archives.  These variables are only
 * valid in the startup process.
 *
 * When ArchiveRecoveryRequested is true, but InArchiveRecovery is false, we're
 * currently performing crash recovery using only XLOG files in pg_wal, but
 * will switch to using offline XLOG archives as soon as we reach the end of
 * WAL in pg_wal.
 */
#[unsafe(no_mangle)]
pub static mut ArchiveRecoveryRequested: bool = false;
#[unsafe(no_mangle)]
pub static mut InArchiveRecovery: bool = false;

/*
 * When StandbyModeRequested is set, standby mode was requested, i.e.
 * standby.signal file was present.  When StandbyMode is set, we are currently
 * in standby mode.  These variables are only valid in the startup process.
 * They work similarly to ArchiveRecoveryRequested and InArchiveRecovery.
 */
static mut StandbyModeRequested: bool = false;
#[unsafe(no_mangle)]
pub static mut StandbyMode: bool = false;

/* was a signal file present at startup? */
static mut standby_signal_file_found: bool = false;
static mut recovery_signal_file_found: bool = false;

/*
 * CheckPointLoc is the position of the checkpoint record that determines
 * where to start the replay.  It comes from the backup label file or the
 * control file.
 *
 * RedoStartLSN is the checkpoint's REDO location, also from the backup label
 * file or the control file.  In standby mode, XLOG streaming usually starts
 * from the position where an invalid record was found.  But if we fail to
 * read even the initial checkpoint record, we use the REDO location instead
 * of the checkpoint location as the start position of XLOG streaming.
 * Otherwise we would have to jump backwards to the REDO location after
 * reading the checkpoint record, because the REDO record can precede the
 * checkpoint record.
 */
/* (InvalidXLogRecPtr, an int 0, is converted to the XLogRecPtr) */
static mut CheckPointLoc: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
static mut CheckPointTLI: TimeLineID = 0;
static mut RedoStartLSN: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
static mut RedoStartTLI: TimeLineID = 0;

/*
 * Local copy of SharedHotStandbyActive variable. False actually means "not
 * known, need to check the shared state".
 */
static mut LocalHotStandbyActive: bool = false;

/*
 * Local copy of SharedPromoteIsTriggered variable. False actually means "not
 * known, need to check the shared state".
 */
static mut LocalPromoteIsTriggered: bool = false;

/* Has the recovery code requested a walreceiver wakeup? */
/* (no initializer in the C: a static, zero-initialized) */
static mut doRequestWalReceiverReply: bool = false;

/* XLogReader object used to parse the WAL records */
static mut xlogreader: *mut XLogReaderState = null_mut();

/* XLogPrefetcher object used to consume WAL records with read-ahead */
static mut xlogprefetcher: *mut XLogPrefetcher = null_mut();

/* Parameters passed down from ReadRecord to the XLogPageRead callback. */
#[repr(C)]
struct XLogPageReadPrivate {
    emode: c_int,
    fetching_ckpt: bool, /* are we fetching a checkpoint record? */
    randAccess: bool,
    replayTLI: TimeLineID,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<XLogPageReadPrivate>() == 12);
const _: () = assert!(align_of::<XLogPageReadPrivate>() == 4);
const _: () = assert!(offset_of!(XLogPageReadPrivate, emode) == 0);
const _: () = assert!(offset_of!(XLogPageReadPrivate, fetching_ckpt) == 4);
const _: () = assert!(offset_of!(XLogPageReadPrivate, randAccess) == 5);
const _: () = assert!(offset_of!(XLogPageReadPrivate, replayTLI) == 8);

/* flag to tell XLogPageRead that we have started replaying */
static mut InRedo: bool = false;

/*
 * Codes indicating where we got a WAL file from during recovery, or where
 * to attempt to get one.
 */
type XLogSource = c_uint;
const XLOG_FROM_ANY: XLogSource = 0; /* request to read WAL from any source */
const XLOG_FROM_ARCHIVE: XLogSource = 1; /* restored using restore_command */
const XLOG_FROM_PG_WAL: XLogSource = 2; /* existing file in pg_wal */
const XLOG_FROM_STREAM: XLogSource = 3; /* streamed from primary */

/* human-readable names for XLogSources, for debugging output */
static xlogSourceNames: [&CStr; 4] = [c"any", c"archive", c"pg_wal", c"stream"];

/*
 * readFile is -1 or a kernel FD for the log file segment that's currently
 * open for reading.  readSegNo identifies the segment.  readOff is the offset
 * of the page just read, readLen indicates how much of it has been read into
 * readBuf, and readSource indicates where we got the currently open file from.
 *
 * Note: we could use Reserve/ReleaseExternalFD to track consumption of this
 * FD too (like for openLogFile in xlog.c); but it doesn't currently seem
 * worthwhile, since the XLOG is not read by general-purpose sessions.
 */
static mut readFile: c_int = -1;
static mut readSegNo: XLogSegNo = 0;
static mut readOff: uint32 = 0;
static mut readLen: uint32 = 0;
static mut readSource: XLogSource = XLOG_FROM_ANY;

/*
 * Keeps track of which source we're currently reading from. This is
 * different from readSource in that this is always set, even when we don't
 * currently have a WAL file open. If lastSourceFailed is set, our last
 * attempt to read from currentSource failed, and we should try another source
 * next.
 *
 * pendingWalRcvRestart is set when a config change occurs that requires a
 * walreceiver restart.  This is only valid in XLOG_FROM_STREAM state.
 */
static mut currentSource: XLogSource = XLOG_FROM_ANY;
static mut lastSourceFailed: bool = false;
static mut pendingWalRcvRestart: bool = false;

/*
 * These variables track when we last obtained some WAL data to process,
 * and where we got it from.  (XLogReceiptSource is initially the same as
 * readSource, but readSource gets reset to zero when we don't have data
 * to process right now.  It is also different from currentSource, which
 * also changes when we try to read from a source and fail, while
 * XLogReceiptSource tracks where we last successfully read some WAL.)
 */
static mut XLogReceiptTime: TimestampTz = 0;
static mut XLogReceiptSource: XLogSource = XLOG_FROM_ANY;

/* Local copy of WalRcv->flushedUpto */
static mut flushedUpto: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
static mut receiveTLI: TimeLineID = 0;

/*
 * Copy of minRecoveryPoint and backupEndPoint from the control file.
 *
 * In order to reach consistency, we must replay the WAL up to
 * minRecoveryPoint.  If backupEndRequired is true, we must also reach
 * backupEndPoint, or if it's invalid, an end-of-backup record corresponding
 * to backupStartPoint.
 *
 * Note: In archive recovery, after consistency has been reached, the
 * functions in xlog.c will start updating minRecoveryPoint in the control
 * file.  But this copy of minRecoveryPoint variable reflects the value at the
 * beginning of recovery, and is *not* updated after consistency is reached.
 */
/* (no initializers in the C: statics, zero-initialized) */
static mut minRecoveryPoint: XLogRecPtr = 0;
static mut minRecoveryPointTLI: TimeLineID = 0;

static mut backupStartPoint: XLogRecPtr = 0;
static mut backupEndPoint: XLogRecPtr = 0;
static mut backupEndRequired: bool = false;

/*
 * Have we reached a consistent database state?  In crash recovery, we have
 * to replay all the WAL, so reachedConsistency is never set.  During archive
 * recovery, the database is consistent once minRecoveryPoint is reached.
 *
 * Consistent state means that the system is internally consistent, all
 * the WAL has been replayed up to a certain point, and importantly, there
 * is no trace of later actions on disk.
 *
 * This flag is used only by the startup process and postmaster. When
 * minRecoveryPoint is reached, the startup process sets it to true and
 * sends a PMSIGNAL_RECOVERY_CONSISTENT signal to the postmaster,
 * which then sets it to true upon receiving the signal.
 */
#[unsafe(no_mangle)]
pub static mut reachedConsistency: bool = false;

/* the variables above have the types access/xlog.h and access/xlogrecovery.h declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 8] = [
            &raw mut pg_sys::ArchiveRecoveryRequested,
            &raw mut ArchiveRecoveryRequested,
            &raw mut pg_sys::InArchiveRecovery,
            &raw mut InArchiveRecovery,
            &raw mut pg_sys::StandbyMode,
            &raw mut StandbyMode,
            &raw mut pg_sys::reachedConsistency,
            &raw mut reachedConsistency,
        ];
    }
};

/* Buffers dedicated to consistency checks of size BLCKSZ */
static mut replay_image_masked: *mut c_char = null_mut();
static mut primary_image_masked: *mut c_char = null_mut();

#[unsafe(no_mangle)]
pub static mut XLogRecoveryCtl: *mut XLogRecoveryCtlData = null_mut();

/* XLogRecoveryCtl has the type access/xlogrecovery.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut XLogRecoveryCtlData; 2] =
            [&raw mut pg_sys::XLogRecoveryCtl, &raw mut XLogRecoveryCtl];
    }
};

/*
 * static void XLogRecoveryShmemRequest(void *arg);
 * static void XLogRecoveryShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static XLogRecoveryShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(XLogRecoveryShmemRequest),
    init_fn: Some(XLogRecoveryShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* XLogRecoveryShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::XLogRecoveryShmemCallbacks,
            &raw const XLogRecoveryShmemCallbacks,
        ];
    }
};

/*
 * abortedRecPtr is the start pointer of a broken record at end of WAL when
 * recovery completes; missingContrecPtr is the location of the first
 * contrecord that went missing.  See CreateOverwriteContrecordRecord for
 * details.
 */
/* (no initializers in the C: statics, zero-initialized) */
static mut abortedRecPtr: XLogRecPtr = 0;
static mut missingContrecPtr: XLogRecPtr = 0;

/*
 * if recoveryStopsBefore/After returns true, it saves information of the stop
 * point here
 */
/* (no initializers in the C: statics, zero-initialized) */
static mut recoveryStopXid: TransactionId = 0;
static mut recoveryStopTime: TimestampTz = 0;
static mut recoveryStopLSN: XLogRecPtr = 0;
static mut recoveryStopName: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
static mut recoveryStopAfter: bool = false;

/* prototypes for local functions */
/*
 * static void ApplyWalRecord(XLogReaderState *xlogreader, XLogRecord *record, TimeLineID *replayTLI);
 *
 * static void EnableStandbyMode(void);
 * static void readRecoverySignalFile(void);
 * static void validateRecoveryParameters(void);
 * static bool read_backup_label(XLogRecPtr *checkPointLoc,
 *							  TimeLineID *backupLabelTLI,
 *							  bool *backupEndRequired, bool *backupFromStandby);
 * static bool read_tablespace_map(List **tablespaces);
 *
 * static void xlogrecovery_redo(XLogReaderState *record, TimeLineID replayTLI);
 * static void CheckRecoveryConsistency(void);
 * static void rm_redo_error_callback(void *arg);
 * #ifdef WAL_DEBUG
 * static void xlog_outrec(StringInfo buf, XLogReaderState *record);
 * #endif
 * static void xlog_block_info(StringInfo buf, XLogReaderState *record);
 * static void checkTimeLineSwitch(XLogRecPtr lsn, TimeLineID newTLI,
 *								TimeLineID prevTLI, TimeLineID replayTLI);
 * static bool getRecordTimestamp(XLogReaderState *record, TimestampTz *recordXtime);
 * static void verifyBackupPageConsistency(XLogReaderState *record);
 *
 * static bool recoveryStopsBefore(XLogReaderState *record);
 * static bool recoveryStopsAfter(XLogReaderState *record);
 * static char *getRecoveryStopReason(void);
 * static void recoveryPausesHere(bool endOfRecovery);
 * static bool recoveryApplyDelay(XLogReaderState *record);
 * static void ConfirmRecoveryPaused(void);
 *
 * static XLogRecord *ReadRecord(XLogPrefetcher *xlogprefetcher,
 *							  int emode, bool fetching_ckpt,
 *							  TimeLineID replayTLI);
 *
 * static int	XLogPageRead(XLogReaderState *xlogreader, XLogRecPtr targetPagePtr,
 *						 int reqLen, XLogRecPtr targetRecPtr, char *readBuf);
 * static XLogPageReadResult WaitForWALToBecomeAvailable(XLogRecPtr RecPtr,
 *													  bool randAccess,
 *													  bool fetching_ckpt,
 *													  XLogRecPtr tliRecPtr,
 *													  TimeLineID replayTLI,
 *													  XLogRecPtr replayLSN,
 *													  bool nonblocking);
 * static int	emode_for_corrupt_record(int emode, XLogRecPtr RecPtr);
 * static XLogRecord *ReadCheckpointRecord(XLogPrefetcher *xlogprefetcher,
 *										XLogRecPtr RecPtr, TimeLineID replayTLI);
 * static bool rescanLatestTimeLine(TimeLineID replayTLI, XLogRecPtr replayLSN);
 * static int	XLogFileRead(XLogSegNo segno, TimeLineID tli,
 *						 XLogSource source, bool notfoundOk);
 * static int	XLogFileReadAnyTLI(XLogSegNo segno, XLogSource source);
 *
 * static bool CheckForStandbyTrigger(void);
 * static void SetPromoteIsTriggered(void);
 * static bool HotStandbyActiveInReplay(void);
 *
 * static void SetCurrentChunkStartTime(TimestampTz xtime);
 * static void SetLatestXTime(TimestampTz xtime);
 */

/*
 * Register shared memory for WAL recovery
 */
unsafe extern "C" fn XLogRecoveryShmemRequest(_arg: *mut c_void) {
    /* (the size_t sizeof is converted to the ssize_t field) */
    ShmemRequestStruct!(
        name: c"XLOG Recovery Ctl".as_ptr(),
        size: size_of::<XLogRecoveryCtlData>() as isize,
        ptr: (&raw mut XLogRecoveryCtl).cast::<*mut c_void>(),
    );
}

unsafe extern "C" fn XLogRecoveryShmemInit(_arg: *mut c_void) {
    memset(
        XLogRecoveryCtl.cast::<c_void>(),
        0,
        size_of::<XLogRecoveryCtlData>(),
    );

    SpinLockInit(&raw mut (*XLogRecoveryCtl).info_lck);
    InitSharedLatch(&raw mut (*XLogRecoveryCtl).recoveryWakeupLatch);
    ConditionVariableInit(&raw mut (*XLogRecoveryCtl).recoveryNotPausedCV);
}

/*
 * A thin wrapper to enable StandbyMode and do other preparatory work as
 * needed.
 */
unsafe fn EnableStandbyMode() {
    StandbyMode = true;

    /*
     * To avoid server log bloat, we don't report recovery progress in a
     * standby as it will always be in recovery unless promoted. We disable
     * startup progress timeout in standby mode to avoid calling
     * startup_progress_timeout_handler() unnecessarily.
     */
    disable_startup_progress_timeout();
}

/*
 * Prepare the system for WAL recovery, if needed.
 *
 * This is called by StartupXLOG() which coordinates the server startup
 * sequence.  This function analyzes the control file and the backup label
 * file, if any, and figures out whether we need to perform crash recovery or
 * archive recovery, and how far we need to replay the WAL to reach a
 * consistent state.
 *
 * This doesn't yet change the on-disk state, except for creating the symlinks
 * from table space map file if any, and for fetching WAL files needed to find
 * the checkpoint record.  On entry, the caller has already read the control
 * file into memory, and passes it as argument.  This function updates it to
 * reflect the recovery state, and the caller is expected to write it back to
 * disk after initializing other subsystems, but before calling
 * PerformWalRecovery().
 *
 * This initializes some global variables like ArchiveRecoveryRequested, and
 * StandbyModeRequested and InRecovery.
 */
/* XL_ROUTINE names every field of the routine; the macro would zero the rest */
#[allow(clippy::needless_update)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitWalRecovery(
    ControlFile: *mut ControlFileData,
    wasShutdown_ptr: *mut bool,
    haveBackupLabel_ptr: *mut bool,
    haveTblspcMap_ptr: *mut bool,
) {
    pg_func!(InitWalRecovery);
    let private: *mut XLogPageReadPrivate;
    let mut st = MaybeUninit::<stat>::uninit();
    let wasShutdown: bool;
    let record: *mut XLogRecord;
    let dbstate_at_startup: DBState;
    let mut haveTblspcMap: bool = false;
    let mut haveBackupLabel: bool = false;
    /* uninitialized in the C; memcpy() fills it before any read */
    let mut checkPoint: CheckPoint = core::mem::zeroed();
    let mut backupFromStandby: bool = false;

    dbstate_at_startup = (*ControlFile).state;

    /*
     * A startup process always starts with an inconsistent database. Set the
     * flag accordingly, even if it was inherited from a postmaster that had
     * already marked the database as consistent. This keeps the invariant
     * local to the startup process without requiring every fork path to clear
     * the flag.
     */
    reachedConsistency = false;

    /*
     * Initialize on the assumption we want to recover to the latest timeline
     * that's active according to pg_control.
     */
    if (*ControlFile).minRecoveryPointTLI > (*ControlFile).checkPointCopy.ThisTimeLineID {
        recoveryTargetTLI = (*ControlFile).minRecoveryPointTLI;
    } else {
        recoveryTargetTLI = (*ControlFile).checkPointCopy.ThisTimeLineID;
    }

    /*
     * Check for signal files, and if so set up state for offline recovery
     */
    readRecoverySignalFile();
    validateRecoveryParameters();

    /*
     * Take ownership of the wakeup latch if we're going to sleep during
     * recovery, if required.
     */
    if ArchiveRecoveryRequested {
        OwnLatch(&raw mut (*XLogRecoveryCtl).recoveryWakeupLatch);
    }

    /*
     * Set the WAL reading processor now, as it will be needed when reading
     * the checkpoint record required (backup_label or not).
     */
    private = palloc0_object::<XLogPageReadPrivate>();
    xlogreader = XLogReaderAllocate(
        wal_segment_size,
        null(),
        XL_ROUTINE!(
            page_read: Some(XLogPageRead),
            segment_open: None,
            segment_close: Some(wal_segment_close)
        ),
        private.cast::<c_void>(),
    );
    if xlogreader.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!("Failed while allocating a WAL reading processor.")
        );
    }
    (*xlogreader).system_identifier = (*ControlFile).system_identifier;

    /*
     * Set the WAL decode buffer size.  This limits how far ahead we can read
     * in the WAL.
     */
    /* (the int wal_decode_buffer_size is converted to the size_t parameter) */
    XLogReaderSetDecodeBuffer(xlogreader, null_mut(), wal_decode_buffer_size as usize);

    /* Create a WAL prefetcher. */
    xlogprefetcher = XLogPrefetcherAllocate(xlogreader);

    /*
     * Allocate two page buffers dedicated to WAL consistency checks.  We do
     * it this way, rather than just making static arrays, for two reasons:
     * (1) no need to waste the storage in most instantiations of the backend;
     * (2) a static char array isn't guaranteed to have any particular
     * alignment, whereas palloc() will provide MAXALIGN'd storage.
     */
    /* (the int BLCKSZ is converted to the Size parameter) */
    replay_image_masked = palloc(BLCKSZ as Size).cast::<c_char>();
    primary_image_masked = palloc(BLCKSZ as Size).cast::<c_char>();

    /*
     * Read the backup_label file.  We want to run this part of the recovery
     * process after checking for signal files and after performing validation
     * of the recovery parameters.
     */
    if read_backup_label(
        &raw mut CheckPointLoc,
        &raw mut CheckPointTLI,
        &raw mut backupEndRequired,
        &raw mut backupFromStandby,
    ) {
        let mut tablespaces: *mut List = NIL;

        /*
         * Archive recovery was requested, and thanks to the backup label
         * file, we know how far we need to replay to reach consistency. Enter
         * archive recovery directly.
         */
        InArchiveRecovery = true;
        if StandbyModeRequested {
            EnableStandbyMode();
        }

        /*
         * Omitting backup_label when creating a new replica, PITR node etc.
         * unfortunately is a common cause of corruption.  Logging that
         * backup_label was used makes it a bit easier to exclude that as the
         * cause of observed corruption.
         *
         * Do so before we try to read the checkpoint record (which can fail),
         * as otherwise it can be hard to understand why a checkpoint other
         * than ControlFile->checkPoint is used.
         */
        ereport!(
            LOG,
            errmsg!(
                "starting backup recovery with redo LSN %X/%08X, checkpoint LSN %X/%08X, on timeline ID %u",
                /* LSN_FORMAT_ARGS(RedoStartLSN) */
                (RedoStartLSN >> 32) as uint32,
                RedoStartLSN as uint32,
                /* LSN_FORMAT_ARGS(CheckPointLoc) */
                (CheckPointLoc >> 32) as uint32,
                CheckPointLoc as uint32,
                CheckPointTLI
            )
        );

        /*
         * When a backup_label file is present, we want to roll forward from
         * the checkpoint it identifies, rather than using pg_control.
         */
        record = ReadCheckpointRecord(xlogprefetcher, CheckPointLoc, CheckPointTLI);
        if !record.is_null() {
            memcpy(
                (&raw mut checkPoint).cast::<c_void>(),
                XLogRecGetData(xlogreader).cast::<c_void>(),
                size_of::<CheckPoint>(),
            );
            /* (the uint8 xl_info is promoted to int) */
            wasShutdown = ((*record).xl_info as c_int & !XLR_INFO_MASK) == XLOG_CHECKPOINT_SHUTDOWN;
            ereport!(
                DEBUG1,
                errmsg_internal!(
                    "checkpoint record is at %X/%08X",
                    /* LSN_FORMAT_ARGS(CheckPointLoc) */
                    (CheckPointLoc >> 32) as uint32,
                    CheckPointLoc as uint32
                )
            );
            InRecovery = true; /* force recovery even if SHUTDOWNED */

            /*
             * Make sure that REDO location exists. This may not be the case
             * if there was a crash during an online backup, which left a
             * backup_label around that references a WAL segment that's
             * already been archived.
             */
            if checkPoint.redo < CheckPointLoc {
                XLogPrefetcherBeginRead(xlogprefetcher, checkPoint.redo);
                if ReadRecord(xlogprefetcher, LOG, false, checkPoint.ThisTimeLineID).is_null() {
                    ereport!(
                        FATAL,
                        errmsg!(
                            "could not find redo location %X/%08X referenced by checkpoint record at %X/%08X",
                            /* LSN_FORMAT_ARGS(checkPoint.redo) */
                            (checkPoint.redo >> 32) as uint32,
                            checkPoint.redo as uint32,
                            /* LSN_FORMAT_ARGS(CheckPointLoc) */
                            (CheckPointLoc >> 32) as uint32,
                            CheckPointLoc as uint32
                        ),
                        errhint!(
                            "If you are restoring from a backup, touch \"%s/recovery.signal\" or \"%s/standby.signal\" and add required recovery options.\nIf you are not restoring from a backup, try removing the file \"%s/backup_label\".\nBe careful: removing \"%s/backup_label\" will result in a corrupt cluster if restoring from a backup.",
                            DataDir,
                            DataDir,
                            DataDir,
                            DataDir
                        )
                    );
                }
            }
        } else {
            ereport!(
                FATAL,
                errmsg!(
                    "could not locate required checkpoint record at %X/%08X",
                    /* LSN_FORMAT_ARGS(CheckPointLoc) */
                    (CheckPointLoc >> 32) as uint32,
                    CheckPointLoc as uint32
                ),
                errhint!(
                    "If you are restoring from a backup, touch \"%s/recovery.signal\" or \"%s/standby.signal\" and add required recovery options.\nIf you are not restoring from a backup, try removing the file \"%s/backup_label\".\nBe careful: removing \"%s/backup_label\" will result in a corrupt cluster if restoring from a backup.",
                    DataDir,
                    DataDir,
                    DataDir,
                    DataDir
                )
            );
            /* wasShutdown = false;	/* keep compiler quiet */ */
        }

        /* Read the tablespace_map file if present and create symlinks. */
        if read_tablespace_map(&raw mut tablespaces) {
            let mut lc: *mut ListCell;

            foreach!(lc, tablespaces, {
                let ti: *mut tablespaceinfo = (*lfirst(lc)).cast::<tablespaceinfo>();
                let linkloc: *mut c_char;

                linkloc = psprintf!("%s/%u", PG_TBLSPC_DIR.as_ptr(), (*ti).oid);

                /*
                 * Remove the existing symlink if any and Create the symlink
                 * under PGDATA.
                 */
                remove_tablespace_symlink(linkloc);

                if symlink((*ti).path, linkloc) < 0 {
                    ereport!(
                        ERROR,
                        errcode_for_file_access(),
                        errmsg!("could not create symbolic link \"%s\": %m", linkloc)
                    );
                }

                pfree((*ti).path.cast::<c_void>());
                pfree(ti.cast::<c_void>());
            });

            /* tell the caller to delete it later */
            haveTblspcMap = true;
        }

        /* tell the caller to delete it later */
        haveBackupLabel = true;
    } else {
        /* No backup_label file has been found if we are here. */

        /*
         * If tablespace_map file is present without backup_label file, there
         * is no use of such file.  There is no harm in retaining it, but it
         * is better to get rid of the map file so that we don't have any
         * redundant file in data directory and it will avoid any sort of
         * confusion.  It seems prudent though to just rename the file out of
         * the way rather than delete it completely, also we ignore any error
         * that occurs in rename operation as even if map file is present
         * without backup_label file, it is harmless.
         */
        if stat(TABLESPACE_MAP.as_ptr(), st.as_mut_ptr()) == 0 {
            unlink(TABLESPACE_MAP_OLD.as_ptr());
            if durable_rename(TABLESPACE_MAP.as_ptr(), TABLESPACE_MAP_OLD.as_ptr(), DEBUG1) == 0 {
                ereport!(
                    LOG,
                    errmsg!(
                        "ignoring file \"%s\" because no file \"%s\" exists",
                        TABLESPACE_MAP.as_ptr(),
                        BACKUP_LABEL_FILE.as_ptr()
                    ),
                    errdetail!(
                        "File \"%s\" was renamed to \"%s\".",
                        TABLESPACE_MAP.as_ptr(),
                        TABLESPACE_MAP_OLD.as_ptr()
                    )
                );
            } else {
                ereport!(
                    LOG,
                    errmsg!(
                        "ignoring file \"%s\" because no file \"%s\" exists",
                        TABLESPACE_MAP.as_ptr(),
                        BACKUP_LABEL_FILE.as_ptr()
                    ),
                    errdetail!(
                        "Could not rename file \"%s\" to \"%s\": %m.",
                        TABLESPACE_MAP.as_ptr(),
                        TABLESPACE_MAP_OLD.as_ptr()
                    )
                );
            }
        }

        /*
         * It's possible that archive recovery was requested, but we don't
         * know how far we need to replay the WAL before we reach consistency.
         * This can happen for example if a base backup is taken from a
         * running server using an atomic filesystem snapshot, without calling
         * pg_backup_start/stop. Or if you just kill a running primary server
         * and put it into archive recovery by creating a recovery signal
         * file.
         *
         * Our strategy in that case is to perform crash recovery first,
         * replaying all the WAL present in pg_wal, and only enter archive
         * recovery after that.
         *
         * But usually we already know how far we need to replay the WAL (up
         * to minRecoveryPoint, up to backupEndPoint, or until we see an
         * end-of-backup record), and we can enter archive recovery directly.
         */
        if ArchiveRecoveryRequested
            && (XLogRecPtrIsValid((*ControlFile).minRecoveryPoint)
                || (*ControlFile).backupEndRequired
                || XLogRecPtrIsValid((*ControlFile).backupEndPoint)
                || (*ControlFile).state == DB_SHUTDOWNED)
        {
            InArchiveRecovery = true;
            if StandbyModeRequested {
                EnableStandbyMode();
            }
        }

        /*
         * For the same reason as when starting up with backup_label present,
         * emit a log message when we continue initializing from a base
         * backup.
         */
        if XLogRecPtrIsValid((*ControlFile).backupStartPoint) {
            ereport!(
                LOG,
                errmsg!(
                    "restarting backup recovery with redo LSN %X/%08X",
                    /* LSN_FORMAT_ARGS(ControlFile->backupStartPoint) */
                    ((*ControlFile).backupStartPoint >> 32) as uint32,
                    (*ControlFile).backupStartPoint as uint32
                )
            );
        }

        /* Get the last valid checkpoint record. */
        CheckPointLoc = (*ControlFile).checkPoint;
        CheckPointTLI = (*ControlFile).checkPointCopy.ThisTimeLineID;
        RedoStartLSN = (*ControlFile).checkPointCopy.redo;
        RedoStartTLI = (*ControlFile).checkPointCopy.ThisTimeLineID;
        record = ReadCheckpointRecord(xlogprefetcher, CheckPointLoc, CheckPointTLI);
        if !record.is_null() {
            ereport!(
                DEBUG1,
                errmsg_internal!(
                    "checkpoint record is at %X/%08X",
                    /* LSN_FORMAT_ARGS(CheckPointLoc) */
                    (CheckPointLoc >> 32) as uint32,
                    CheckPointLoc as uint32
                )
            );
        } else {
            /*
             * We used to attempt to go back to a secondary checkpoint record
             * here, but only when not in standby mode. We now just fail if we
             * can't read the last checkpoint because this allows us to
             * simplify processing around checkpoints.
             */
            ereport!(
                FATAL,
                errmsg!(
                    "could not locate a valid checkpoint record at %X/%08X",
                    /* LSN_FORMAT_ARGS(CheckPointLoc) */
                    (CheckPointLoc >> 32) as uint32,
                    CheckPointLoc as uint32
                )
            );
        }
        memcpy(
            (&raw mut checkPoint).cast::<c_void>(),
            XLogRecGetData(xlogreader).cast::<c_void>(),
            size_of::<CheckPoint>(),
        );
        /* (the uint8 xl_info is promoted to int) */
        wasShutdown = ((*record).xl_info as c_int & !XLR_INFO_MASK) == XLOG_CHECKPOINT_SHUTDOWN;

        /* Make sure that REDO location exists. */
        if checkPoint.redo < CheckPointLoc {
            XLogPrefetcherBeginRead(xlogprefetcher, checkPoint.redo);
            if ReadRecord(xlogprefetcher, LOG, false, checkPoint.ThisTimeLineID).is_null() {
                ereport!(
                    FATAL,
                    errmsg!(
                        "could not find redo location %X/%08X referenced by checkpoint record at %X/%08X",
                        /* LSN_FORMAT_ARGS(checkPoint.redo) */
                        (checkPoint.redo >> 32) as uint32,
                        checkPoint.redo as uint32,
                        /* LSN_FORMAT_ARGS(CheckPointLoc) */
                        (CheckPointLoc >> 32) as uint32,
                        CheckPointLoc as uint32
                    )
                );
            }
        }
    }

    if ArchiveRecoveryRequested {
        if StandbyModeRequested {
            ereport!(LOG, errmsg!("entering standby mode"));
        } else if recoveryTarget == RECOVERY_TARGET_XID {
            ereport!(
                LOG,
                errmsg!(
                    "starting point-in-time recovery to XID %u",
                    recoveryTargetXid
                )
            );
        } else if recoveryTarget == RECOVERY_TARGET_TIME {
            ereport!(
                LOG,
                errmsg!(
                    "starting point-in-time recovery to %s",
                    timestamptz_to_str(recoveryTargetTime)
                )
            );
        } else if recoveryTarget == RECOVERY_TARGET_NAME {
            ereport!(
                LOG,
                errmsg!(
                    "starting point-in-time recovery to \"%s\"",
                    recoveryTargetName
                )
            );
        } else if recoveryTarget == RECOVERY_TARGET_LSN {
            ereport!(
                LOG,
                errmsg!(
                    "starting point-in-time recovery to WAL location (LSN) \"%X/%08X\"",
                    /* LSN_FORMAT_ARGS(recoveryTargetLSN) */
                    (recoveryTargetLSN >> 32) as uint32,
                    recoveryTargetLSN as uint32
                )
            );
        } else if recoveryTarget == RECOVERY_TARGET_IMMEDIATE {
            ereport!(
                LOG,
                errmsg!("starting point-in-time recovery to earliest consistent point")
            );
        } else {
            ereport!(LOG, errmsg!("starting archive recovery"));
        }
    }

    /*
     * If the location of the checkpoint record is not on the expected
     * timeline in the history of the requested timeline, we cannot proceed:
     * the backup is not part of the history of the requested timeline.
     */
    Assert!(!expectedTLEs.is_null()); /* was initialized by reading checkpoint
     * record */
    if tliOfPointInHistory(CheckPointLoc, expectedTLEs) != CheckPointTLI {
        let switchpoint: XLogRecPtr;

        /*
         * tliSwitchPoint will throw an error if the checkpoint's timeline is
         * not in expectedTLEs at all.
         */
        switchpoint = tliSwitchPoint(CheckPointTLI, expectedTLEs, null_mut());
        ereport!(
            FATAL,
            errmsg!(
                "requested timeline %u is not a child of this server's history",
                recoveryTargetTLI
            ),
            /* translator: %s is a backup_label file or a pg_control file */
            errdetail!(
                "Latest checkpoint in file \"%s\" is at %X/%08X on timeline %u, but in the history of the requested timeline, the server forked off from that timeline at %X/%08X.",
                if haveBackupLabel {
                    c"backup_label".as_ptr()
                } else {
                    c"pg_control".as_ptr()
                },
                /* LSN_FORMAT_ARGS(CheckPointLoc) */
                (CheckPointLoc >> 32) as uint32,
                CheckPointLoc as uint32,
                CheckPointTLI,
                /* LSN_FORMAT_ARGS(switchpoint) */
                (switchpoint >> 32) as uint32,
                switchpoint as uint32
            )
        );
    }

    /*
     * The min recovery point should be part of the requested timeline's
     * history, too.
     */
    if XLogRecPtrIsValid((*ControlFile).minRecoveryPoint)
        && tliOfPointInHistory(
            (*ControlFile).minRecoveryPoint.wrapping_sub(1),
            expectedTLEs,
        ) != (*ControlFile).minRecoveryPointTLI
    {
        ereport!(
            FATAL,
            errmsg!(
                "requested timeline %u does not contain minimum recovery point %X/%08X on timeline %u",
                recoveryTargetTLI,
                /* LSN_FORMAT_ARGS(ControlFile->minRecoveryPoint) */
                ((*ControlFile).minRecoveryPoint >> 32) as uint32,
                (*ControlFile).minRecoveryPoint as uint32,
                (*ControlFile).minRecoveryPointTLI
            )
        );
    }

    ereport!(
        DEBUG1,
        errmsg_internal!(
            "redo record is at %X/%08X; shutdown %s",
            /* LSN_FORMAT_ARGS(checkPoint.redo) */
            (checkPoint.redo >> 32) as uint32,
            checkPoint.redo as uint32,
            if wasShutdown {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            }
        )
    );
    ereport!(
        DEBUG1,
        /* "next transaction ID: " UINT64_FORMAT "; next OID: %u" */
        errmsg_internal!(
            "next transaction ID: %llu; next OID: %u",
            U64FromFullTransactionId(checkPoint.nextXid),
            checkPoint.nextOid
        )
    );
    ereport!(
        DEBUG1,
        /* "next MultiXactId: %u; next MultiXactOffset: %" PRIu64 */
        errmsg_internal!(
            "next MultiXactId: %u; next MultiXactOffset: %llu",
            checkPoint.nextMulti,
            checkPoint.nextMultiOffset
        )
    );
    ereport!(
        DEBUG1,
        errmsg_internal!(
            "oldest unfrozen transaction ID: %u, in database %u",
            checkPoint.oldestXid,
            checkPoint.oldestXidDB
        )
    );
    ereport!(
        DEBUG1,
        errmsg_internal!(
            "oldest MultiXactId: %u, in database %u",
            checkPoint.oldestMulti,
            checkPoint.oldestMultiDB
        )
    );
    ereport!(
        DEBUG1,
        errmsg_internal!(
            "commit timestamp Xid oldest/newest: %u/%u",
            checkPoint.oldestCommitTsXid,
            checkPoint.newestCommitTsXid
        )
    );
    if !TransactionIdIsNormal(XidFromFullTransactionId(checkPoint.nextXid)) {
        ereport!(PANIC, errmsg!("invalid next transaction ID"));
    }

    /* sanity check */
    if checkPoint.redo > CheckPointLoc {
        ereport!(PANIC, errmsg!("invalid redo in checkpoint record"));
    }

    /*
     * Check whether we need to force recovery from WAL.  If it appears to
     * have been a clean shutdown and we did not have a recovery signal file,
     * then assume no recovery needed.
     */
    if checkPoint.redo < CheckPointLoc {
        if wasShutdown {
            ereport!(PANIC, errmsg!("invalid redo record in shutdown checkpoint"));
        }
        InRecovery = true;
    } else if (*ControlFile).state != DB_SHUTDOWNED {
        InRecovery = true;
    } else if ArchiveRecoveryRequested {
        /* force recovery due to presence of recovery signal file */
        InRecovery = true;
    }

    /*
     * If recovery is needed, update our in-memory copy of pg_control to show
     * that we are recovering and to show the selected checkpoint as the place
     * we are starting from. We also mark pg_control with any minimum recovery
     * stop point obtained from a backup history file.
     *
     * We don't write the changes to disk yet, though. Only do that after
     * initializing various subsystems.
     */
    if InRecovery {
        if InArchiveRecovery {
            (*ControlFile).state = DB_IN_ARCHIVE_RECOVERY;
        } else {
            ereport!(
                LOG,
                errmsg!(
                    "database system was not properly shut down; automatic recovery in progress"
                )
            );
            if recoveryTargetTLI > (*ControlFile).checkPointCopy.ThisTimeLineID {
                ereport!(
                    LOG,
                    errmsg!(
                        "crash recovery starts in timeline %u and has target timeline %u",
                        (*ControlFile).checkPointCopy.ThisTimeLineID,
                        recoveryTargetTLI
                    )
                );
            }
            (*ControlFile).state = DB_IN_CRASH_RECOVERY;
        }
        (*ControlFile).checkPoint = CheckPointLoc;
        (*ControlFile).checkPointCopy = checkPoint;
        if InArchiveRecovery {
            /* initialize minRecoveryPoint if not set yet */
            if (*ControlFile).minRecoveryPoint < checkPoint.redo {
                (*ControlFile).minRecoveryPoint = checkPoint.redo;
                (*ControlFile).minRecoveryPointTLI = checkPoint.ThisTimeLineID;
            }
        }

        /*
         * Set backupStartPoint if we're starting recovery from a base backup.
         *
         * Also set backupEndPoint and use minRecoveryPoint as the backup end
         * location if we're starting recovery from a base backup which was
         * taken from a standby. In this case, the database system status in
         * pg_control must indicate that the database was already in recovery.
         * Usually that will be DB_IN_ARCHIVE_RECOVERY but also can be
         * DB_SHUTDOWNED_IN_RECOVERY if recovery previously was interrupted
         * before reaching this point; e.g. because restore_command or
         * primary_conninfo were faulty.
         *
         * Any other state indicates that the backup somehow became corrupted
         * and we can't sensibly continue with recovery.
         */
        if haveBackupLabel {
            (*ControlFile).backupStartPoint = checkPoint.redo;
            (*ControlFile).backupEndRequired = backupEndRequired;

            if backupFromStandby {
                if dbstate_at_startup != DB_IN_ARCHIVE_RECOVERY
                    && dbstate_at_startup != DB_SHUTDOWNED_IN_RECOVERY
                {
                    ereport!(
                        FATAL,
                        errmsg!("backup_label contains data inconsistent with control file"),
                        errhint!(
                            "This means that the backup is corrupted and you will have to use another backup for recovery."
                        )
                    );
                }
                (*ControlFile).backupEndPoint = (*ControlFile).minRecoveryPoint;
            }
        }
    }

    /* remember these, so that we know when we have reached consistency */
    backupStartPoint = (*ControlFile).backupStartPoint;
    backupEndRequired = (*ControlFile).backupEndRequired;
    backupEndPoint = (*ControlFile).backupEndPoint;
    if InArchiveRecovery {
        minRecoveryPoint = (*ControlFile).minRecoveryPoint;
        minRecoveryPointTLI = (*ControlFile).minRecoveryPointTLI;
    } else {
        minRecoveryPoint = InvalidXLogRecPtr as XLogRecPtr;
        minRecoveryPointTLI = 0;
    }

    /*
     * Start recovery assuming that the final record isn't lost.
     */
    abortedRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    missingContrecPtr = InvalidXLogRecPtr as XLogRecPtr;

    *wasShutdown_ptr = wasShutdown;
    *haveBackupLabel_ptr = haveBackupLabel;
    *haveTblspcMap_ptr = haveTblspcMap;
}

/*
 * See if there are any recovery signal files and if so, set state for
 * recovery.
 *
 * See if there is a recovery command file (recovery.conf), and if so
 * throw an ERROR since as of PG12 we no longer recognize that.
 */
unsafe fn readRecoverySignalFile() {
    pg_func!(readRecoverySignalFile);
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    if IsBootstrapProcessingMode() {
        return;
    }

    /*
     * Check for old recovery API file: recovery.conf
     */
    if stat(RECOVERY_COMMAND_FILE.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!(
                "using recovery command file \"%s\" is not supported",
                RECOVERY_COMMAND_FILE.as_ptr()
            )
        );
    }

    /*
     * Remove unused .done file, if present. Ignore if absent.
     */
    unlink(RECOVERY_COMMAND_DONE.as_ptr());

    /*
     * Check for recovery signal files and if found, fsync them since they
     * represent server state information.  We don't sweat too much about the
     * possibility of fsync failure, however.
     */
    if stat(STANDBY_SIGNAL_FILE.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        let fd: c_int;

        /* (the int permission bits are converted to the mode_t parameter) */
        fd = BasicOpenFilePerm(
            STANDBY_SIGNAL_FILE.as_ptr(),
            O_RDWR | PG_BINARY,
            (S_IRUSR | S_IWUSR) as mode_t,
        );
        if fd >= 0 {
            let _ = pg_fsync(fd);
            close(fd);
        }
        standby_signal_file_found = true;
    }

    if stat(RECOVERY_SIGNAL_FILE.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        let fd: c_int;

        /* (the int permission bits are converted to the mode_t parameter) */
        fd = BasicOpenFilePerm(
            RECOVERY_SIGNAL_FILE.as_ptr(),
            O_RDWR | PG_BINARY,
            (S_IRUSR | S_IWUSR) as mode_t,
        );
        if fd >= 0 {
            let _ = pg_fsync(fd);
            close(fd);
        }
        recovery_signal_file_found = true;
    }

    /*
     * If both signal files are present, standby signal file takes precedence.
     * If neither is present then we won't enter archive recovery.
     */
    StandbyModeRequested = false;
    ArchiveRecoveryRequested = false;
    if standby_signal_file_found {
        StandbyModeRequested = true;
        ArchiveRecoveryRequested = true;
    } else if recovery_signal_file_found {
        StandbyModeRequested = false;
        ArchiveRecoveryRequested = true;
    } else {
        return;
    }

    /*
     * We don't support standby mode in standalone backends; that requires
     * other processes such as the WAL receiver to be alive.
     */
    if StandbyModeRequested && !IsUnderPostmaster {
        ereport!(
            FATAL,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("standby mode is not supported by single-user servers")
        );
    }
}

unsafe fn validateRecoveryParameters() {
    pg_func!(validateRecoveryParameters);
    if !ArchiveRecoveryRequested {
        return;
    }

    /*
     * Check for compulsory parameters
     */
    if StandbyModeRequested {
        if (PrimaryConnInfo.is_null() || strcmp(PrimaryConnInfo, c"".as_ptr()) == 0)
            && (recoveryRestoreCommand.is_null()
                || strcmp(recoveryRestoreCommand, c"".as_ptr()) == 0)
        {
            ereport!(
                WARNING,
                errmsg!("specified neither \"primary_conninfo\" nor \"restore_command\""),
                errhint!(
                    "The database server will regularly poll the pg_wal subdirectory to check for files placed there."
                )
            );
        }
    } else if recoveryRestoreCommand.is_null() || strcmp(recoveryRestoreCommand, c"".as_ptr()) == 0
    {
        ereport!(
            FATAL,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("must specify \"restore_command\" when standby mode is not enabled")
        );
    }

    /*
     * Override any inconsistent requests. Note that this is a change of
     * behaviour in 9.5; prior to this we simply ignored a request to pause if
     * hot_standby = off, which was surprising behaviour.
     */
    /* (the int recoveryTargetAction is compared with the enumerators as ints) */
    if recoveryTargetAction == RECOVERY_TARGET_ACTION_PAUSE as c_int && !EnableHotStandby {
        recoveryTargetAction = RECOVERY_TARGET_ACTION_SHUTDOWN as c_int;
    }

    /*
     * Final parsing of recovery_target_time string; see also
     * check_recovery_target_time().
     */
    if recoveryTarget == RECOVERY_TARGET_TIME {
        recoveryTargetTime = DatumGetTimestampTz(DirectFunctionCall3(
            timestamptz_in,
            CStringGetDatum(recovery_target_time_string),
            ObjectIdGetDatum(InvalidOid),
            Int32GetDatum(-1),
        ));
    }

    /*
     * If user specified recovery_target_timeline, validate it or compute the
     * "latest" value.  We can't do this until after we've gotten the restore
     * command and set InArchiveRecovery, because we need to fetch timeline
     * history files from the archive.
     */
    if recoveryTargetTimeLineGoal == RECOVERY_TARGET_TIMELINE_NUMERIC {
        let rtli: TimeLineID = recoveryTargetTLIRequested;

        /* Timeline 1 does not have a history file, all else should */
        if rtli != 1 && !existsTimeLineHistory(rtli) {
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("recovery target timeline %u does not exist", rtli)
            );
        }
        recoveryTargetTLI = rtli;
    } else if recoveryTargetTimeLineGoal == RECOVERY_TARGET_TIMELINE_LATEST {
        /* We start the "latest" search from pg_control's timeline */
        recoveryTargetTLI = findNewestTimeLine(recoveryTargetTLI);
    } else {
        /*
         * else we just use the recoveryTargetTLI as already read from
         * ControlFile
         */
        Assert!(recoveryTargetTimeLineGoal == RECOVERY_TARGET_TIMELINE_CONTROLFILE);
    }
}

/*
 * read_backup_label: check to see if a backup_label file is present
 *
 * If we see a backup_label during recovery, we assume that we are recovering
 * from a backup dump file, and we therefore roll forward from the checkpoint
 * identified by the label file, NOT what pg_control says.  This avoids the
 * problem that pg_control might have been archived one or more checkpoints
 * later than the start of the dump, and so if we rely on it as the start
 * point, we will fail to restore a consistent database state.
 *
 * Returns true if a backup_label was found (and fills the checkpoint
 * location and TLI into *checkPointLoc and *backupLabelTLI, respectively);
 * returns false if not. If this backup_label came from a streamed backup,
 * *backupEndRequired is set to true. If this backup_label was created during
 * recovery, *backupFromStandby is set to true.
 *
 * Also sets the global variables RedoStartLSN and RedoStartTLI with the LSN
 * and TLI read from the backup file.
 */
unsafe fn read_backup_label(
    checkPointLoc: *mut XLogRecPtr,
    backupLabelTLI: *mut TimeLineID,
    backupEndRequired_: *mut bool,
    backupFromStandby: *mut bool,
) -> bool {
    pg_func!(read_backup_label);
    /* uninitialized in the C; fscanf() fills them */
    let mut startxlogfilename: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut tli_from_walseg: TimeLineID = 0;
    let mut tli_from_file: TimeLineID = 0;
    let lfp: *mut FILE;
    let mut ch: c_char = 0;
    let mut backuptype: [c_char; 20] = [0; 20];
    let mut backupfrom: [c_char; 20] = [0; 20];
    let mut backuplabel: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut backuptime: [c_char; 128] = [0; 128];
    let mut hi: uint32 = 0;
    let mut lo: uint32 = 0;

    /* suppress possible uninitialized-variable warnings */
    *checkPointLoc = InvalidXLogRecPtr as XLogRecPtr;
    *backupLabelTLI = 0;
    *backupEndRequired_ = false;
    *backupFromStandby = false;

    /*
     * See if label file is present
     */
    lfp = AllocateFile(BACKUP_LABEL_FILE.as_ptr(), c"r".as_ptr());
    if lfp.is_null() {
        if *errno() != ENOENT {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", BACKUP_LABEL_FILE.as_ptr())
            );
        }
        return false; /* it's not there, all is fine */
    }

    /*
     * Read and parse the START WAL LOCATION and CHECKPOINT lines (this code
     * is pretty crude, but we are not expecting any variability in the file
     * format).
     */
    /* fscanf() is variadic: each conversion takes a pointer of the C's type */
    if fscanf(
        lfp,
        c"START WAL LOCATION: %X/%08X (file %08X%16s)%c".as_ptr(),
        &raw mut hi,
        &raw mut lo,
        &raw mut tli_from_walseg,
        startxlogfilename.as_mut_ptr(),
        &raw mut ch,
    ) != 5
        || ch != b'\n' as c_char
    {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("invalid data in file \"%s\"", BACKUP_LABEL_FILE.as_ptr())
        );
    }
    RedoStartLSN = ((hi as uint64) << 32) | lo as uint64;
    RedoStartTLI = tli_from_walseg;
    if fscanf(
        lfp,
        c"CHECKPOINT LOCATION: %X/%08X%c".as_ptr(),
        &raw mut hi,
        &raw mut lo,
        &raw mut ch,
    ) != 3
        || ch != b'\n' as c_char
    {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("invalid data in file \"%s\"", BACKUP_LABEL_FILE.as_ptr())
        );
    }
    *checkPointLoc = ((hi as uint64) << 32) | lo as uint64;
    *backupLabelTLI = tli_from_walseg;

    /*
     * BACKUP METHOD lets us know if this was a typical backup ("streamed",
     * which could mean either pg_basebackup or the pg_backup_start/stop
     * method was used) or if this label came from somewhere else (the only
     * other option today being from pg_rewind).  If this was a streamed
     * backup then we know that we need to play through until we get to the
     * end of the WAL which was generated during the backup (at which point we
     * will have reached consistency and backupEndRequired will be reset to be
     * false).
     */
    if fscanf(
        lfp,
        c"BACKUP METHOD: %19s\n".as_ptr(),
        backuptype.as_mut_ptr(),
    ) == 1
    {
        if strcmp(backuptype.as_ptr(), c"streamed".as_ptr()) == 0 {
            *backupEndRequired_ = true;
        }
    }

    /*
     * BACKUP FROM lets us know if this was from a primary or a standby.  If
     * it was from a standby, we'll double-check that the control file state
     * matches that of a standby.
     */
    if fscanf(
        lfp,
        c"BACKUP FROM: %19s\n".as_ptr(),
        backupfrom.as_mut_ptr(),
    ) == 1
    {
        if strcmp(backupfrom.as_ptr(), c"standby".as_ptr()) == 0 {
            *backupFromStandby = true;
        }
    }

    /*
     * Parse START TIME and LABEL. Those are not mandatory fields for recovery
     * but checking for their presence is useful for debugging and the next
     * sanity checks. Cope also with the fact that the result buffers have a
     * pre-allocated size, hence if the backup_label file has been generated
     * with strings longer than the maximum assumed here an incorrect parsing
     * happens. That's fine as only minor consistency checks are done
     * afterwards.
     */
    if fscanf(
        lfp,
        c"START TIME: %127[^\n]\n".as_ptr(),
        backuptime.as_mut_ptr(),
    ) == 1
    {
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "backup time %s in file \"%s\"",
                backuptime.as_ptr(),
                BACKUP_LABEL_FILE.as_ptr()
            )
        );
    }

    if fscanf(
        lfp,
        c"LABEL: %1023[^\n]\n".as_ptr(),
        backuplabel.as_mut_ptr(),
    ) == 1
    {
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "backup label %s in file \"%s\"",
                backuplabel.as_ptr(),
                BACKUP_LABEL_FILE.as_ptr()
            )
        );
    }

    /*
     * START TIMELINE is new as of 11. Its parsing is not mandatory, still use
     * it as a sanity check if present.
     */
    if fscanf(
        lfp,
        c"START TIMELINE: %u\n".as_ptr(),
        &raw mut tli_from_file,
    ) == 1
    {
        if tli_from_walseg != tli_from_file {
            ereport!(
                FATAL,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("invalid data in file \"%s\"", BACKUP_LABEL_FILE.as_ptr()),
                errdetail!(
                    "Timeline ID parsed is %u, but expected %u.",
                    tli_from_file,
                    tli_from_walseg
                )
            );
        }

        ereport!(
            DEBUG1,
            errmsg_internal!(
                "backup timeline %u in file \"%s\"",
                tli_from_file,
                BACKUP_LABEL_FILE.as_ptr()
            )
        );
    }

    if fscanf(
        lfp,
        c"INCREMENTAL FROM LSN: %X/%08X\n".as_ptr(),
        &raw mut hi,
        &raw mut lo,
    ) > 0
    {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("this is an incremental backup, not a data directory"),
            errhint!("Use pg_combinebackup to reconstruct a valid data directory.")
        );
    }

    if ferror(lfp) != 0 || FreeFile(lfp) != 0 {
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!("could not read file \"%s\": %m", BACKUP_LABEL_FILE.as_ptr())
        );
    }

    true
}

/*
 * read_tablespace_map: check to see if a tablespace_map file is present
 *
 * If we see a tablespace_map file during recovery, we assume that we are
 * recovering from a backup dump file, and we therefore need to create symlinks
 * as per the information present in tablespace_map file.
 *
 * Returns true if a tablespace_map file was found (and fills *tablespaces
 * with a tablespaceinfo struct for each tablespace listed in the file);
 * returns false if not.
 */
unsafe fn read_tablespace_map(tablespaces: *mut *mut List) -> bool {
    pg_func!(read_tablespace_map);
    let mut ti: *mut tablespaceinfo;
    let lfp: *mut FILE;
    /* uninitialized in the C; filled before it is read */
    let mut str: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut ch: c_int;
    let mut i: c_int;
    let mut n: c_int;
    let mut was_backslash: bool;

    /*
     * See if tablespace_map file is present
     */
    lfp = AllocateFile(TABLESPACE_MAP.as_ptr(), c"r".as_ptr());
    if lfp.is_null() {
        if *errno() != ENOENT {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", TABLESPACE_MAP.as_ptr())
            );
        }
        return false; /* it's not there, all is fine */
    }

    /*
     * Read and parse the link name and path lines from tablespace_map file
     * (this code is pretty crude, but we are not expecting any variability in
     * the file format).  De-escape any backslashes that were inserted.
     */
    i = 0;
    was_backslash = false;
    loop {
        ch = fgetc(lfp);
        if ch == EOF {
            break;
        }
        if !was_backslash && (ch == b'\n' as c_int || ch == b'\r' as c_int) {
            let mut endp: *mut c_char = null_mut();

            if i == 0 {
                continue; /* \r immediately followed by \n */
            }

            /*
             * The de-escaped line should contain an OID followed by exactly
             * one space followed by a path.  The path might start with
             * spaces, so don't be too liberal about parsing.
             */
            /* (i is below MAXPGPATH: the loop below stores at most MAXPGPATH - 1 bytes) */
            str[i as usize] = b'\0' as c_char;
            n = 0;
            while str[n as usize] != 0 && str[n as usize] != b' ' as c_char {
                n += 1;
            }
            if n < 1 || n >= i - 1 {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("invalid data in file \"%s\"", TABLESPACE_MAP.as_ptr())
                );
            }
            str[n as usize] = b'\0' as c_char;
            n += 1;

            ti = palloc0_object::<tablespaceinfo>();
            *errno() = 0;
            /* (the unsigned long is converted to the Oid field) */
            (*ti).oid = strtoul(str.as_ptr(), &raw mut endp, 10) as Oid;
            if *endp != b'\0' as c_char || *errno() == EINVAL || *errno() == ERANGE {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("invalid data in file \"%s\"", TABLESPACE_MAP.as_ptr())
                );
            }
            (*ti).path = pstrdup(str.as_ptr().offset(n as isize));
            *tablespaces = lappend(*tablespaces, ti.cast::<c_void>());

            i = 0;
            continue;
        } else if !was_backslash && ch == b'\\' as c_int {
            was_backslash = true;
        } else {
            /* (the int i is converted to size_t for the comparison) */
            if (i as usize) < size_of_val(&str) - 1 {
                /* (the int ch is converted to the char) */
                str[i as usize] = ch as c_char;
                i += 1;
            }
            was_backslash = false;
        }
    }

    if i != 0 || was_backslash {
        /* last line not terminated? */
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("invalid data in file \"%s\"", TABLESPACE_MAP.as_ptr())
        );
    }

    if ferror(lfp) != 0 || FreeFile(lfp) != 0 {
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!("could not read file \"%s\": %m", TABLESPACE_MAP.as_ptr())
        );
    }

    true
}

/*
 * Finish WAL recovery.
 *
 * This does not close the 'xlogreader' yet, because in some cases the caller
 * still wants to re-read the last checkpoint record by calling
 * ReadCheckpointRecord().
 *
 * Returns the position of the last valid or applied record, after which new
 * WAL should be appended, information about why recovery was ended, and some
 * other things. See the EndOfWalRecoveryInfo struct for details.
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's "endOfLog % XLOG_BLCKSZ != 0" */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FinishWalRecovery() -> *mut EndOfWalRecoveryInfo {
    let result: *mut EndOfWalRecoveryInfo = palloc_object::<EndOfWalRecoveryInfo>();
    let lastRec: XLogRecPtr;
    let lastRecTLI: TimeLineID;
    let endOfLog: XLogRecPtr;

    /*
     * Kill WAL receiver, if it's still running, before we continue to write
     * the startup checkpoint and aborted-contrecord records. It will trump
     * over these records and subsequent ones if it's still alive when we
     * start writing WAL.
     */
    XLogShutdownWalRcv();

    /*
     * Shutdown the slot sync worker to drop any temporary slots acquired by
     * it and to prevent it from keep trying to fetch the failover slots.
     *
     * We do not update the 'synced' column in 'pg_replication_slots' system
     * view from true to false here, as any failed update could leave 'synced'
     * column false for some slots. This could cause issues during slot sync
     * after restarting the server as a standby. While updating the 'synced'
     * column after switching to the new timeline is an option, it does not
     * simplify the handling for the 'synced' column. Therefore, we retain the
     * 'synced' column as true after promotion as it may provide useful
     * information about the slot origin.
     */
    ShutDownSlotSync();

    /*
     * We are now done reading the xlog from stream. Turn off streaming
     * recovery to force fetching the files (which would be required at end of
     * recovery, e.g., timeline history file) from archive or pg_wal.
     *
     * Note that standby mode must be turned off after killing WAL receiver,
     * i.e., calling XLogShutdownWalRcv().
     */
    Assert!(!WalRcvStreaming());
    StandbyMode = false;

    /*
     * Determine where to start writing WAL next.
     *
     * Re-fetch the last valid or last applied record, so we can identify the
     * exact endpoint of what we consider the valid portion of WAL.  There may
     * be an incomplete continuation record after that, in which case
     * 'abortedRecPtr' and 'missingContrecPtr' are set and the caller will
     * write a special OVERWRITE_CONTRECORD message to mark that the rest of
     * it is intentionally missing.  See CreateOverwriteContrecordRecord().
     *
     * An important side-effect of this is to load the last page into
     * xlogreader. The caller uses it to initialize the WAL for writing.
     */
    if !InRecovery {
        lastRec = CheckPointLoc;
        lastRecTLI = CheckPointTLI;
    } else {
        lastRec = (*XLogRecoveryCtl).lastReplayedReadRecPtr;
        lastRecTLI = (*XLogRecoveryCtl).lastReplayedTLI;
    }
    XLogPrefetcherBeginRead(xlogprefetcher, lastRec);
    /* (void) */
    ReadRecord(xlogprefetcher, PANIC, false, lastRecTLI);
    endOfLog = (*xlogreader).EndRecPtr;

    /*
     * Remember the TLI in the filename of the XLOG segment containing the
     * end-of-log.  It could be different from the timeline that endOfLog
     * nominally belongs to, if there was a timeline switch in that segment,
     * and we were reading the old WAL from a segment belonging to a higher
     * timeline.
     */
    (*result).endOfLogTLI = (*xlogreader).seg.ws_tli;

    if ArchiveRecoveryRequested {
        /*
         * We are no longer in archive recovery state.
         *
         * We are now done reading the old WAL.  Turn off archive fetching if
         * it was active.
         */
        Assert!(InArchiveRecovery);
        InArchiveRecovery = false;

        /*
         * If the ending log segment is still open, close it (to avoid
         * problems on Windows with trying to rename or delete an open file).
         */
        if readFile >= 0 {
            close(readFile);
            readFile = -1;
        }
    }

    /*
     * Copy the last partial block to the caller, for initializing the WAL
     * buffer for appending new WAL.
     */
    /* (the int XLOG_BLCKSZ is converted to XLogRecPtr for each %) */
    if endOfLog % XLOG_BLCKSZ as XLogRecPtr != 0 {
        let page: *mut c_char;
        let len: c_int;
        let pageBeginPtr: XLogRecPtr;

        pageBeginPtr = endOfLog.wrapping_sub(endOfLog % XLOG_BLCKSZ as XLogRecPtr);
        /* (the uint32 readOff is converted to uint64 for the comparison) */
        Assert!(readOff as uint64 == XLogSegmentOffset(pageBeginPtr, wal_segment_size));

        /* Copy the valid part of the last block */
        /* (the XLogRecPtr remainder, below XLOG_BLCKSZ, is converted to the int) */
        len = (endOfLog % XLOG_BLCKSZ as XLogRecPtr) as c_int;
        /* (the int len is converted to the size_t parameters) */
        page = palloc(len as Size).cast::<c_char>();
        memcpy(
            page.cast::<c_void>(),
            (*xlogreader).readBuf.cast::<c_void>(),
            len as usize,
        );

        (*result).lastPageBeginPtr = pageBeginPtr;
        (*result).lastPage = page;
    } else {
        /* There is no partial block to copy. */
        (*result).lastPageBeginPtr = endOfLog;
        (*result).lastPage = null_mut();
    }

    /*
     * Create a comment for the history file to explain why and where timeline
     * changed.
     */
    (*result).recoveryStopReason = getRecoveryStopReason();

    (*result).lastRec = lastRec;
    (*result).lastRecTLI = lastRecTLI;
    (*result).endOfLog = endOfLog;

    (*result).abortedRecPtr = abortedRecPtr;
    (*result).missingContrecPtr = missingContrecPtr;

    (*result).standby_signal_file_found = standby_signal_file_found;
    (*result).recovery_signal_file_found = recovery_signal_file_found;

    result
}

/*
 * Clean up the WAL reader and leftovers from restoring WAL from archive
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShutdownWalRecovery() {
    /* uninitialized in the C; snprintf() fills it */
    let mut recoveryPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    /* Final update of pg_stat_recovery_prefetch. */
    XLogPrefetcherComputeStats(xlogprefetcher);

    /* Shut down xlogreader */
    if readFile >= 0 {
        close(readFile);
        readFile = -1;
    }
    pfree((*xlogreader).private_data);
    XLogReaderFree(xlogreader);
    XLogPrefetcherFree(xlogprefetcher);

    if ArchiveRecoveryRequested {
        /*
         * Since there might be a partial WAL segment named RECOVERYXLOG, get
         * rid of it.
         */
        /* XLOGDIR "/RECOVERYXLOG" */
        snprintf!(
            recoveryPath.as_mut_ptr(),
            MAXPGPATH as usize,
            "pg_wal/RECOVERYXLOG"
        );
        unlink(recoveryPath.as_ptr()); /* ignore any error */

        /* Get rid of any remaining recovered timeline-history file, too */
        /* XLOGDIR "/RECOVERYHISTORY" */
        snprintf!(
            recoveryPath.as_mut_ptr(),
            MAXPGPATH as usize,
            "pg_wal/RECOVERYHISTORY"
        );
        unlink(recoveryPath.as_ptr()); /* ignore any error */
    }

    /*
     * We don't need the latch anymore. It's not strictly necessary to disown
     * it, but let's do it for the sake of tidiness.
     */
    if ArchiveRecoveryRequested {
        DisownLatch(&raw mut (*XLogRecoveryCtl).recoveryWakeupLatch);
    }
}

/* the XLOGDIR pasted into the formats `XLOGDIR "/RECOVERYXLOG"` above */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/*
 * Perform WAL recovery.
 *
 * If the system was shut down cleanly, this is never called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PerformWalRecovery() {
    pg_func!(PerformWalRecovery);
    let mut record: *mut XLogRecord;
    let mut reachedRecoveryTarget: bool = false;
    let mut replayTLI: TimeLineID;

    /*
     * Initialize shared variables for tracking progress of WAL replay, as if
     * we had just replayed the record before the REDO location (or the
     * checkpoint record itself, if it's a shutdown checkpoint).
     */
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    if RedoStartLSN < CheckPointLoc {
        (*XLogRecoveryCtl).lastReplayedReadRecPtr = InvalidXLogRecPtr as XLogRecPtr;
        (*XLogRecoveryCtl).lastReplayedEndRecPtr = RedoStartLSN;
        (*XLogRecoveryCtl).lastReplayedTLI = RedoStartTLI;
    } else {
        (*XLogRecoveryCtl).lastReplayedReadRecPtr = (*xlogreader).ReadRecPtr;
        (*XLogRecoveryCtl).lastReplayedEndRecPtr = (*xlogreader).EndRecPtr;
        (*XLogRecoveryCtl).lastReplayedTLI = CheckPointTLI;
    }
    (*XLogRecoveryCtl).replayEndRecPtr = (*XLogRecoveryCtl).lastReplayedEndRecPtr;
    (*XLogRecoveryCtl).replayEndTLI = (*XLogRecoveryCtl).lastReplayedTLI;
    (*XLogRecoveryCtl).recoveryLastXTime = 0;
    (*XLogRecoveryCtl).currentChunkStartTime = 0;
    (*XLogRecoveryCtl).recoveryPauseState = RECOVERY_NOT_PAUSED;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    /* Also ensure XLogReceiptTime has a sane value */
    XLogReceiptTime = GetCurrentTimestamp();

    /*
     * Let postmaster know we've started redo now, so that it can launch the
     * archiver if necessary.
     */
    if IsUnderPostmaster {
        SendPostmasterSignal(PMSIGNAL_RECOVERY_STARTED);
    }

    /*
     * Allow read-only connections immediately if we're consistent already.
     */
    CheckRecoveryConsistency();

    /*
     * Find the first record that logically follows the checkpoint --- it
     * might physically precede it, though.
     */
    if RedoStartLSN < CheckPointLoc {
        /* back up to find the record */
        replayTLI = RedoStartTLI;
        XLogPrefetcherBeginRead(xlogprefetcher, RedoStartLSN);
        record = ReadRecord(xlogprefetcher, PANIC, false, replayTLI);

        /*
         * If a checkpoint record's redo pointer points back to an earlier
         * LSN, the record at that LSN should be an XLOG_CHECKPOINT_REDO
         * record.
         */
        /* (the uint8 fields are promoted to int) */
        if (*record).xl_rmid as c_int != RM_XLOG_ID as c_int
            || ((*record).xl_info as c_int & !XLR_INFO_MASK) != XLOG_CHECKPOINT_REDO
        {
            ereport!(
                FATAL,
                errmsg!(
                    "unexpected record type found at redo point %X/%08X",
                    /* LSN_FORMAT_ARGS(xlogreader->ReadRecPtr) */
                    ((*xlogreader).ReadRecPtr >> 32) as uint32,
                    (*xlogreader).ReadRecPtr as uint32
                )
            );
        }
    } else {
        /* just have to read next record after CheckPoint */
        Assert!((*xlogreader).ReadRecPtr == CheckPointLoc);
        replayTLI = CheckPointTLI;
        record = ReadRecord(xlogprefetcher, LOG, false, replayTLI);
    }

    if !record.is_null() {
        let xtime: TimestampTz;
        let mut ru0 = MaybeUninit::<PGRUsage>::uninit();

        pg_rusage_init(ru0.as_mut_ptr());

        InRedo = true;

        RmgrStartup();

        ereport!(
            LOG,
            errmsg!(
                "redo starts at %X/%08X",
                /* LSN_FORMAT_ARGS(xlogreader->ReadRecPtr) */
                ((*xlogreader).ReadRecPtr >> 32) as uint32,
                (*xlogreader).ReadRecPtr as uint32
            )
        );

        /* Prepare to report progress of the redo phase. */
        if !StandbyMode {
            begin_startup_progress_phase();
        }

        /*
         * main redo apply loop
         */
        loop {
            if !StandbyMode {
                ereport_startup_progress!(
                    "redo in progress, elapsed time: %ld.%02d s, current LSN: %X/%08X",
                    /* LSN_FORMAT_ARGS(xlogreader->ReadRecPtr) */
                    ((*xlogreader).ReadRecPtr >> 32) as uint32,
                    (*xlogreader).ReadRecPtr as uint32
                );
            }

            #[cfg(WAL_DEBUG)]
            if XLOG_DEBUG {
                let mut buf = MaybeUninit::<StringInfoData>::uninit();

                initStringInfo(buf.as_mut_ptr());
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    "REDO @ %X/%08X; LSN %X/%08X: ",
                    /* LSN_FORMAT_ARGS(xlogreader->ReadRecPtr) */
                    ((*xlogreader).ReadRecPtr >> 32) as uint32,
                    (*xlogreader).ReadRecPtr as uint32,
                    /* LSN_FORMAT_ARGS(xlogreader->EndRecPtr) */
                    ((*xlogreader).EndRecPtr >> 32) as uint32,
                    (*xlogreader).EndRecPtr as uint32
                );
                xlog_outrec(buf.as_mut_ptr(), xlogreader);
                appendStringInfoString(buf.as_mut_ptr(), c" - ".as_ptr());
                xlog_outdesc(buf.as_mut_ptr(), xlogreader);
                elog!(LOG, "%s", (*buf.as_ptr()).data);
                pfree((*buf.as_ptr()).data.cast::<c_void>());
            }

            /* Handle interrupt signals of startup process */
            ProcessStartupProcInterrupts();

            /*
             * Pause WAL replay, if requested by a hot-standby session via
             * SetRecoveryPause().
             *
             * Note that we intentionally don't take the info_lck spinlock
             * here.  We might therefore read a slightly stale value of the
             * recoveryPause flag, but it can't be very stale (no worse than
             * the last spinlock we did acquire).  Since a pause request is a
             * pretty asynchronous thing anyway, possibly responding to it one
             * WAL record later than we otherwise would is a minor issue, so
             * it doesn't seem worth adding another spinlock cycle to prevent
             * that.
             */
            /* ((volatile XLogRecoveryCtlData *) XLogRecoveryCtl)->recoveryPauseState */
            if read_volatile(&raw const (*XLogRecoveryCtl).recoveryPauseState)
                != RECOVERY_NOT_PAUSED
            {
                recoveryPausesHere(false);
            }

            /*
             * Have we reached our recovery target?
             */
            if recoveryStopsBefore(xlogreader) {
                reachedRecoveryTarget = true;
                break;
            }

            /*
             * If we've been asked to lag the primary, wait on latch until
             * enough time has passed.
             */
            if recoveryApplyDelay(xlogreader) {
                /*
                 * We test for paused recovery again here. If user sets
                 * delayed apply, it may be because they expect to pause
                 * recovery in case of problems, so we must test again here
                 * otherwise pausing during the delay-wait wouldn't work.
                 */
                /* ((volatile XLogRecoveryCtlData *) XLogRecoveryCtl)->recoveryPauseState */
                if read_volatile(&raw const (*XLogRecoveryCtl).recoveryPauseState)
                    != RECOVERY_NOT_PAUSED
                {
                    recoveryPausesHere(false);
                }
            }

            /*
             * Apply the record
             */
            ApplyWalRecord(xlogreader, record, &raw mut replayTLI);

            /*
             * Wake up processes waiting for standby replay, write, or flush
             * LSN to reach current replay position.  Replay implies that the
             * WAL was already written and flushed to disk, so write and flush
             * waiters can be woken at the replay position too.
             */
            WaitLSNWakeup(
                WAIT_LSN_TYPE_STANDBY_REPLAY,
                (*XLogRecoveryCtl).lastReplayedEndRecPtr,
            );
            WaitLSNWakeup(
                WAIT_LSN_TYPE_STANDBY_WRITE,
                (*XLogRecoveryCtl).lastReplayedEndRecPtr,
            );
            WaitLSNWakeup(
                WAIT_LSN_TYPE_STANDBY_FLUSH,
                (*XLogRecoveryCtl).lastReplayedEndRecPtr,
            );

            /* Exit loop if we reached inclusive recovery target */
            if recoveryStopsAfter(xlogreader) {
                reachedRecoveryTarget = true;
                break;
            }

            /* Else, try to fetch the next WAL record */
            record = ReadRecord(xlogprefetcher, LOG, false, replayTLI);
            if record.is_null() {
                break;
            }
        }

        /*
         * end of main redo apply loop
         */

        if reachedRecoveryTarget {
            if !reachedConsistency {
                ereport!(
                    FATAL,
                    errmsg!("requested recovery stop point is before consistent recovery point")
                );
            }

            /*
             * This is the last point where we can restart recovery with a new
             * recovery target, if we shutdown and begin again. After this,
             * Resource Managers may choose to do permanent corrective actions
             * at end of recovery.
             */
            /* (the switch is on the int recoveryTargetAction; the labels are enumerators) */
            match recoveryTargetAction as RecoveryTargetAction {
                RECOVERY_TARGET_ACTION_SHUTDOWN => {
                    /*
                     * exit with special return code to request shutdown of
                     * postmaster.  Log messages issued from postmaster.
                     */
                    proc_exit(3);
                    /* proc_exit() does not return */
                }

                RECOVERY_TARGET_ACTION_PAUSE => {
                    SetRecoveryPause(true);
                    recoveryPausesHere(true);

                    /* drop into promote */
                    /* (the promote case does nothing but break) */
                }

                RECOVERY_TARGET_ACTION_PROMOTE => {}

                _ => {}
            }
        }

        RmgrCleanup();

        ereport!(
            LOG,
            errmsg!(
                "redo done at %X/%08X system usage: %s",
                /* LSN_FORMAT_ARGS(xlogreader->ReadRecPtr) */
                ((*xlogreader).ReadRecPtr >> 32) as uint32,
                (*xlogreader).ReadRecPtr as uint32,
                pg_rusage_show(ru0.as_ptr())
            )
        );
        xtime = GetLatestXTime();
        if xtime != 0 {
            ereport!(
                LOG,
                errmsg!(
                    "last completed transaction was at log time %s",
                    timestamptz_to_str(xtime)
                )
            );
        }

        InRedo = false;
    } else {
        /* there are no WAL records following the checkpoint */
        ereport!(LOG, errmsg!("redo is not required"));
    }

    /*
     * This check is intentionally after the above log messages that indicate
     * how far recovery went.
     */
    if ArchiveRecoveryRequested && recoveryTarget != RECOVERY_TARGET_UNSET && !reachedRecoveryTarget
    {
        ereport!(
            FATAL,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("recovery ended before configured recovery target was reached")
        );
    }
}

/*
 * Subroutine of PerformWalRecovery, to apply one WAL record.
 */
unsafe fn ApplyWalRecord(
    xlogreader_: *mut XLogReaderState,
    record: *mut XLogRecord,
    replayTLI: *mut TimeLineID,
) {
    let mut errcallback = MaybeUninit::<ErrorContextCallback>::uninit();
    let mut switchedTLI: bool = false;

    /* Setup error traceback support for ereport() */
    (*errcallback.as_mut_ptr()).callback = Some(rm_redo_error_callback);
    (*errcallback.as_mut_ptr()).arg = xlogreader_.cast::<c_void>();
    (*errcallback.as_mut_ptr()).previous = error_context_stack;
    error_context_stack = errcallback.as_mut_ptr();

    /*
     * TransamVariables->nextXid must be beyond record's xid.
     */
    AdvanceNextFullTransactionIdPastXid((*record).xl_xid);

    /*
     * Before replaying this record, check if this record causes the current
     * timeline to change. The record is already considered to be part of the
     * new timeline, so we update replayTLI before replaying it. That's
     * important so that replayEndTLI, which is recorded as the minimum
     * recovery point's TLI if recovery stops after this record, is set
     * correctly.
     */
    /* (the uint8 xl_rmid is promoted to int) */
    if (*record).xl_rmid as c_int == RM_XLOG_ID as c_int {
        let mut newReplayTLI: TimeLineID = *replayTLI;
        let mut prevReplayTLI: TimeLineID = *replayTLI;
        /* (the int of the & is converted to the uint8) */
        let info: uint8 = ((*record).xl_info as c_int & !XLR_INFO_MASK) as uint8;

        if info as c_int == XLOG_CHECKPOINT_SHUTDOWN {
            /* uninitialized in the C; memcpy() fills it */
            let mut checkPoint = MaybeUninit::<CheckPoint>::uninit();

            memcpy(
                checkPoint.as_mut_ptr().cast::<c_void>(),
                XLogRecGetData(xlogreader_).cast::<c_void>(),
                size_of::<CheckPoint>(),
            );
            newReplayTLI = (*checkPoint.as_ptr()).ThisTimeLineID;
            prevReplayTLI = (*checkPoint.as_ptr()).PrevTimeLineID;
        } else if info as c_int == XLOG_END_OF_RECOVERY {
            /* uninitialized in the C; memcpy() fills it */
            let mut xlrec = MaybeUninit::<xl_end_of_recovery>::uninit();

            memcpy(
                xlrec.as_mut_ptr().cast::<c_void>(),
                XLogRecGetData(xlogreader_).cast::<c_void>(),
                size_of::<xl_end_of_recovery>(),
            );
            newReplayTLI = (*xlrec.as_ptr()).ThisTimeLineID;
            prevReplayTLI = (*xlrec.as_ptr()).PrevTimeLineID;
        }

        if newReplayTLI != *replayTLI {
            /* Check that it's OK to switch to this TLI */
            checkTimeLineSwitch(
                (*xlogreader_).EndRecPtr,
                newReplayTLI,
                prevReplayTLI,
                *replayTLI,
            );

            /* Following WAL records should be run with new TLI */
            *replayTLI = newReplayTLI;
            switchedTLI = true;
        }
    }

    /*
     * Update shared replayEndRecPtr before replaying this record, so that
     * XLogFlush will update minRecoveryPoint correctly.
     */
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    (*XLogRecoveryCtl).replayEndRecPtr = (*xlogreader_).EndRecPtr;
    (*XLogRecoveryCtl).replayEndTLI = *replayTLI;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    /*
     * If we are attempting to enter Hot Standby mode, process XIDs we see
     */
    if standbyState >= STANDBY_INITIALIZED && TransactionIdIsValid((*record).xl_xid) {
        RecordKnownAssignedTransactionIds((*record).xl_xid);
    }

    /*
     * Some XLOG record types that are related to recovery are processed
     * directly here, rather than in xlog_redo()
     */
    if (*record).xl_rmid as c_int == RM_XLOG_ID as c_int {
        xlogrecovery_redo(xlogreader_, *replayTLI);
    }

    /* Now apply the WAL record itself */
    GetRmgr((*record).xl_rmid).rm_redo.unwrap_unchecked()(xlogreader_);

    /*
     * After redo, check whether the backup pages associated with the WAL
     * record are consistent with the existing pages. This check is done only
     * if consistency check is enabled for this record.
     */
    /* (the uint8 xl_info is promoted to int) */
    if ((*record).xl_info as c_int & XLR_CHECK_CONSISTENCY) != 0 {
        verifyBackupPageConsistency(xlogreader_);
    }

    /* Pop the error context stack */
    error_context_stack = (*errcallback.as_ptr()).previous;

    /*
     * Update lastReplayedEndRecPtr after this record has been successfully
     * replayed.
     */
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    (*XLogRecoveryCtl).lastReplayedReadRecPtr = (*xlogreader_).ReadRecPtr;
    (*XLogRecoveryCtl).lastReplayedEndRecPtr = (*xlogreader_).EndRecPtr;
    (*XLogRecoveryCtl).lastReplayedTLI = *replayTLI;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    /* ------
     * Wakeup walsenders:
     *
     * On the standby, the WAL is flushed first (which will only wake up
     * physical walsenders) and then applied, which will only wake up logical
     * walsenders.
     *
     * Indeed, logical walsenders on standby can't decode and send data until
     * it's been applied.
     *
     * Physical walsenders don't need to be woken up during replay unless
     * cascading replication is allowed and time line change occurred (so that
     * they can notice that they are on a new time line).
     *
     * That's why the wake up conditions are for:
     *
     *  - physical walsenders in case of new time line and cascade
     *    replication is allowed
     *  - logical walsenders in case cascade replication is allowed (could not
     *    be created otherwise)
     * ------
     */
    if AllowCascadeReplication() {
        WalSndWakeup(switchedTLI, true);
    }

    /*
     * If rm_redo called XLogRequestWalReceiverReply, then we wake up the
     * receiver so that it notices the updated lastReplayedEndRecPtr and sends
     * a reply to the primary.
     */
    if doRequestWalReceiverReply {
        doRequestWalReceiverReply = false;
        WalRcvRequestApplyReply();
    }

    /* Allow read-only connections if we're consistent now */
    CheckRecoveryConsistency();

    /* Is this a timeline switch? */
    if switchedTLI {
        /*
         * Before we continue on the new timeline, clean up any (possibly
         * bogus) future WAL segments on the old timeline.
         */
        RemoveNonParentXlogFiles((*xlogreader_).EndRecPtr, *replayTLI);

        /* Reset the prefetcher. */
        XLogPrefetchReconfigure();
    }
}

/*
 * Some XLOG RM record types that are directly related to WAL recovery are
 * handled here rather than in the xlog_redo()
 */
unsafe fn xlogrecovery_redo(record: *mut XLogReaderState, _replayTLI: TimeLineID) {
    pg_func!(xlogrecovery_redo);
    /* (the int of the & is converted to the uint8) */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    let lsn: XLogRecPtr = (*record).EndRecPtr;

    Assert!(XLogRecGetRmid(record) as c_int == RM_XLOG_ID as c_int);

    if info as c_int == XLOG_OVERWRITE_CONTRECORD {
        /* Verify the payload of a XLOG_OVERWRITE_CONTRECORD record. */
        /* uninitialized in the C; memcpy() fills it */
        let mut xlrec = MaybeUninit::<xl_overwrite_contrecord>::uninit();

        memcpy(
            xlrec.as_mut_ptr().cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of::<xl_overwrite_contrecord>(),
        );
        if (*xlrec.as_ptr()).overwritten_lsn != (*record).overwrittenRecPtr {
            elog!(
                FATAL,
                "mismatching overwritten LSN %X/%08X -> %X/%08X",
                /* LSN_FORMAT_ARGS(xlrec.overwritten_lsn) */
                ((*xlrec.as_ptr()).overwritten_lsn >> 32) as uint32,
                (*xlrec.as_ptr()).overwritten_lsn as uint32,
                /* LSN_FORMAT_ARGS(record->overwrittenRecPtr) */
                ((*record).overwrittenRecPtr >> 32) as uint32,
                (*record).overwrittenRecPtr as uint32
            );
        }

        /* We have safely skipped the aborted record */
        abortedRecPtr = InvalidXLogRecPtr as XLogRecPtr;
        missingContrecPtr = InvalidXLogRecPtr as XLogRecPtr;

        ereport!(
            LOG,
            errmsg!(
                "successfully skipped missing contrecord at %X/%08X, overwritten at %s",
                /* LSN_FORMAT_ARGS(xlrec.overwritten_lsn) */
                ((*xlrec.as_ptr()).overwritten_lsn >> 32) as uint32,
                (*xlrec.as_ptr()).overwritten_lsn as uint32,
                timestamptz_to_str((*xlrec.as_ptr()).overwrite_time)
            )
        );

        /* Verifying the record should only happen once */
        (*record).overwrittenRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    } else if info as c_int == XLOG_BACKUP_END {
        /* uninitialized in the C; memcpy() fills it */
        let mut startpoint: XLogRecPtr = 0;

        memcpy(
            (&raw mut startpoint).cast::<c_void>(),
            XLogRecGetData(record).cast::<c_void>(),
            size_of_val(&startpoint),
        );

        if backupStartPoint == startpoint {
            /*
             * We have reached the end of base backup, the point where
             * pg_backup_stop() was done.  The data on disk is now consistent
             * (assuming we have also reached minRecoveryPoint).  Set
             * backupEndPoint to the current LSN, so that the next call to
             * CheckRecoveryConsistency() will notice it and do the
             * end-of-backup processing.
             */
            elog!(DEBUG1, "end of backup record reached");

            backupEndPoint = lsn;
        } else {
            elog!(
                DEBUG1,
                "saw end-of-backup record for backup starting at %X/%08X, waiting for %X/%08X",
                /* LSN_FORMAT_ARGS(startpoint) */
                (startpoint >> 32) as uint32,
                startpoint as uint32,
                /* LSN_FORMAT_ARGS(backupStartPoint) */
                (backupStartPoint >> 32) as uint32,
                backupStartPoint as uint32
            );
        }
    }
}

/*
 * Verify that, in non-test mode, ./pg_tblspc doesn't contain any real
 * directories.
 *
 * Replay of database creation XLOG records for databases that were later
 * dropped can create fake directories in pg_tblspc.  By the time consistency
 * is reached these directories should have been removed; here we verify
 * that this did indeed happen.  This is to be called at the point where
 * consistent state is reached.
 *
 * allow_in_place_tablespaces turns the PANIC into a WARNING, which is
 * useful for testing purposes, and also allows for an escape hatch in case
 * things go south.
 */
unsafe fn CheckTablespaceDirectory() {
    pg_func!(CheckTablespaceDirectory);
    let dir: *mut DIR;
    let mut de: *mut dirent;

    dir = AllocateDir(PG_TBLSPC_DIR.as_ptr());
    loop {
        de = ReadDir(dir, PG_TBLSPC_DIR.as_ptr());
        if de.is_null() {
            break;
        }
        /* char path[MAXPGPATH + sizeof(PG_TBLSPC_DIR)]; uninitialized in the C; snprintf() fills it */
        let mut path: [c_char; MAXPGPATH as usize + PG_TBLSPC_DIR.count_bytes() + 1] =
            [0; MAXPGPATH as usize + PG_TBLSPC_DIR.count_bytes() + 1];

        /* Skip entries of non-oid names */
        if strspn((*de).d_name.as_ptr(), c"0123456789".as_ptr()) != strlen((*de).d_name.as_ptr()) {
            continue;
        }

        snprintf!(
            path.as_mut_ptr(),
            size_of_val(&path),
            "%s/%s",
            PG_TBLSPC_DIR.as_ptr(),
            (*de).d_name.as_ptr()
        );

        if get_dirent_type(path.as_ptr(), de, false, ERROR) != PGFILETYPE_LNK {
            ereport!(
                if allow_in_place_tablespaces {
                    WARNING
                } else {
                    PANIC
                },
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "unexpected directory entry \"%s\" found in %s",
                    (*de).d_name.as_ptr(),
                    PG_TBLSPC_DIR.as_ptr()
                ),
                errdetail!(
                    "All directory entries in %s/ should be symbolic links.",
                    PG_TBLSPC_DIR.as_ptr()
                ),
                errhint!(
                    "Remove those directories, or set \"allow_in_place_tablespaces\" to ON transiently to let recovery complete."
                )
            );
        }
    }
    FreeDir(dir);
}

/*
 * Checks if recovery has reached a consistent state. When consistency is
 * reached and we have a valid starting standby snapshot, tell postmaster
 * that it can start accepting read-only connections.
 */
unsafe fn CheckRecoveryConsistency() {
    pg_func!(CheckRecoveryConsistency);
    let lastReplayedEndRecPtr: XLogRecPtr;
    let lastReplayedTLI: TimeLineID;

    /*
     * During crash recovery, we don't reach a consistent state until we've
     * replayed all the WAL.
     */
    if !XLogRecPtrIsValid(minRecoveryPoint) {
        return;
    }

    Assert!(InArchiveRecovery);

    /*
     * assume that we are called in the startup process, and hence don't need
     * a lock to read lastReplayedEndRecPtr
     */
    lastReplayedEndRecPtr = (*XLogRecoveryCtl).lastReplayedEndRecPtr;
    lastReplayedTLI = (*XLogRecoveryCtl).lastReplayedTLI;

    /*
     * Have we reached the point where our base backup was completed?
     */
    if XLogRecPtrIsValid(backupEndPoint) && backupEndPoint <= lastReplayedEndRecPtr {
        let saveBackupStartPoint: XLogRecPtr = backupStartPoint;
        let saveBackupEndPoint: XLogRecPtr = backupEndPoint;

        elog!(DEBUG1, "end of backup reached");

        /*
         * We have reached the end of base backup, as indicated by pg_control.
         * Update the control file accordingly.
         */
        ReachedEndOfBackup(lastReplayedEndRecPtr, lastReplayedTLI);
        backupStartPoint = InvalidXLogRecPtr as XLogRecPtr;
        backupEndPoint = InvalidXLogRecPtr as XLogRecPtr;
        backupEndRequired = false;

        ereport!(
            LOG,
            errmsg!(
                "completed backup recovery with redo LSN %X/%08X and end LSN %X/%08X",
                /* LSN_FORMAT_ARGS(saveBackupStartPoint) */
                (saveBackupStartPoint >> 32) as uint32,
                saveBackupStartPoint as uint32,
                /* LSN_FORMAT_ARGS(saveBackupEndPoint) */
                (saveBackupEndPoint >> 32) as uint32,
                saveBackupEndPoint as uint32
            )
        );
    }

    /*
     * Have we passed our safe starting point? Note that minRecoveryPoint is
     * known to be incorrectly set if recovering from a backup, until the
     * XLOG_BACKUP_END arrives to advise us of the correct minRecoveryPoint.
     * All we know prior to that is that we're not consistent yet.
     */
    if !reachedConsistency && !backupEndRequired && minRecoveryPoint <= lastReplayedEndRecPtr {
        /*
         * Check to see if the XLOG sequence contained any unresolved
         * references to uninitialized pages.
         */
        XLogCheckInvalidPages();

        /*
         * Check that pg_tblspc doesn't contain any real directories. Replay
         * of Database/CREATE_* records may have created fictitious tablespace
         * directories that should have been removed by the time consistency
         * was reached.
         */
        CheckTablespaceDirectory();

        reachedConsistency = true;
        SendPostmasterSignal(PMSIGNAL_RECOVERY_CONSISTENT);
        ereport!(
            LOG,
            errmsg!(
                "consistent recovery state reached at %X/%08X",
                /* LSN_FORMAT_ARGS(lastReplayedEndRecPtr) */
                (lastReplayedEndRecPtr >> 32) as uint32,
                lastReplayedEndRecPtr as uint32
            )
        );
    }

    /*
     * Have we got a valid starting snapshot that will allow queries to be
     * run? If so, we can tell postmaster that the database is consistent now,
     * enabling connections.
     */
    if standbyState == STANDBY_SNAPSHOT_READY
        && !LocalHotStandbyActive
        && reachedConsistency
        && IsUnderPostmaster
    {
        SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
        (*XLogRecoveryCtl).SharedHotStandbyActive = true;
        SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

        LocalHotStandbyActive = true;

        SendPostmasterSignal(PMSIGNAL_BEGIN_HOT_STANDBY);
    }
}

/*
 * Error context callback for errors occurring during rm_redo().
 */
unsafe extern "C" fn rm_redo_error_callback(arg: *mut c_void) {
    let record: *mut XLogReaderState = arg.cast::<XLogReaderState>();
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(buf.as_mut_ptr());
    xlog_outdesc(buf.as_mut_ptr(), record);
    xlog_block_info(buf.as_mut_ptr(), record);

    /* translator: %s is a WAL record description */
    errcontext!(
        "WAL redo at %X/%08X for %s",
        /* LSN_FORMAT_ARGS(record->ReadRecPtr) */
        ((*record).ReadRecPtr >> 32) as uint32,
        (*record).ReadRecPtr as uint32,
        (*buf.as_ptr()).data
    );

    pfree((*buf.as_ptr()).data.cast::<c_void>());
}

/*
 * Returns a string describing an XLogRecord, consisting of its identity
 * optionally followed by a colon, a space, and a further description.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xlog_outdesc(buf: StringInfo, record: *mut XLogReaderState) {
    let rmgr: RmgrData = GetRmgr(XLogRecGetRmid(record));
    let info: uint8 = XLogRecGetInfo(record);
    let id: *const c_char;

    appendStringInfoString(buf, rmgr.rm_name);
    appendStringInfoChar(buf, b'/' as c_char);

    id = rmgr.rm_identify.unwrap_unchecked()(info);
    if id.is_null() {
        /* (the uint8 info is promoted to int; %X reads it as unsigned) */
        appendStringInfo!(
            buf,
            "UNKNOWN (%X): ",
            (info as c_int & !XLR_INFO_MASK) as c_uint
        );
    } else {
        appendStringInfo!(buf, "%s: ", id);
    }

    rmgr.rm_desc.unwrap_unchecked()(buf, record);
}

#[cfg(WAL_DEBUG)]
unsafe fn xlog_outrec(buf: StringInfo, record: *mut XLogReaderState) {
    appendStringInfo!(
        buf,
        "prev %X/%08X; xid %u",
        /* LSN_FORMAT_ARGS(XLogRecGetPrev(record)) */
        (XLogRecGetPrev(record) >> 32) as uint32,
        XLogRecGetPrev(record) as uint32,
        XLogRecGetXid(record)
    );

    appendStringInfo!(buf, "; len %u", XLogRecGetDataLen(record));

    xlog_block_info(buf, record);
}

/*
 * Returns a string giving information about all the blocks in an
 * XLogRecord.
 */
unsafe fn xlog_block_info(buf: StringInfo, record: *mut XLogReaderState) {
    let mut block_id: c_int;

    /* decode block references */
    block_id = 0;
    while block_id <= XLogRecMaxBlockId(record) {
        /* uninitialized in the C; XLogRecGetBlockTagExtended() fills them */
        let mut rlocator = MaybeUninit::<RelFileLocator>::uninit();
        let mut forknum: ForkNumber = 0;
        let mut blk: BlockNumber = 0;

        /* (the int block_id is converted to the uint8 parameter) */
        if !XLogRecGetBlockTagExtended(
            record,
            block_id as uint8,
            rlocator.as_mut_ptr(),
            &raw mut forknum,
            &raw mut blk,
            null_mut(),
        ) {
            block_id += 1;
            continue;
        }

        if forknum != MAIN_FORKNUM {
            /* (the ForkNumber, an int, is read as unsigned by %u) */
            appendStringInfo!(
                buf,
                "; blkref #%d: rel %u/%u/%u, fork %u, blk %u",
                block_id,
                (*rlocator.as_ptr()).spcOid,
                (*rlocator.as_ptr()).dbOid,
                (*rlocator.as_ptr()).relNumber,
                forknum as c_uint,
                blk
            );
        } else {
            appendStringInfo!(
                buf,
                "; blkref #%d: rel %u/%u/%u, blk %u",
                block_id,
                (*rlocator.as_ptr()).spcOid,
                (*rlocator.as_ptr()).dbOid,
                (*rlocator.as_ptr()).relNumber,
                blk
            );
        }
        if XLogRecHasBlockImage(record, block_id) {
            appendStringInfoString(buf, c" FPW".as_ptr());
        }
        block_id += 1;
    }
}

/*
 * Check that it's OK to switch to new timeline during recovery.
 *
 * 'lsn' is the address of the shutdown checkpoint record we're about to
 * replay. (Currently, timeline can only change at a shutdown checkpoint).
 */
unsafe fn checkTimeLineSwitch(
    lsn: XLogRecPtr,
    newTLI: TimeLineID,
    prevTLI: TimeLineID,
    replayTLI: TimeLineID,
) {
    pg_func!(checkTimeLineSwitch);
    /* Check that the record agrees on what the current (old) timeline is */
    if prevTLI != replayTLI {
        ereport!(
            PANIC,
            errmsg!(
                "unexpected previous timeline ID %u (current timeline ID %u) in checkpoint record",
                prevTLI,
                replayTLI
            )
        );
    }

    /*
     * The new timeline better be in the list of timelines we expect to see,
     * according to the timeline history. It should also not decrease.
     */
    if newTLI < replayTLI || !tliInHistory(newTLI, expectedTLEs) {
        ereport!(
            PANIC,
            errmsg!(
                "unexpected timeline ID %u (after %u) in checkpoint record",
                newTLI,
                replayTLI
            )
        );
    }

    /*
     * If we have not yet reached min recovery point, and we're about to
     * switch to a timeline greater than the timeline of the min recovery
     * point: trouble. After switching to the new timeline, we could not
     * possibly visit the min recovery point on the correct timeline anymore.
     * This can happen if there is a newer timeline in the archive that
     * branched before the timeline the min recovery point is on, and you
     * attempt to do PITR to the new timeline.
     */
    if XLogRecPtrIsValid(minRecoveryPoint) && lsn < minRecoveryPoint && newTLI > minRecoveryPointTLI
    {
        ereport!(
            PANIC,
            errmsg!(
                "unexpected timeline ID %u in checkpoint record, before reaching minimum recovery point %X/%08X on timeline %u",
                newTLI,
                /* LSN_FORMAT_ARGS(minRecoveryPoint) */
                (minRecoveryPoint >> 32) as uint32,
                minRecoveryPoint as uint32,
                minRecoveryPointTLI
            )
        );
    }

    /* Looks good */
}

/*
 * Extract timestamp from WAL record.
 *
 * If the record contains a timestamp, returns true, and saves the timestamp
 * in *recordXtime. If the record type has no timestamp, returns false.
 * Currently, only transaction commit/abort records and restore points contain
 * timestamps.
 */
unsafe fn getRecordTimestamp(record: *mut XLogReaderState, recordXtime: *mut TimestampTz) -> bool {
    /* (each int result is converted to the uint8 local) */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    let xact_info: uint8 = (info as c_int & XLOG_XACT_OPMASK) as uint8;
    let rmid: uint8 = XLogRecGetRmid(record);

    if rmid as c_int == RM_XLOG_ID as c_int && info as c_int == XLOG_RESTORE_POINT {
        *recordXtime = (*XLogRecGetData(record).cast::<xl_restore_point>()).rp_time;
        return true;
    }
    if rmid as c_int == RM_XACT_ID as c_int
        && (xact_info as c_int == XLOG_XACT_COMMIT
            || xact_info as c_int == XLOG_XACT_COMMIT_PREPARED)
    {
        *recordXtime = (*XLogRecGetData(record).cast::<xl_xact_commit>()).xact_time;
        return true;
    }
    if rmid as c_int == RM_XACT_ID as c_int
        && (xact_info as c_int == XLOG_XACT_ABORT || xact_info as c_int == XLOG_XACT_ABORT_PREPARED)
    {
        *recordXtime = (*XLogRecGetData(record).cast::<xl_xact_abort>()).xact_time;
        return true;
    }
    false
}

/*
 * Checks whether the current buffer page and backup page stored in the
 * WAL record are consistent or not. Before comparing the two pages, a
 * masking can be applied to the pages to ignore certain areas like hint bits,
 * unused space between pd_lower and pd_upper among other things. This
 * function should be called once WAL replay has been completed for a
 * given record.
 */
unsafe fn verifyBackupPageConsistency(record: *mut XLogReaderState) {
    pg_func!(verifyBackupPageConsistency);
    let rmgr: RmgrData = GetRmgr(XLogRecGetRmid(record));
    /* uninitialized in the C; XLogRecGetBlockTagExtended() fills them */
    let mut rlocator = MaybeUninit::<RelFileLocator>::uninit();
    let mut forknum: ForkNumber = 0;
    let mut blkno: BlockNumber = 0;
    let mut block_id: c_int;

    /* Records with no backup blocks have no need for consistency checks. */
    if !XLogRecHasAnyBlockRefs(record) {
        return;
    }

    Assert!((XLogRecGetInfo(record) as c_int & XLR_CHECK_CONSISTENCY) != 0);

    block_id = 0;
    while block_id <= XLogRecMaxBlockId(record) {
        let buf: Buffer;
        let page: Page;

        /* (the int block_id is converted to the uint8 parameter) */
        if !XLogRecGetBlockTagExtended(
            record,
            block_id as uint8,
            rlocator.as_mut_ptr(),
            &raw mut forknum,
            &raw mut blkno,
            null_mut(),
        ) {
            /*
             * WAL record doesn't contain a block reference with the given id.
             * Do nothing.
             */
            block_id += 1;
            continue;
        }

        /*
         * Blocks registered with REGBUF_NO_CHANGE may have no image, see
         * XLogRecordAssemble().  Nothing to compare for these.
         */
        if !XLogRecHasBlockImage(record, block_id) {
            block_id += 1;
            continue;
        }

        if XLogRecBlockImageApply(record, block_id) {
            /*
             * WAL record has already applied the page, so bypass the
             * consistency check as that would result in comparing the full
             * page stored in the record with itself.
             */
            block_id += 1;
            continue;
        }

        /*
         * Read the contents from the current buffer and store it in a
         * temporary page.
         */
        buf = XLogReadBufferExtended(
            *rlocator.as_ptr(),
            forknum,
            blkno,
            RBM_NORMAL_NO_LOG,
            InvalidBuffer,
        );
        if !BufferIsValid(buf) {
            block_id += 1;
            continue;
        }

        LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);
        page = BufferGetPage(buf);

        /*
         * Take a copy of the local page where WAL has been applied to have a
         * comparison base before masking it...
         */
        /* (the int BLCKSZ is converted to the size_t parameter) */
        memcpy(
            replay_image_masked.cast::<c_void>(),
            page.cast::<c_void>(),
            BLCKSZ as usize,
        );

        /* No need for this page anymore now that a copy is in. */
        UnlockReleaseBuffer(buf);

        /*
         * If the block LSN is already ahead of this WAL record, we can't
         * expect contents to match.  This can happen if recovery is
         * restarted.
         */
        if PageGetLSN(replay_image_masked.cast::<PageData>()) > (*record).EndRecPtr {
            block_id += 1;
            continue;
        }

        /*
         * Read the contents from the backup copy, stored in WAL record and
         * store it in a temporary page. There is no need to allocate a new
         * page here, a local buffer is fine to hold its contents and a mask
         * can be directly applied on it.
         */
        /* (the int block_id is converted to the uint8 parameter) */
        if !RestoreBlockImage(record, block_id as uint8, primary_image_masked) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INTERNAL_ERROR),
                errmsg_internal!("%s", (*record).errormsg_buf)
            );
        }

        /*
         * If masking function is defined, mask both the primary and replay
         * images
         */
        if rmgr.rm_mask.is_some() {
            rmgr.rm_mask.unwrap_unchecked()(replay_image_masked, blkno);
            rmgr.rm_mask.unwrap_unchecked()(primary_image_masked, blkno);
        }

        /* Time to compare the primary and replay images. */
        /* (the int BLCKSZ is converted to the size_t parameter) */
        if memcmp(
            replay_image_masked.cast::<c_void>(),
            primary_image_masked.cast::<c_void>(),
            BLCKSZ as usize,
        ) != 0
        {
            /* (the ForkNumber, an int, is read as unsigned by %u) */
            elog!(
                FATAL,
                "inconsistent page found, rel %u/%u/%u, forknum %u, blkno %u",
                (*rlocator.as_ptr()).spcOid,
                (*rlocator.as_ptr()).dbOid,
                (*rlocator.as_ptr()).relNumber,
                forknum as c_uint,
                blkno
            );
        }
        block_id += 1;
    }
}

/*
 * For point-in-time recovery, this function decides whether we want to
 * stop applying the XLOG before the current record.
 *
 * Returns true if we are stopping, false otherwise. If stopping, some
 * information is saved in recoveryStopXid et al for use in annotating the
 * new timeline's history file.
 */
unsafe fn recoveryStopsBefore(record: *mut XLogReaderState) -> bool {
    pg_func!(recoveryStopsBefore);
    let mut stopsHere: bool = false;
    let xact_info: uint8;
    let isCommit: bool;
    let mut recordXtime: TimestampTz = 0;
    let recordXid: TransactionId;

    /*
     * Ignore recovery target settings when not in archive recovery (meaning
     * we are in crash recovery).
     */
    if !ArchiveRecoveryRequested {
        return false;
    }

    /* Check if we should stop as soon as reaching consistency */
    if recoveryTarget == RECOVERY_TARGET_IMMEDIATE && reachedConsistency {
        ereport!(LOG, errmsg!("recovery stopping after reaching consistency"));

        recoveryStopAfter = false;
        recoveryStopXid = InvalidTransactionId;
        recoveryStopLSN = InvalidXLogRecPtr as XLogRecPtr;
        recoveryStopTime = 0;
        recoveryStopName[0] = b'\0' as c_char;
        return true;
    }

    /* Check if target LSN has been reached */
    if recoveryTarget == RECOVERY_TARGET_LSN
        && !recoveryTargetInclusive
        && (*record).ReadRecPtr >= recoveryTargetLSN
    {
        recoveryStopAfter = false;
        recoveryStopXid = InvalidTransactionId;
        recoveryStopLSN = (*record).ReadRecPtr;
        recoveryStopTime = 0;
        recoveryStopName[0] = b'\0' as c_char;
        ereport!(
            LOG,
            errmsg!(
                "recovery stopping before WAL location (LSN) \"%X/%08X\"",
                /* LSN_FORMAT_ARGS(recoveryStopLSN) */
                (recoveryStopLSN >> 32) as uint32,
                recoveryStopLSN as uint32
            )
        );
        return true;
    }

    /* Otherwise we only consider stopping before COMMIT or ABORT records. */
    /* (the uint8 is promoted to int) */
    if XLogRecGetRmid(record) as c_int != RM_XACT_ID as c_int {
        return false;
    }

    /* (the int result is converted to the uint8 local) */
    xact_info = (XLogRecGetInfo(record) as c_int & XLOG_XACT_OPMASK) as uint8;

    if xact_info as c_int == XLOG_XACT_COMMIT {
        isCommit = true;
        recordXid = XLogRecGetXid(record);
    } else if xact_info as c_int == XLOG_XACT_COMMIT_PREPARED {
        let xlrec: *mut xl_xact_commit = XLogRecGetData(record).cast::<xl_xact_commit>();
        /* uninitialized in the C; ParseCommitRecord() fills it */
        let mut parsed = MaybeUninit::<xl_xact_parsed_commit>::uninit();

        isCommit = true;
        ParseCommitRecord(XLogRecGetInfo(record), xlrec, parsed.as_mut_ptr());
        recordXid = (*parsed.as_ptr()).twophase_xid;
    } else if xact_info as c_int == XLOG_XACT_ABORT {
        isCommit = false;
        recordXid = XLogRecGetXid(record);
    } else if xact_info as c_int == XLOG_XACT_ABORT_PREPARED {
        let xlrec: *mut xl_xact_abort = XLogRecGetData(record).cast::<xl_xact_abort>();
        /* uninitialized in the C; ParseAbortRecord() fills it */
        let mut parsed = MaybeUninit::<xl_xact_parsed_abort>::uninit();

        isCommit = false;
        ParseAbortRecord(XLogRecGetInfo(record), xlrec, parsed.as_mut_ptr());
        recordXid = (*parsed.as_ptr()).twophase_xid;
    } else {
        return false;
    }

    if recoveryTarget == RECOVERY_TARGET_XID && !recoveryTargetInclusive {
        /*
         * There can be only one transaction end record with this exact
         * transactionid
         *
         * when testing for an xid, we MUST test for equality only, since
         * transactions are numbered in the order they start, not the order
         * they complete. A higher numbered xid will complete before you about
         * 50% of the time...
         */
        stopsHere = recordXid == recoveryTargetXid;
    }

    /*
     * Note: we must fetch recordXtime regardless of recoveryTarget setting.
     * We don't expect getRecordTimestamp ever to fail, since we already know
     * this is a commit or abort record; but test its result anyway.
     */
    if getRecordTimestamp(record, &raw mut recordXtime) && recoveryTarget == RECOVERY_TARGET_TIME {
        /*
         * There can be many transactions that share the same commit time, so
         * we stop after the last one, if we are inclusive, or stop at the
         * first one if we are exclusive
         */
        if recoveryTargetInclusive {
            stopsHere = recordXtime > recoveryTargetTime;
        } else {
            stopsHere = recordXtime >= recoveryTargetTime;
        }
    }

    if stopsHere {
        recoveryStopAfter = false;
        recoveryStopXid = recordXid;
        recoveryStopTime = recordXtime;
        recoveryStopLSN = InvalidXLogRecPtr as XLogRecPtr;
        recoveryStopName[0] = b'\0' as c_char;

        if isCommit {
            ereport!(
                LOG,
                errmsg!(
                    "recovery stopping before commit of transaction %u, time %s",
                    recoveryStopXid,
                    timestamptz_to_str(recoveryStopTime)
                )
            );
        } else {
            ereport!(
                LOG,
                errmsg!(
                    "recovery stopping before abort of transaction %u, time %s",
                    recoveryStopXid,
                    timestamptz_to_str(recoveryStopTime)
                )
            );
        }
    }

    stopsHere
}

/*
 * Same as recoveryStopsBefore, but called after applying the record.
 *
 * We also track the timestamp of the latest applied COMMIT/ABORT
 * record in XLogRecoveryCtl->recoveryLastXTime.
 */
unsafe fn recoveryStopsAfter(record: *mut XLogReaderState) -> bool {
    pg_func!(recoveryStopsAfter);
    let info: uint8;
    let xact_info: uint8;
    let rmid: uint8;
    let mut recordXtime: TimestampTz = 0;

    /*
     * Ignore recovery target settings when not in archive recovery (meaning
     * we are in crash recovery).
     */
    if !ArchiveRecoveryRequested {
        return false;
    }

    /* (the int result is converted to the uint8 local) */
    info = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;
    rmid = XLogRecGetRmid(record);

    /*
     * There can be many restore points that share the same name; we stop at
     * the first one.
     */
    /* (the uint8 locals are promoted to int) */
    if recoveryTarget == RECOVERY_TARGET_NAME
        && rmid as c_int == RM_XLOG_ID as c_int
        && info as c_int == XLOG_RESTORE_POINT
    {
        let recordRestorePointData: *mut xl_restore_point;

        recordRestorePointData = XLogRecGetData(record).cast::<xl_restore_point>();

        if strcmp(
            (&raw const (*recordRestorePointData).rp_name).cast::<c_char>(),
            recoveryTargetName,
        ) == 0
        {
            recoveryStopAfter = true;
            recoveryStopXid = InvalidTransactionId;
            recoveryStopLSN = InvalidXLogRecPtr as XLogRecPtr;
            /* (void) */
            getRecordTimestamp(record, &raw mut recoveryStopTime);
            /* (the int MAXFNAMELEN is converted to the size_t parameter) */
            strlcpy(
                (&raw mut recoveryStopName).cast::<c_char>(),
                (&raw const (*recordRestorePointData).rp_name).cast::<c_char>(),
                MAXFNAMELEN as _,
            );

            ereport!(
                LOG,
                errmsg!(
                    "recovery stopping at restore point \"%s\", time %s",
                    (&raw const recoveryStopName).cast::<c_char>(),
                    timestamptz_to_str(recoveryStopTime)
                )
            );
            return true;
        }
    }

    /* Check if the target LSN has been reached */
    if recoveryTarget == RECOVERY_TARGET_LSN
        && recoveryTargetInclusive
        && (*record).ReadRecPtr >= recoveryTargetLSN
    {
        recoveryStopAfter = true;
        recoveryStopXid = InvalidTransactionId;
        recoveryStopLSN = (*record).ReadRecPtr;
        recoveryStopTime = 0;
        recoveryStopName[0] = b'\0' as c_char;
        ereport!(
            LOG,
            errmsg!(
                "recovery stopping after WAL location (LSN) \"%X/%08X\"",
                /* LSN_FORMAT_ARGS(recoveryStopLSN) */
                (recoveryStopLSN >> 32) as uint32,
                recoveryStopLSN as uint32
            )
        );
        return true;
    }

    if rmid as c_int != RM_XACT_ID as c_int {
        return false;
    }

    /* (the int result is converted to the uint8 local) */
    xact_info = (info as c_int & XLOG_XACT_OPMASK) as uint8;

    if xact_info as c_int == XLOG_XACT_COMMIT
        || xact_info as c_int == XLOG_XACT_COMMIT_PREPARED
        || xact_info as c_int == XLOG_XACT_ABORT
        || xact_info as c_int == XLOG_XACT_ABORT_PREPARED
    {
        let recordXid: TransactionId;

        /* Update the last applied transaction timestamp */
        if getRecordTimestamp(record, &raw mut recordXtime) {
            SetLatestXTime(recordXtime);
        }

        /* Extract the XID of the committed/aborted transaction */
        if xact_info as c_int == XLOG_XACT_COMMIT_PREPARED {
            let xlrec: *mut xl_xact_commit = XLogRecGetData(record).cast::<xl_xact_commit>();
            /* uninitialized in the C; ParseCommitRecord() fills it */
            let mut parsed = MaybeUninit::<xl_xact_parsed_commit>::uninit();

            ParseCommitRecord(XLogRecGetInfo(record), xlrec, parsed.as_mut_ptr());
            recordXid = (*parsed.as_ptr()).twophase_xid;
        } else if xact_info as c_int == XLOG_XACT_ABORT_PREPARED {
            let xlrec: *mut xl_xact_abort = XLogRecGetData(record).cast::<xl_xact_abort>();
            /* uninitialized in the C; ParseAbortRecord() fills it */
            let mut parsed = MaybeUninit::<xl_xact_parsed_abort>::uninit();

            ParseAbortRecord(XLogRecGetInfo(record), xlrec, parsed.as_mut_ptr());
            recordXid = (*parsed.as_ptr()).twophase_xid;
        } else {
            recordXid = XLogRecGetXid(record);
        }

        /*
         * There can be only one transaction end record with this exact
         * transactionid
         *
         * when testing for an xid, we MUST test for equality only, since
         * transactions are numbered in the order they start, not the order
         * they complete. A higher numbered xid will complete before you about
         * 50% of the time...
         */
        if recoveryTarget == RECOVERY_TARGET_XID
            && recoveryTargetInclusive
            && recordXid == recoveryTargetXid
        {
            recoveryStopAfter = true;
            recoveryStopXid = recordXid;
            recoveryStopTime = recordXtime;
            recoveryStopLSN = InvalidXLogRecPtr as XLogRecPtr;
            recoveryStopName[0] = b'\0' as c_char;

            if xact_info as c_int == XLOG_XACT_COMMIT
                || xact_info as c_int == XLOG_XACT_COMMIT_PREPARED
            {
                ereport!(
                    LOG,
                    errmsg!(
                        "recovery stopping after commit of transaction %u, time %s",
                        recoveryStopXid,
                        timestamptz_to_str(recoveryStopTime)
                    )
                );
            } else if xact_info as c_int == XLOG_XACT_ABORT
                || xact_info as c_int == XLOG_XACT_ABORT_PREPARED
            {
                ereport!(
                    LOG,
                    errmsg!(
                        "recovery stopping after abort of transaction %u, time %s",
                        recoveryStopXid,
                        timestamptz_to_str(recoveryStopTime)
                    )
                );
            }
            return true;
        }
    }

    /* Check if we should stop as soon as reaching consistency */
    if recoveryTarget == RECOVERY_TARGET_IMMEDIATE && reachedConsistency {
        ereport!(LOG, errmsg!("recovery stopping after reaching consistency"));

        recoveryStopAfter = true;
        recoveryStopXid = InvalidTransactionId;
        recoveryStopTime = 0;
        recoveryStopLSN = InvalidXLogRecPtr as XLogRecPtr;
        recoveryStopName[0] = b'\0' as c_char;
        return true;
    }

    false
}

/*
 * Create a comment for the history file to explain why and where
 * timeline changed.
 */
unsafe fn getRecoveryStopReason() -> *mut c_char {
    /* uninitialized in the C; snprintf() fills it */
    let mut reason: [c_char; 200] = [0; 200];

    if recoveryTarget == RECOVERY_TARGET_XID {
        snprintf!(
            reason.as_mut_ptr(),
            size_of_val(&reason),
            "%s transaction %u",
            if recoveryStopAfter {
                c"after".as_ptr()
            } else {
                c"before".as_ptr()
            },
            recoveryStopXid
        );
    } else if recoveryTarget == RECOVERY_TARGET_TIME {
        snprintf!(
            reason.as_mut_ptr(),
            size_of_val(&reason),
            "%s %s\n",
            if recoveryStopAfter {
                c"after".as_ptr()
            } else {
                c"before".as_ptr()
            },
            timestamptz_to_str(recoveryStopTime)
        );
    } else if recoveryTarget == RECOVERY_TARGET_LSN {
        snprintf!(
            reason.as_mut_ptr(),
            size_of_val(&reason),
            "%s LSN %X/%08X\n",
            if recoveryStopAfter {
                c"after".as_ptr()
            } else {
                c"before".as_ptr()
            },
            /* LSN_FORMAT_ARGS(recoveryStopLSN) */
            (recoveryStopLSN >> 32) as uint32,
            recoveryStopLSN as uint32
        );
    } else if recoveryTarget == RECOVERY_TARGET_NAME {
        snprintf!(
            reason.as_mut_ptr(),
            size_of_val(&reason),
            "at restore point \"%s\"",
            (&raw const recoveryStopName).cast::<c_char>()
        );
    } else if recoveryTarget == RECOVERY_TARGET_IMMEDIATE {
        snprintf!(
            reason.as_mut_ptr(),
            size_of_val(&reason),
            "reached consistency"
        );
    } else {
        snprintf!(
            reason.as_mut_ptr(),
            size_of_val(&reason),
            "no recovery target specified"
        );
    }

    pstrdup(reason.as_ptr())
}

/*
 * Wait until shared recoveryPauseState is set to RECOVERY_NOT_PAUSED.
 *
 * endOfRecovery is true if the recovery target is reached and
 * the paused state starts at the end of recovery because of
 * recovery_target_action=pause, and false otherwise.
 */
unsafe fn recoveryPausesHere(endOfRecovery: bool) {
    pg_func!(recoveryPausesHere);

    /* Don't pause unless users can connect! */
    if !LocalHotStandbyActive {
        return;
    }

    /* Don't pause after standby promotion has been triggered */
    if LocalPromoteIsTriggered {
        return;
    }

    if endOfRecovery {
        ereport!(
            LOG,
            errmsg!("pausing at the end of recovery"),
            errhint!("Execute pg_wal_replay_resume() to promote.")
        );
    } else {
        ereport!(
            LOG,
            errmsg!("recovery has paused"),
            errhint!("Execute pg_wal_replay_resume() to continue.")
        );
    }

    /* loop until recoveryPauseState is set to RECOVERY_NOT_PAUSED */
    while GetRecoveryPauseState() != RECOVERY_NOT_PAUSED {
        ProcessStartupProcInterrupts();
        if CheckForStandbyTrigger() {
            return;
        }

        /*
         * If recovery pause is requested then set it paused.  While we are in
         * the loop, user might resume and pause again so set this every time.
         */
        ConfirmRecoveryPaused();

        /*
         * We wait on a condition variable that will wake us as soon as the
         * pause ends, but we use a timeout so we can check the above exit
         * condition periodically too.
         */
        /* (the WaitEventIPC enumerator is converted to the uint32 parameter) */
        ConditionVariableTimedSleep(
            &raw mut (*XLogRecoveryCtl).recoveryNotPausedCV,
            1000,
            WAIT_EVENT_RECOVERY_PAUSE as uint32,
        );
    }
    ConditionVariableCancelSleep();
}

/*
 * When recovery_min_apply_delay is set, we wait long enough to make sure
 * certain record types are applied at least that interval behind the primary.
 *
 * Returns true if we waited.
 *
 * Note that the delay is calculated between the WAL record log time and
 * the current time on standby. We would prefer to keep track of when this
 * standby received each WAL record, which would allow a more consistent
 * approach and one not affected by time synchronisation issues, but that
 * is significantly more effort and complexity for little actual gain in
 * usability.
 */
unsafe fn recoveryApplyDelay(record: *mut XLogReaderState) -> bool {
    pg_func!(recoveryApplyDelay);
    let xact_info: uint8;
    /* uninitialized in the C; getRecordTimestamp() sets it */
    let mut xtime: TimestampTz = 0;
    let mut delayUntil: TimestampTz;
    let mut msecs: c_long;

    /* nothing to do if no delay configured */
    if recovery_min_apply_delay <= 0 {
        return false;
    }

    /* no delay is applied on a database not yet consistent */
    if !reachedConsistency {
        return false;
    }

    /* nothing to do if crash recovery is requested */
    if !ArchiveRecoveryRequested {
        return false;
    }

    /*
     * Is it a COMMIT record?
     *
     * We deliberately choose not to delay aborts since they have no effect on
     * MVCC. We already allow replay of records that don't have a timestamp,
     * so there is already opportunity for issues caused by early conflicts on
     * standbys.
     */
    /* (the uint8 is promoted to int) */
    if XLogRecGetRmid(record) as c_int != RM_XACT_ID as c_int {
        return false;
    }

    /* (the int result is converted to the uint8 local) */
    xact_info = (XLogRecGetInfo(record) as c_int & XLOG_XACT_OPMASK) as uint8;

    if xact_info as c_int != XLOG_XACT_COMMIT && xact_info as c_int != XLOG_XACT_COMMIT_PREPARED {
        return false;
    }

    if !getRecordTimestamp(record, &raw mut xtime) {
        return false;
    }

    /* (the int GUC is converted to int64 by the macro's product) */
    delayUntil = TimestampTzPlusMilliseconds(xtime, recovery_min_apply_delay as int64);

    /*
     * Exit without arming the latch if it's already past time to apply this
     * record
     */
    msecs = TimestampDifferenceMilliseconds(GetCurrentTimestamp(), delayUntil);
    if msecs <= 0 {
        return false;
    }

    loop {
        ResetLatch(&raw mut (*XLogRecoveryCtl).recoveryWakeupLatch);

        /* This might change recovery_min_apply_delay. */
        ProcessStartupProcInterrupts();

        if CheckForStandbyTrigger() {
            break;
        }

        /*
         * Recalculate delayUntil as recovery_min_apply_delay could have
         * changed while waiting in this loop.
         */
        delayUntil = TimestampTzPlusMilliseconds(xtime, recovery_min_apply_delay as int64);

        /*
         * Wait for difference between GetCurrentTimestamp() and delayUntil.
         */
        msecs = TimestampDifferenceMilliseconds(GetCurrentTimestamp(), delayUntil);

        if msecs <= 0 {
            break;
        }

        elog!(DEBUG2, "recovery apply delay %ld milliseconds", msecs);

        /* (void) */
        /* (the WaitEventTimeout enumerator is converted to the uint32 parameter) */
        WaitLatch(
            &raw mut (*XLogRecoveryCtl).recoveryWakeupLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
            msecs,
            WAIT_EVENT_RECOVERY_APPLY_DELAY as uint32,
        );
    }
    true
}

/*
 * Get the current state of the recovery pause request.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetRecoveryPauseState() -> RecoveryPauseState {
    let state: RecoveryPauseState;

    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    state = (*XLogRecoveryCtl).recoveryPauseState;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    state
}

/*
 * Set the recovery pause state.
 *
 * If recovery pause is requested then sets the recovery pause state to
 * 'pause requested' if it is not already 'paused'.  Otherwise, sets it
 * to 'not paused' to resume the recovery.  The recovery pause will be
 * confirmed by the ConfirmRecoveryPaused.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetRecoveryPause(recoveryPause: bool) {
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);

    if !recoveryPause {
        (*XLogRecoveryCtl).recoveryPauseState = RECOVERY_NOT_PAUSED;
    } else if (*XLogRecoveryCtl).recoveryPauseState == RECOVERY_NOT_PAUSED {
        (*XLogRecoveryCtl).recoveryPauseState = RECOVERY_PAUSE_REQUESTED;
    }

    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    if !recoveryPause {
        ConditionVariableBroadcast(&raw mut (*XLogRecoveryCtl).recoveryNotPausedCV);
    }
}

/*
 * Confirm the recovery pause by setting the recovery pause state to
 * RECOVERY_PAUSED.
 */
unsafe fn ConfirmRecoveryPaused() {
    /* If recovery pause is requested then set it paused */
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    if (*XLogRecoveryCtl).recoveryPauseState == RECOVERY_PAUSE_REQUESTED {
        (*XLogRecoveryCtl).recoveryPauseState = RECOVERY_PAUSED;
    }
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);
}

/*
 * Attempt to read the next XLOG record.
 *
 * Before first call, the reader needs to be positioned to the first record
 * by calling XLogPrefetcherBeginRead().
 *
 * If no valid record is available, returns NULL, or fails if emode is PANIC.
 * (emode must be either PANIC, LOG). In standby mode, retries until a valid
 * record is available.
 */
/*
 * (The parameter xlogprefetcher and the local xlogreader are xlogprefetcher_
 * and xlogreader_: Rust does not let them shadow the statics of those names.
 * As in the C, every use below means the parameter or the local.)
 */
unsafe fn ReadRecord(
    xlogprefetcher_: *mut XLogPrefetcher,
    emode: c_int,
    fetching_ckpt: bool,
    replayTLI: TimeLineID,
) -> *mut XLogRecord {
    pg_func!(ReadRecord);
    let mut record: *mut XLogRecord;
    let xlogreader_: *mut XLogReaderState = XLogPrefetcherGetReader(xlogprefetcher_);
    let private: *mut XLogPageReadPrivate =
        (*xlogreader_).private_data.cast::<XLogPageReadPrivate>();

    Assert!(AmStartupProcess() || !IsUnderPostmaster);

    /* Pass through parameters to XLogPageRead */
    (*private).fetching_ckpt = fetching_ckpt;
    (*private).emode = emode;
    (*private).randAccess = !XLogRecPtrIsValid((*xlogreader_).ReadRecPtr);
    (*private).replayTLI = replayTLI;

    /* This is the first attempt to read this page. */
    lastSourceFailed = false;

    loop {
        /* uninitialized in the C; XLogPrefetcherReadRecord() sets it */
        let mut errormsg: *mut c_char = null_mut();

        record = XLogPrefetcherReadRecord(xlogprefetcher_, &raw mut errormsg);
        if record.is_null() {
            /*
             * When we find that WAL ends in an incomplete record, keep track
             * of that record.  After recovery is done, we'll write a record
             * to indicate to downstream WAL readers that that portion is to
             * be ignored.
             *
             * However, when ArchiveRecoveryRequested = true, we're going to
             * switch to a new timeline at the end of recovery. We will only
             * copy WAL over to the new timeline up to the end of the last
             * complete record, so if we did this, we would later create an
             * overwrite contrecord in the wrong place, breaking everything.
             */
            if !ArchiveRecoveryRequested && XLogRecPtrIsValid((*xlogreader_).abortedRecPtr) {
                abortedRecPtr = (*xlogreader_).abortedRecPtr;
                missingContrecPtr = (*xlogreader_).missingContrecPtr;
            }

            if readFile >= 0 {
                close(readFile);
                readFile = -1;
            }

            /*
             * We only end up here without a message when XLogPageRead()
             * failed - in that case we already logged something. In
             * StandbyMode that only happens if we have been triggered, so we
             * shouldn't loop anymore in that case.
             */
            if !errormsg.is_null() {
                ereport!(
                    emode_for_corrupt_record(emode, (*xlogreader_).EndRecPtr),
                    errmsg_internal!("%s", errormsg) /* already translated */
                );
            }
        }
        /*
         * Check page TLI is one of the expected values.
         */
        else if !tliInHistory((*xlogreader_).latestPageTLI, expectedTLEs) {
            /* uninitialized in the C; XLogFileName() fills it */
            let mut fname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
            let mut segno: XLogSegNo = 0;
            let offset: int32;

            XLByteToSeg(
                (*xlogreader_).latestPagePtr,
                &raw mut segno,
                wal_segment_size,
            );
            /* (the uint64 result is converted to the int32 local) */
            offset = XLogSegmentOffset((*xlogreader_).latestPagePtr, wal_segment_size) as int32;
            XLogFileName(
                fname.as_mut_ptr(),
                (*xlogreader_).seg.ws_tli,
                segno,
                wal_segment_size,
            );
            /* (the int32 offset is read as unsigned by %u: the same bits) */
            ereport!(
                emode_for_corrupt_record(emode, (*xlogreader_).EndRecPtr),
                errmsg!(
                    "unexpected timeline ID %u in WAL segment %s, LSN %X/%08X, offset %u",
                    (*xlogreader_).latestPageTLI,
                    fname.as_ptr(),
                    /* LSN_FORMAT_ARGS(xlogreader->latestPagePtr) */
                    ((*xlogreader_).latestPagePtr >> 32) as uint32,
                    (*xlogreader_).latestPagePtr as uint32,
                    offset as uint32
                )
            );
            record = null_mut();
        }

        if !record.is_null() {
            /* Great, got a record */
            return record;
        } else {
            /* No valid record available from this source */
            lastSourceFailed = true;

            /*
             * If archive recovery was requested, but we were still doing
             * crash recovery, switch to archive recovery and retry using the
             * offline archive. We have now replayed all the valid WAL in
             * pg_wal, so we are presumably now consistent.
             *
             * We require that there's at least some valid WAL present in
             * pg_wal, however (!fetching_ckpt).  We could recover using the
             * WAL from the archive, even if pg_wal is completely empty, but
             * we'd have no idea how far we'd have to replay to reach
             * consistency.  So err on the safe side and give up.
             */
            if !InArchiveRecovery && ArchiveRecoveryRequested && !fetching_ckpt {
                ereport!(
                    DEBUG1,
                    errmsg_internal!("reached end of WAL in pg_wal, entering archive recovery")
                );
                InArchiveRecovery = true;
                if StandbyModeRequested {
                    EnableStandbyMode();
                }

                SwitchIntoArchiveRecovery((*xlogreader_).EndRecPtr, replayTLI);
                minRecoveryPoint = (*xlogreader_).EndRecPtr;
                minRecoveryPointTLI = replayTLI;

                CheckRecoveryConsistency();

                /*
                 * Before we retry, reset lastSourceFailed and currentSource
                 * so that we will check the archive next.
                 */
                lastSourceFailed = false;
                currentSource = XLOG_FROM_ANY;

                continue;
            }

            /* In standby mode, loop back to retry. Otherwise, give up. */
            if StandbyMode && !CheckForStandbyTrigger() {
                continue;
            } else {
                return null_mut();
            }
        }
    }
}

/*
 * Read the XLOG page containing targetPagePtr into readBuf (if not read
 * already).  Returns number of bytes read, if the page is read successfully,
 * or XLREAD_FAIL in case of errors.  When errors occur, they are ereport'ed,
 * but only if they have not been previously reported.
 *
 * See XLogReaderRoutine.page_read for more details.
 *
 * While prefetching, xlogreader->nonblocking may be set.  In that case,
 * returns XLREAD_WOULDBLOCK if we'd otherwise have to wait for more WAL.
 *
 * This is responsible for restoring files from archive as needed, as well
 * as for waiting for the requested WAL record to arrive in standby mode.
 *
 * xlogreader->private_data->emode specifies the log level used for reporting
 * "file not found" or "end of WAL" situations in archive recovery, or in
 * standby mode when promotion is triggered. If set to WARNING or below,
 * XLogPageRead() returns XLREAD_FAIL in those situations, on higher log
 * levels the ereport() won't return.
 *
 * In standby mode, if after a successful return of XLogPageRead() the
 * caller finds the record it's interested in to be broken, it should
 * ereport the error with the level determined by
 * emode_for_corrupt_record(), and then set lastSourceFailed
 * and call XLogPageRead() again with the same arguments. This lets
 * XLogPageRead() to try fetching the record from another source, or to
 * sleep and retry.
 */
/*
 * (Stored in the reader's XLogReaderRoutine: XL_ROUTINE(.page_read = ...).
 * The parameter xlogreader is xlogreader_: Rust does not let it shadow the
 * static of that name.  As in the C, every use below means the parameter.)
 */
#[allow(clippy::manual_is_multiple_of)] /* the C's "(targetPagePtr % wal_segment_size) == 0" */
unsafe extern "C" fn XLogPageRead(
    xlogreader_: *mut XLogReaderState,
    targetPagePtr: XLogRecPtr,
    reqLen: c_int,
    targetRecPtr: XLogRecPtr,
    readBuf: *mut c_char,
) -> c_int {
    pg_func!(XLogPageRead);
    let private: *mut XLogPageReadPrivate =
        (*xlogreader_).private_data.cast::<XLogPageReadPrivate>();
    let emode: c_int = (*private).emode;
    let targetPageOff: uint32;
    /* PG_USED_FOR_ASSERTS_ONLY */
    let mut targetSegNo: XLogSegNo = 0;
    let mut r: c_int;
    let mut io_start: instr_time;

    Assert!(AmStartupProcess() || !IsUnderPostmaster);

    XLByteToSeg(targetPagePtr, &raw mut targetSegNo, wal_segment_size);
    /* (the uint64 result is converted to the uint32 local) */
    targetPageOff = XLogSegmentOffset(targetPagePtr, wal_segment_size) as uint32;

    /*
     * See if we need to switch to a new segment because the requested record
     * is not in the currently open one.
     */
    if readFile >= 0 && !XLByteInSeg(targetPagePtr, readSegNo, wal_segment_size) {
        /*
         * Request a restartpoint if we've replayed too much xlog since the
         * last one.
         */
        if ArchiveRecoveryRequested && IsUnderPostmaster {
            if XLogCheckpointNeeded(readSegNo) {
                /* (void) */
                GetRedoRecPtr();
                if XLogCheckpointNeeded(readSegNo) {
                    RequestCheckpoint(CHECKPOINT_CAUSE_XLOG);
                }
            }
        }

        close(readFile);
        readFile = -1;
        readSource = XLOG_FROM_ANY;
    }

    XLByteToSeg(targetPagePtr, &raw mut readSegNo, wal_segment_size);

    /* retry: */
    'retry: loop {
        /* (the forward goto next_record_is_invalid leaves this block) */
        'next_record_is_invalid: {
            /* See if we need to retrieve more data */
            /* (the int reqLen is converted to uint64; the sum wraps as the C's) */
            if readFile < 0
                || (readSource == XLOG_FROM_STREAM
                    && flushedUpto < targetPagePtr.wrapping_add(reqLen as XLogRecPtr))
            {
                if readFile >= 0
                    && (*xlogreader_).nonblocking
                    && readSource == XLOG_FROM_STREAM
                    && flushedUpto < targetPagePtr.wrapping_add(reqLen as XLogRecPtr)
                {
                    return XLREAD_WOULDBLOCK;
                }

                match WaitForWALToBecomeAvailable(
                    targetPagePtr.wrapping_add(reqLen as XLogRecPtr),
                    (*private).randAccess,
                    (*private).fetching_ckpt,
                    targetRecPtr,
                    (*private).replayTLI,
                    (*xlogreader_).EndRecPtr,
                    (*xlogreader_).nonblocking,
                ) {
                    XLREAD_WOULDBLOCK => {
                        return XLREAD_WOULDBLOCK;
                    }
                    XLREAD_FAIL => {
                        if readFile >= 0 {
                            close(readFile);
                        }
                        readFile = -1;
                        readLen = 0;
                        readSource = XLOG_FROM_ANY;
                        return XLREAD_FAIL;
                    }
                    XLREAD_SUCCESS => {}
                    _ => {}
                }
            }

            /*
             * At this point, we have the right segment open and if we're streaming we
             * know the requested record is in it.
             */
            Assert!(readFile != -1);

            /*
             * If the current segment is being streamed from the primary, calculate
             * how much of the current page we have received already. We know the
             * requested record has been received, but this is for the benefit of
             * future calls, to allow quick exit at the top of this function.
             */
            if readSource == XLOG_FROM_STREAM {
                /* (the int XLOG_BLCKSZ is converted to uint64) */
                if (targetPagePtr / XLOG_BLCKSZ as uint64) != (flushedUpto / XLOG_BLCKSZ as uint64)
                {
                    readLen = XLOG_BLCKSZ as uint32;
                } else {
                    /* (uint64 minus uint32 is computed in uint64, then converted) */
                    readLen = XLogSegmentOffset(flushedUpto, wal_segment_size)
                        .wrapping_sub(targetPageOff as uint64)
                        as uint32;
                }
            } else {
                readLen = XLOG_BLCKSZ as uint32;
            }

            /* Read the requested page */
            readOff = targetPageOff;

            /* Measure I/O timing when reading segment */
            io_start = pgstat_prepare_io_time(track_wal_io_timing);

            /* (the WaitEventIO enumerator is converted to the uint32 parameter) */
            pgstat_report_wait_start(WAIT_EVENT_WAL_READ as uint32);
            /* (the ssize_t result is converted to the int local) */
            r = pg_pread(
                readFile,
                readBuf.cast::<c_void>(),
                XLOG_BLCKSZ as usize,
                readOff as pgoff_t,
            ) as c_int;
            if r != XLOG_BLCKSZ {
                /* uninitialized in the C; XLogFileName() fills it */
                let mut fname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
                let save_errno: c_int = *errno();

                pgstat_report_wait_end();

                /* Count I/O stats only for successful short reads */
                /* (the int r is converted to the uint64 parameter) */
                if r > 0 {
                    pgstat_count_io_op_time(
                        IOOBJECT_WAL,
                        IOCONTEXT_NORMAL,
                        IOOP_READ,
                        io_start,
                        1,
                        r as uint64,
                    );
                }

                XLogFileName(fname.as_mut_ptr(), curFileTLI, readSegNo, wal_segment_size);
                if r < 0 {
                    *errno() = save_errno;
                    ereport!(
                        emode_for_corrupt_record(
                            emode,
                            targetPagePtr.wrapping_add(reqLen as XLogRecPtr)
                        ),
                        errcode_for_file_access(),
                        errmsg!(
                            "could not read from WAL segment %s, LSN %X/%08X, offset %u: %m",
                            fname.as_ptr(),
                            /* LSN_FORMAT_ARGS(targetPagePtr) */
                            (targetPagePtr >> 32) as uint32,
                            targetPagePtr as uint32,
                            readOff
                        )
                    );
                } else {
                    ereport!(
                        emode_for_corrupt_record(
                            emode,
                            targetPagePtr.wrapping_add(reqLen as XLogRecPtr)
                        ),
                        errcode(ERRCODE_DATA_CORRUPTED),
                        errmsg!(
                            "could not read from WAL segment %s, LSN %X/%08X, offset %u: read %d of %zu",
                            fname.as_ptr(),
                            /* LSN_FORMAT_ARGS(targetPagePtr) */
                            (targetPagePtr >> 32) as uint32,
                            targetPagePtr as uint32,
                            readOff,
                            r,
                            XLOG_BLCKSZ as Size
                        )
                    );
                }
                /* goto next_record_is_invalid; */
                break 'next_record_is_invalid;
            }
            pgstat_report_wait_end();

            /* (the int r is converted to the uint64 parameter) */
            pgstat_count_io_op_time(
                IOOBJECT_WAL,
                IOCONTEXT_NORMAL,
                IOOP_READ,
                io_start,
                1,
                r as uint64,
            );

            Assert!(targetSegNo == readSegNo);
            Assert!(targetPageOff == readOff);
            /* (the int reqLen is converted to unsigned for the comparison) */
            Assert!(reqLen as uint32 <= readLen);

            (*xlogreader_).seg.ws_tli = curFileTLI;

            /*
             * Check the page header immediately, so that we can retry immediately if
             * it's not valid. This may seem unnecessary, because ReadPageInternal()
             * validates the page header anyway, and would propagate the failure up to
             * ReadRecord(), which would retry. However, there's a corner case with
             * continuation records, if a record is split across two pages such that
             * we would need to read the two pages from different sources across two
             * WAL segments.
             *
             * The first page is only available locally, in pg_wal, because it's
             * already been recycled on the primary. The second page, however, is not
             * present in pg_wal, and we should stream it from the primary. There is a
             * recycled WAL segment present in pg_wal, with garbage contents, however.
             * We would read the first page from the local WAL segment, but when
             * reading the second page, we would read the bogus, recycled, WAL
             * segment. If we didn't catch that case here, we would never recover,
             * because ReadRecord() would retry reading the whole record from the
             * beginning.
             *
             * Of course, this only catches errors in the page header, which is what
             * happens in the case of a recycled WAL segment. Other kinds of errors or
             * corruption still has the same problem. But this at least fixes the
             * common case, which can happen as part of normal operation.
             *
             * Validating the page header is cheap enough that doing it twice
             * shouldn't be a big deal from a performance point of view.
             *
             * When not in standby mode, an invalid page header should cause recovery
             * to end, not retry reading the page, so we don't need to validate the
             * page header here for the retry. Instead, ReadPageInternal() is
             * responsible for the validation.
             */
            /* (the int wal_segment_size is converted to uint64) */
            if StandbyMode
                && (targetPagePtr % wal_segment_size as uint64) == 0
                && !XLogReaderValidatePageHeader(xlogreader_, targetPagePtr, readBuf)
            {
                /*
                 * Emit this error right now then retry this page immediately. Use
                 * errmsg_internal() because the message was already translated.
                 */
                if *(*xlogreader_).errormsg_buf.offset(0) != 0 {
                    ereport!(
                        emode_for_corrupt_record(emode, (*xlogreader_).EndRecPtr),
                        errmsg_internal!("%s", (*xlogreader_).errormsg_buf)
                    );
                }

                /* reset any error XLogReaderValidatePageHeader() might have set */
                XLogReaderResetError(xlogreader_);
                /* goto next_record_is_invalid; */
                break 'next_record_is_invalid;
            }

            /* (the uint32 is converted to the int result) */
            return readLen as c_int;
        }

        /* next_record_is_invalid: */

        /*
         * If we're reading ahead, give up fast.  Retries and error reporting will
         * be handled by a later read when recovery catches up to this point.
         */
        if (*xlogreader_).nonblocking {
            return XLREAD_WOULDBLOCK;
        }

        lastSourceFailed = true;

        if readFile >= 0 {
            close(readFile);
        }
        readFile = -1;
        readLen = 0;
        readSource = XLOG_FROM_ANY;

        /* In standby-mode, keep trying */
        if StandbyMode {
            /* goto retry; */
            continue 'retry;
        } else {
            return XLREAD_FAIL;
        }
    }
}

/*
 * Open the WAL segment containing WAL location 'RecPtr'.
 *
 * The segment can be fetched via restore_command, or via walreceiver having
 * streamed the record, or it can already be present in pg_wal. Checking
 * pg_wal is mainly for crash recovery, but it will be polled in standby mode
 * too, in case someone copies a new segment directly to pg_wal. That is not
 * documented or recommended, though.
 *
 * If 'fetching_ckpt' is true, we're fetching a checkpoint record, and should
 * prepare to read WAL starting from RedoStartLSN after this.
 *
 * 'RecPtr' might not point to the beginning of the record we're interested
 * in, it might also point to the page or segment header. In that case,
 * 'tliRecPtr' is the position of the WAL record we're interested in. It is
 * used to decide which timeline to stream the requested WAL from.
 *
 * 'replayLSN' is the current replay LSN, so that if we scan for new
 * timelines, we can reject a switch to a timeline that branched off before
 * this point.
 *
 * If the record is not immediately available, the function returns XLREAD_FAIL
 * if we're not in standby mode. In standby mode, the function waits for it to
 * become available.
 *
 * When the requested record becomes available, the function opens the file
 * containing it (if not open already), and returns XLREAD_SUCCESS. When end
 * of standby mode is triggered by the user, and there is no more WAL
 * available, returns XLREAD_FAIL.
 *
 * If nonblocking is true, then give up immediately if we can't satisfy the
 * request, returning XLREAD_WOULDBLOCK instead of waiting.
 */
unsafe fn WaitForWALToBecomeAvailable(
    RecPtr: XLogRecPtr,
    randAccess: bool,
    fetching_ckpt: bool,
    tliRecPtr: XLogRecPtr,
    replayTLI: TimeLineID,
    replayLSN: XLogRecPtr,
    nonblocking: bool,
) -> XLogPageReadResult {
    pg_func!(WaitForWALToBecomeAvailable);
    static mut last_fail_time: TimestampTz = 0;
    let mut now: TimestampTz;
    let mut streaming_reply_sent: bool = false;

    /*-------
     * Standby mode is implemented by a state machine:
     *
     * 1. Read from either archive or pg_wal (XLOG_FROM_ARCHIVE), or just
     *	  pg_wal (XLOG_FROM_PG_WAL)
     * 2. Check for promotion trigger request
     * 3. Read from primary server via walreceiver (XLOG_FROM_STREAM)
     * 4. Rescan timelines
     * 5. Sleep wal_retrieve_retry_interval milliseconds, and loop back to 1.
     *
     * Failure to read from the current source advances the state machine to
     * the next state.
     *
     * 'currentSource' indicates the current state. There are no currentSource
     * values for "check trigger", "rescan timelines", and "sleep" states,
     * those actions are taken when reading from the previous source fails, as
     * part of advancing to the next state.
     *
     * If standby mode is turned off while reading WAL from stream, we move
     * to XLOG_FROM_ARCHIVE and reset lastSourceFailed, to force fetching
     * the files (which would be required at end of recovery, e.g., timeline
     * history file) from archive or pg_wal. We don't need to kill WAL receiver
     * here because it's already stopped when standby mode is turned off at
     * the end of recovery.
     *-------
     */
    if !InArchiveRecovery {
        currentSource = XLOG_FROM_PG_WAL;
    } else if currentSource == XLOG_FROM_ANY || (!StandbyMode && currentSource == XLOG_FROM_STREAM)
    {
        lastSourceFailed = false;
        currentSource = XLOG_FROM_ARCHIVE;
    }

    loop {
        let oldSource: XLogSource = currentSource;
        let mut startWalReceiver: bool = false;

        /*
         * First check if we failed to read from the current source, and
         * advance the state machine if so. The failure to read might've
         * happened outside this function, e.g when a CRC check fails on a
         * record, or within this loop.
         */
        if lastSourceFailed {
            /*
             * Don't allow any retry loops to occur during nonblocking
             * readahead.  Let the caller process everything that has been
             * decoded already first.
             */
            if nonblocking {
                return XLREAD_WOULDBLOCK;
            }

            match currentSource {
                XLOG_FROM_ARCHIVE | XLOG_FROM_PG_WAL => {
                    /*
                     * Check to see if promotion is requested. Note that we do
                     * this only after failure, so when you promote, we still
                     * finish replaying as much as we can from archive and
                     * pg_wal before failover.
                     */
                    if StandbyMode && CheckForStandbyTrigger() {
                        XLogShutdownWalRcv();
                        return XLREAD_FAIL;
                    }

                    /*
                     * Not in standby mode, and we've now tried the archive
                     * and pg_wal.
                     */
                    if !StandbyMode {
                        return XLREAD_FAIL;
                    }

                    /*
                     * Move to XLOG_FROM_STREAM state, and set to start a
                     * walreceiver if necessary.
                     */
                    currentSource = XLOG_FROM_STREAM;
                    startWalReceiver = true;
                }

                XLOG_FROM_STREAM => {
                    /* (the C's break out of the switch leaves this block) */
                    'case_stream_failed: {
                        /*
                         * Failure while streaming. Most likely, we got here
                         * because streaming replication was terminated, or
                         * promotion was triggered. But we also get here if we
                         * find an invalid record in the WAL streamed from the
                         * primary, in which case something is seriously wrong.
                         * There's little chance that the problem will just go
                         * away, but PANIC is not good for availability either,
                         * especially in hot standby mode. So, we treat that the
                         * same as disconnection, and retry from archive/pg_wal
                         * again. The WAL in the archive should be identical to
                         * what was streamed, so it's unlikely that it helps, but
                         * one can hope...
                         */

                        /*
                         * We should be able to move to XLOG_FROM_STREAM only in
                         * standby mode.
                         */
                        Assert!(StandbyMode);

                        /*
                         * Before we leave XLOG_FROM_STREAM state, make sure that
                         * walreceiver is not active, so that it won't overwrite
                         * WAL that we restore from archive.
                         *
                         * If walreceiver is actively streaming (or attempting to
                         * connect), we must shut it down. However, if it's
                         * already in WAITING state (e.g., due to timeline
                         * divergence), we only need to reset the install flag to
                         * allow archive restoration.
                         */
                        if WalRcvStreaming() {
                            XLogShutdownWalRcv();
                        } else {
                            /*
                             * WALRCV_STOPPING state is a transient state while
                             * the startup process is in ShutdownWalRcv().  It
                             * should never appear here since we would be waiting
                             * for the walreceiver to reach WALRCV_STOPPED in that
                             * case.
                             */
                            Assert!(WalRcvGetState() != WALRCV_STOPPING);
                            ResetInstallXLogFileSegmentActive();
                        }

                        /*
                         * Before we sleep, re-scan for possible new timelines if
                         * we were requested to recover to the latest timeline.
                         */
                        if recoveryTargetTimeLineGoal == RECOVERY_TARGET_TIMELINE_LATEST {
                            if rescanLatestTimeLine(replayTLI, replayLSN) {
                                currentSource = XLOG_FROM_ARCHIVE;
                                break 'case_stream_failed;
                            }
                        }

                        /*
                         * XLOG_FROM_STREAM is the last state in our state
                         * machine, so we've exhausted all the options for
                         * obtaining the requested WAL. We're going to loop back
                         * and retry from the archive, but if it hasn't been long
                         * since last attempt, sleep wal_retrieve_retry_interval
                         * milliseconds to avoid busy-waiting.
                         */
                        now = GetCurrentTimestamp();
                        if !TimestampDifferenceExceeds(
                            last_fail_time,
                            now,
                            wal_retrieve_retry_interval,
                        ) {
                            let wait_time: c_long;

                            /* (int minus long is computed in long) */
                            wait_time = (wal_retrieve_retry_interval as c_long)
                                .wrapping_sub(TimestampDifferenceMilliseconds(last_fail_time, now));

                            elog!(
                                LOG,
                                "waiting for WAL to become available at %X/%08X",
                                /* LSN_FORMAT_ARGS(RecPtr) */
                                (RecPtr >> 32) as uint32,
                                RecPtr as uint32
                            );

                            /* Do background tasks that might benefit us later. */
                            KnownAssignedTransactionIdsIdleMaintenance();

                            /* (void) */
                            /* (the WaitEventTimeout enumerator is converted to the uint32 parameter) */
                            WaitLatch(
                                &raw mut (*XLogRecoveryCtl).recoveryWakeupLatch,
                                WL_LATCH_SET | WL_TIMEOUT | WL_EXIT_ON_PM_DEATH,
                                wait_time,
                                WAIT_EVENT_RECOVERY_RETRIEVE_RETRY_INTERVAL as uint32,
                            );
                            ResetLatch(&raw mut (*XLogRecoveryCtl).recoveryWakeupLatch);
                            now = GetCurrentTimestamp();

                            /* Handle interrupt signals of startup process */
                            ProcessStartupProcInterrupts();
                        }
                        last_fail_time = now;
                        currentSource = XLOG_FROM_ARCHIVE;
                    }
                }

                _ => {
                    /* (the XLogSource is passed as an int to %d) */
                    elog!(ERROR, "unexpected WAL source %d", currentSource as c_int);
                }
            }
        } else if currentSource == XLOG_FROM_PG_WAL {
            /*
             * We just successfully read a file in pg_wal. We prefer files in
             * the archive over ones in pg_wal, so try the next file again
             * from the archive first.
             */
            if InArchiveRecovery {
                currentSource = XLOG_FROM_ARCHIVE;
            }
        }

        if currentSource != oldSource {
            /*
             * (xlogSourceNames[oldSource] and [currentSource]: read through a
             * pointer, which cannot panic; both are 0 to 3 here, since any
             * other value raised an error above)
             */
            elog!(
                DEBUG2,
                "switched WAL source from %s to %s after %s",
                (*xlogSourceNames.as_ptr().add(oldSource as usize)).as_ptr(),
                (*xlogSourceNames.as_ptr().add(currentSource as usize)).as_ptr(),
                if lastSourceFailed {
                    c"failure".as_ptr()
                } else {
                    c"success".as_ptr()
                }
            );
        }

        /*
         * We've now handled possible failure. Try to read from the chosen
         * source.
         */
        lastSourceFailed = false;

        match currentSource {
            XLOG_FROM_ARCHIVE | XLOG_FROM_PG_WAL => {
                /*
                 * WAL receiver must not be running when reading WAL from
                 * archive or pg_wal.
                 */
                Assert!(!WalRcvStreaming());

                /* Close any old file we might have open. */
                if readFile >= 0 {
                    close(readFile);
                    readFile = -1;
                }
                /* Reset curFileTLI if random fetch. */
                if randAccess {
                    curFileTLI = 0;
                }

                /*
                 * Try to restore the file from archive, or read an existing
                 * file from pg_wal.
                 */
                readFile = XLogFileReadAnyTLI(
                    readSegNo,
                    if currentSource == XLOG_FROM_ARCHIVE {
                        XLOG_FROM_ANY
                    } else {
                        currentSource
                    },
                );
                if readFile >= 0 {
                    return XLREAD_SUCCESS; /* success! */
                }

                /*
                 * Nope, not found in archive or pg_wal.
                 */
                lastSourceFailed = true;
            }

            XLOG_FROM_STREAM => {
                /* (the C's break out of the switch leaves this block) */
                'case_stream: {
                    let havedata: bool;

                    /*
                     * We should be able to move to XLOG_FROM_STREAM only in
                     * standby mode.
                     */
                    Assert!(StandbyMode);

                    /*
                     * First, shutdown walreceiver if its restart has been
                     * requested -- but no point if we're already slated for
                     * starting it.
                     */
                    if pendingWalRcvRestart && !startWalReceiver {
                        XLogShutdownWalRcv();

                        /*
                         * Re-scan for possible new timelines if we were
                         * requested to recover to the latest timeline.
                         */
                        if recoveryTargetTimeLineGoal == RECOVERY_TARGET_TIMELINE_LATEST {
                            rescanLatestTimeLine(replayTLI, replayLSN);
                        }

                        startWalReceiver = true;
                    }
                    pendingWalRcvRestart = false;

                    /*
                     * Launch walreceiver if needed.
                     *
                     * If fetching_ckpt is true, RecPtr points to the initial
                     * checkpoint location. In that case, we use RedoStartLSN
                     * as the streaming start position instead of RecPtr, so
                     * that when we later jump backwards to start redo at
                     * RedoStartLSN, we will have the logs streamed already.
                     */
                    if startWalReceiver
                        && !PrimaryConnInfo.is_null()
                        && strcmp(PrimaryConnInfo, c"".as_ptr()) != 0
                    {
                        let ptr: XLogRecPtr;
                        let tli: TimeLineID;

                        if fetching_ckpt {
                            ptr = RedoStartLSN;
                            tli = RedoStartTLI;
                        } else {
                            ptr = RecPtr;

                            /*
                             * Use the record begin position to determine the
                             * TLI, rather than the position we're reading.
                             */
                            tli = tliOfPointInHistory(tliRecPtr, expectedTLEs);

                            if curFileTLI > 0 && tli < curFileTLI {
                                elog!(
                                    ERROR,
                                    "according to history file, WAL location %X/%08X belongs to timeline %u, but previous recovered WAL file came from timeline %u",
                                    /* LSN_FORMAT_ARGS(tliRecPtr) */
                                    (tliRecPtr >> 32) as uint32,
                                    tliRecPtr as uint32,
                                    tli,
                                    curFileTLI
                                );
                            }
                        }
                        curFileTLI = tli;
                        SetInstallXLogFileSegmentActive();
                        RequestXLogStreaming(
                            tli,
                            ptr,
                            PrimaryConnInfo,
                            PrimarySlotName,
                            wal_receiver_create_temp_slot,
                        );
                        flushedUpto = InvalidXLogRecPtr as XLogRecPtr;
                    }

                    /*
                     * Check if WAL receiver is active or wait to start up.
                     */
                    if !WalRcvStreaming() {
                        lastSourceFailed = true;
                        break 'case_stream;
                    }

                    /*
                     * Walreceiver is active, so see if new data has arrived.
                     *
                     * We only advance XLogReceiptTime when we obtain fresh
                     * WAL from walreceiver and observe that we had already
                     * processed everything before the most recent "chunk"
                     * that it flushed to disk.  In steady state where we are
                     * keeping up with the incoming data, XLogReceiptTime will
                     * be updated on each cycle. When we are behind,
                     * XLogReceiptTime will not advance, so the grace time
                     * allotted to conflicting queries will decrease.
                     */
                    if RecPtr < flushedUpto {
                        havedata = true;
                    } else {
                        /* uninitialized in the C; GetWalRcvFlushRecPtr() sets it */
                        let mut latestChunkStart: XLogRecPtr = 0;

                        flushedUpto =
                            GetWalRcvFlushRecPtr(&raw mut latestChunkStart, &raw mut receiveTLI);
                        if RecPtr < flushedUpto && receiveTLI == curFileTLI {
                            havedata = true;
                            if latestChunkStart <= RecPtr {
                                XLogReceiptTime = GetCurrentTimestamp();
                                SetCurrentChunkStartTime(XLogReceiptTime);
                            }
                        } else {
                            havedata = false;
                        }
                    }
                    if havedata {
                        /*
                         * Great, streamed far enough.  Open the file if it's
                         * not open already.  Also read the timeline history
                         * file if we haven't initialized timeline history
                         * yet; it should be streamed over and present in
                         * pg_wal by now.  Use XLOG_FROM_STREAM so that source
                         * info is set correctly and XLogReceiptTime isn't
                         * changed.
                         *
                         * NB: We must set readTimeLineHistory based on
                         * recoveryTargetTLI, not receiveTLI. Normally they'll
                         * be the same, but if recovery_target_timeline is
                         * 'latest' and archiving is configured, then it's
                         * possible that we managed to retrieve one or more
                         * new timeline history files from the archive,
                         * updating recoveryTargetTLI.
                         */
                        if readFile < 0 {
                            if expectedTLEs.is_null() {
                                expectedTLEs = readTimeLineHistory(recoveryTargetTLI);
                            }
                            readFile = XLogFileRead(readSegNo, receiveTLI, XLOG_FROM_STREAM, false);
                            Assert!(readFile >= 0);
                        } else {
                            /* just make sure source info is correct... */
                            readSource = XLOG_FROM_STREAM;
                            XLogReceiptSource = XLOG_FROM_STREAM;
                            return XLREAD_SUCCESS;
                        }
                        break 'case_stream;
                    }

                    /* In nonblocking mode, return rather than sleeping. */
                    if nonblocking {
                        return XLREAD_WOULDBLOCK;
                    }

                    /*
                     * Data not here yet. Check for trigger, then wait for
                     * walreceiver to wake us up when new WAL arrives.
                     */
                    if CheckForStandbyTrigger() {
                        /*
                         * Note that we don't return XLREAD_FAIL immediately
                         * here. After being triggered, we still want to
                         * replay all the WAL that was already streamed. It's
                         * in pg_wal now, so we just treat this as a failure,
                         * and the state machine will move on to replay the
                         * streamed WAL from pg_wal, and then recheck the
                         * trigger and exit replay.
                         */
                        lastSourceFailed = true;
                        break 'case_stream;
                    }

                    /*
                     * Since we have replayed everything we have received so
                     * far and are about to start waiting for more WAL, let's
                     * tell the upstream server our replay location now so
                     * that pg_stat_replication doesn't show stale
                     * information.
                     */
                    if !streaming_reply_sent {
                        WalRcvRequestApplyReply();
                        streaming_reply_sent = true;
                    }

                    /* Do any background tasks that might benefit us later. */
                    KnownAssignedTransactionIdsIdleMaintenance();

                    /* Update pg_stat_recovery_prefetch before sleeping. */
                    XLogPrefetcherComputeStats(xlogprefetcher);

                    /*
                     * Wait for more WAL to arrive, when we will be woken
                     * immediately by the WAL receiver.
                     */
                    /* (void) */
                    /* (the WaitEventIPC enumerator is converted to the uint32 parameter) */
                    WaitLatch(
                        &raw mut (*XLogRecoveryCtl).recoveryWakeupLatch,
                        WL_LATCH_SET | WL_EXIT_ON_PM_DEATH,
                        -1,
                        WAIT_EVENT_RECOVERY_WAL_STREAM as uint32,
                    );
                    ResetLatch(&raw mut (*XLogRecoveryCtl).recoveryWakeupLatch);
                }
            }

            _ => {
                /* (the XLogSource is passed as an int to %d) */
                elog!(ERROR, "unexpected WAL source %d", currentSource as c_int);
            }
        }

        /*
         * Check for recovery pause here so that we can confirm more quickly
         * that a requested pause has actually taken effect.
         */
        /* ((volatile XLogRecoveryCtlData *) XLogRecoveryCtl)->recoveryPauseState */
        if read_volatile(&raw const (*XLogRecoveryCtl).recoveryPauseState) != RECOVERY_NOT_PAUSED {
            recoveryPausesHere(false);
        }

        /*
         * This possibly-long loop needs to handle interrupts of startup
         * process.
         */
        ProcessStartupProcInterrupts();
    }

    /* return XLREAD_FAIL;  (not reached) */
}

/*
 * Determine what log level should be used to report a corrupt WAL record
 * in the current WAL page, previously read by XLogPageRead().
 *
 * 'emode' is the error mode that would be used to report a file-not-found
 * or legitimate end-of-WAL situation.   Generally, we use it as-is, but if
 * we're retrying the exact same record that we've tried previously, only
 * complain the first time to keep the noise down.  However, we only do when
 * reading from pg_wal, because we don't expect any invalid records in archive
 * or in records streamed from the primary. Files in the archive should be complete,
 * and we should never hit the end of WAL because we stop and wait for more WAL
 * to arrive before replaying it.
 *
 * NOTE: This function remembers the RecPtr value it was last called with,
 * to suppress repeated messages about the same record. Only call this when
 * you are about to ereport(), or you might cause a later message to be
 * erroneously suppressed.
 */
unsafe fn emode_for_corrupt_record(mut emode: c_int, RecPtr: XLogRecPtr) -> c_int {
    /* (InvalidXLogRecPtr, an int 0, is converted to the XLogRecPtr) */
    static mut lastComplaint: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    if readSource == XLOG_FROM_PG_WAL && emode == LOG {
        if RecPtr == lastComplaint {
            emode = DEBUG1;
        } else {
            lastComplaint = RecPtr;
        }
    }
    emode
}

/*
 * Subroutine to try to fetch and validate a prior checkpoint record.
 */
/*
 * (The parameter xlogprefetcher is xlogprefetcher_: Rust does not let it
 * shadow the static of that name.  As in the C, every use below means the
 * parameter, except the Assert, which names the static xlogreader.)
 */
unsafe fn ReadCheckpointRecord(
    xlogprefetcher_: *mut XLogPrefetcher,
    RecPtr: XLogRecPtr,
    replayTLI: TimeLineID,
) -> *mut XLogRecord {
    pg_func!(ReadCheckpointRecord);
    let record: *mut XLogRecord;
    let info: uint8;

    Assert!(!xlogreader.is_null());

    if !XRecOffIsValid(RecPtr) {
        ereport!(LOG, errmsg!("invalid checkpoint location"));
        return null_mut();
    }

    XLogPrefetcherBeginRead(xlogprefetcher_, RecPtr);
    record = ReadRecord(xlogprefetcher_, LOG, true, replayTLI);

    if record.is_null() {
        ereport!(LOG, errmsg!("invalid checkpoint record"));
        return null_mut();
    }
    /* (the uint8 field is promoted to int) */
    if (*record).xl_rmid as c_int != RM_XLOG_ID as c_int {
        ereport!(
            LOG,
            errmsg!("invalid resource manager ID in checkpoint record")
        );
        return null_mut();
    }
    /* (the int result is converted to the uint8 local) */
    info = ((*record).xl_info as c_int & !XLR_INFO_MASK) as uint8;
    if info as c_int != XLOG_CHECKPOINT_SHUTDOWN && info as c_int != XLOG_CHECKPOINT_ONLINE {
        ereport!(LOG, errmsg!("invalid xl_info in checkpoint record"));
        return null_mut();
    }
    /* (the uint32 field is converted to size_t; the sum is of constants) */
    if (*record).xl_tot_len as usize
        != SizeOfXLogRecord + SizeOfXLogRecordDataHeaderShort + size_of::<CheckPoint>()
    {
        ereport!(LOG, errmsg!("invalid length of checkpoint record"));
        return null_mut();
    }
    record
}

/*
 * Scan for new timelines that might have appeared in the archive since we
 * started recovery.
 *
 * If there are any, the function changes recovery target TLI to the latest
 * one and returns 'true'.
 */
unsafe fn rescanLatestTimeLine(replayTLI: TimeLineID, replayLSN: XLogRecPtr) -> bool {
    pg_func!(rescanLatestTimeLine);
    let newExpectedTLEs: *mut List;
    let mut found: bool;
    let mut cell: *mut ListCell;
    let newtarget: TimeLineID;
    let oldtarget: TimeLineID = recoveryTargetTLI;
    let mut currentTle: *mut TimeLineHistoryEntry = null_mut();

    newtarget = findNewestTimeLine(recoveryTargetTLI);
    if newtarget == recoveryTargetTLI {
        /* No new timelines found */
        return false;
    }

    /*
     * Determine the list of expected TLIs for the new TLI
     */

    newExpectedTLEs = readTimeLineHistory(newtarget);

    /*
     * If the current timeline is not part of the history of the new timeline,
     * we cannot proceed to it.
     */
    found = false;
    foreach!(cell, newExpectedTLEs, {
        currentTle = (*lfirst(cell)).cast::<TimeLineHistoryEntry>();

        if (*currentTle).tli == recoveryTargetTLI {
            found = true;
            break;
        }
    });
    if !found {
        ereport!(
            LOG,
            errmsg!(
                "new timeline %u is not a child of database system timeline %u",
                newtarget,
                replayTLI
            )
        );
        return false;
    }

    /*
     * The current timeline was found in the history file, but check that the
     * next timeline was forked off from it *after* the current recovery
     * location.
     */
    if (*currentTle).end < replayLSN {
        ereport!(
            LOG,
            errmsg!(
                "new timeline %u forked off current database system timeline %u before current recovery point %X/%08X",
                newtarget,
                replayTLI,
                /* LSN_FORMAT_ARGS(replayLSN) */
                (replayLSN >> 32) as uint32,
                replayLSN as uint32
            )
        );
        return false;
    }

    /* The new timeline history seems valid. Switch target */
    recoveryTargetTLI = newtarget;
    list_free_deep(expectedTLEs);
    expectedTLEs = newExpectedTLEs;

    /*
     * As in StartupXLOG(), try to ensure we have all the history files
     * between the old target and new target in pg_wal.
     */
    /* (the uint32 sum wraps as the C's) */
    restoreTimeLineHistoryFiles(oldtarget.wrapping_add(1), newtarget);

    ereport!(LOG, errmsg!("new target timeline is %u", recoveryTargetTLI));

    true
}

/*
 * Open a logfile segment for reading (during recovery).
 *
 * If source == XLOG_FROM_ARCHIVE, the segment is retrieved from archive.
 * Otherwise, it's assumed to be already available in pg_wal.
 */
unsafe fn XLogFileRead(
    segno: XLogSegNo,
    tli: TimeLineID,
    source: XLogSource,
    notfoundOk: bool,
) -> c_int {
    pg_func!(XLogFileRead);
    /* uninitialized in the C; XLogFileName() fills it */
    let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    /* uninitialized in the C; snprintf() fills it */
    let mut activitymsg: [c_char; (MAXFNAMELEN + 16) as usize] = [0; (MAXFNAMELEN + 16) as usize];
    /* uninitialized in the C; filled below */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let fd: c_int;

    XLogFileName(xlogfname.as_mut_ptr(), tli, segno, wal_segment_size);

    match source {
        XLOG_FROM_ARCHIVE => {
            /* Report recovery progress in PS display */
            snprintf!(
                activitymsg.as_mut_ptr(),
                size_of_val(&activitymsg),
                "waiting for %s",
                xlogfname.as_ptr()
            );
            set_ps_display(activitymsg.as_ptr());

            /* (the int wal_segment_size is converted to the off_t parameter) */
            if !RestoreArchivedFile(
                path.as_mut_ptr(),
                xlogfname.as_ptr(),
                c"RECOVERYXLOG".as_ptr(),
                wal_segment_size as off_t,
                InRedo,
            ) {
                return -1;
            }
        }

        XLOG_FROM_PG_WAL | XLOG_FROM_STREAM => {
            XLogFilePath(path.as_mut_ptr(), tli, segno, wal_segment_size);
        }

        _ => {
            /* (the XLogSource is passed as an int to %d) */
            elog!(ERROR, "invalid XLogFileRead source %d", source as c_int);
        }
    }

    /*
     * If the segment was fetched from archival storage, replace the existing
     * xlog segment (if any) with the archival version.
     */
    if source == XLOG_FROM_ARCHIVE {
        Assert!(!IsInstallXLogFileSegmentActive());
        KeepFileRestoredFromArchive(path.as_ptr(), xlogfname.as_ptr());

        /*
         * Set path to point at the new file in pg_wal.
         */
        /* XLOGDIR "/%s" (XLOGDIR is checked to be "pg_wal" after ShutdownWalRecovery) */
        /* (the int MAXPGPATH is converted to the size_t parameter) */
        snprintf!(
            path.as_mut_ptr(),
            MAXPGPATH as usize,
            "pg_wal/%s",
            xlogfname.as_ptr()
        );
    }

    fd = BasicOpenFile(path.as_ptr(), O_RDONLY | PG_BINARY);
    if fd >= 0 {
        /* Success! */
        curFileTLI = tli;

        /* Report recovery progress in PS display */
        snprintf!(
            activitymsg.as_mut_ptr(),
            size_of_val(&activitymsg),
            "recovering %s",
            xlogfname.as_ptr()
        );
        set_ps_display(activitymsg.as_ptr());

        /* Track source of data in assorted state variables */
        readSource = source;
        XLogReceiptSource = source;
        /* In FROM_STREAM case, caller tracks receipt time, not me */
        if source != XLOG_FROM_STREAM {
            XLogReceiptTime = GetCurrentTimestamp();
        }

        return fd;
    }
    if *errno() != ENOENT || !notfoundOk {
        /* unexpected failure? */
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }
    -1
}

/*
 * Open a logfile segment for reading (during recovery).
 *
 * This version searches for the segment with any TLI listed in expectedTLEs.
 */
unsafe fn XLogFileReadAnyTLI(segno: XLogSegNo, source: XLogSource) -> c_int {
    pg_func!(XLogFileReadAnyTLI);
    /* uninitialized in the C; XLogFilePath() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut cell: *mut ListCell;
    let mut fd: c_int;
    let tles: *mut List;

    /*
     * Loop looking for a suitable timeline ID: we might need to read any of
     * the timelines listed in expectedTLEs.
     *
     * We expect curFileTLI on entry to be the TLI of the preceding file in
     * sequence, or 0 if there was no predecessor.  We do not allow curFileTLI
     * to go backwards; this prevents us from picking up the wrong file when a
     * parent timeline extends to higher segment numbers than the child we
     * want to read.
     *
     * If we haven't read the timeline history file yet, read it now, so that
     * we know which TLIs to scan.  We don't save the list in expectedTLEs,
     * however, unless we actually find a valid segment.  That way if there is
     * neither a timeline history file nor a WAL segment in the archive, and
     * streaming replication is set up, we'll read the timeline history file
     * streamed from the primary when we start streaming, instead of
     * recovering with a dummy history generated here.
     */
    if !expectedTLEs.is_null() {
        tles = expectedTLEs;
    } else {
        tles = readTimeLineHistory(recoveryTargetTLI);
    }

    foreach!(cell, tles, {
        let hent: *mut TimeLineHistoryEntry = (*lfirst(cell)).cast::<TimeLineHistoryEntry>();
        let tli: TimeLineID = (*hent).tli;

        if tli < curFileTLI {
            break; /* don't bother looking at too-old TLIs */
        }

        /*
         * Skip scanning the timeline ID that the logfile segment to read
         * doesn't belong to
         */
        if XLogRecPtrIsValid((*hent).begin) {
            let mut beginseg: XLogSegNo = 0;

            XLByteToSeg((*hent).begin, &raw mut beginseg, wal_segment_size);

            /*
             * The logfile segment that doesn't belong to the timeline is
             * older or newer than the segment that the timeline started or
             * ended at, respectively. It's sufficient to check only the
             * starting segment of the timeline here. Since the timelines are
             * scanned in descending order in this loop, any segments newer
             * than the ending segment should belong to newer timeline and
             * have already been read before. So it's not necessary to check
             * the ending segment of the timeline here.
             */
            if segno < beginseg {
                continue;
            }
        }

        if source == XLOG_FROM_ANY || source == XLOG_FROM_ARCHIVE {
            fd = XLogFileRead(segno, tli, XLOG_FROM_ARCHIVE, true);
            if fd != -1 {
                elog!(DEBUG1, "got WAL segment from archive");
                if expectedTLEs.is_null() {
                    expectedTLEs = tles;
                }
                return fd;
            }
        }

        if source == XLOG_FROM_ANY || source == XLOG_FROM_PG_WAL {
            fd = XLogFileRead(segno, tli, XLOG_FROM_PG_WAL, true);
            if fd != -1 {
                if expectedTLEs.is_null() {
                    expectedTLEs = tles;
                }
                return fd;
            }
        }
    });

    /* Couldn't find it.  For simplicity, complain about front timeline */
    XLogFilePath(
        path.as_mut_ptr(),
        recoveryTargetTLI,
        segno,
        wal_segment_size,
    );
    *errno() = ENOENT;
    ereport!(
        DEBUG2,
        errcode_for_file_access(),
        errmsg!("could not open file \"%s\": %m", path.as_ptr())
    );
    -1
}

/*
 * Set flag to signal the walreceiver to restart.  (The startup process calls
 * this on noticing a relevant configuration change.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartupRequestWalReceiverRestart() {
    pg_func!(StartupRequestWalReceiverRestart);
    if currentSource == XLOG_FROM_STREAM && WalRcvRunning() {
        ereport!(LOG, errmsg!("WAL receiver process shutdown requested"));

        pendingWalRcvRestart = true;
    }
}

/*
 * Has a standby promotion already been triggered?
 *
 * Unlike CheckForStandbyTrigger(), this works in any process
 * that's connected to shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PromoteIsTriggered() -> bool {
    /*
     * We check shared state each time only until a standby promotion is
     * triggered. We can't trigger a promotion again, so there's no need to
     * keep checking after the shared variable has once been seen true.
     */
    if LocalPromoteIsTriggered {
        return true;
    }

    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    LocalPromoteIsTriggered = (*XLogRecoveryCtl).SharedPromoteIsTriggered;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    LocalPromoteIsTriggered
}

unsafe fn SetPromoteIsTriggered() {
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    (*XLogRecoveryCtl).SharedPromoteIsTriggered = true;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    /*
     * Mark the recovery pause state as 'not paused' because the paused state
     * ends and promotion continues if a promotion is triggered while recovery
     * is paused. Otherwise pg_get_wal_replay_pause_state() can mistakenly
     * return 'paused' while a promotion is ongoing.
     */
    SetRecoveryPause(false);

    LocalPromoteIsTriggered = true;
}

/*
 * Check whether a promote request has arrived.
 */
unsafe fn CheckForStandbyTrigger() -> bool {
    pg_func!(CheckForStandbyTrigger);
    if LocalPromoteIsTriggered {
        return true;
    }

    if IsPromoteSignaled() && CheckPromoteSignal() {
        ereport!(LOG, errmsg!("received promote request"));
        RemovePromoteSignalFiles();
        ResetPromoteSignaled();
        SetPromoteIsTriggered();
        return true;
    }

    false
}

/*
 * Remove the files signaling a standby promotion request.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemovePromoteSignalFiles() {
    unlink(PROMOTE_SIGNAL_FILE.as_ptr());
}

/*
 * Check to see if a promote request has arrived.
 */
#[allow(clippy::needless_bool)] /* the C's if/return true/return false */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPromoteSignal() -> bool {
    /* uninitialized in the C; stat() fills it */
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    if stat(PROMOTE_SIGNAL_FILE.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    false
}

/*
 * Has hot standby initialization started pg_subtrans?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RecoverySubtransInitialized() -> bool {
    let result: bool;

    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    result = (*XLogRecoveryCtl).SharedRecoverySubtransInitialized;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    result
}

/*
 * Remember that hot standby initialization has started pg_subtrans.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetRecoverySubtransInitialized() {
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    (*XLogRecoveryCtl).SharedRecoverySubtransInitialized = true;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);
}

/*
 * Wake up startup process to replay newly arrived WAL, or to notice that
 * failover has been requested.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WakeupRecovery() {
    SetLatch(&raw mut (*XLogRecoveryCtl).recoveryWakeupLatch);
}

/*
 * Schedule a walreceiver wakeup in the main recovery loop.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogRequestWalReceiverReply() {
    doRequestWalReceiverReply = true;
}

/*
 * Is HotStandby active yet? This is only important in special backends
 * since normal backends won't ever be able to connect until this returns
 * true. Postmaster knows this by way of signal, not via shared memory.
 *
 * Unlike testing standbyState, this works in any process that's connected to
 * shared memory.  (And note that standbyState alone doesn't tell the truth
 * anyway.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HotStandbyActive() -> bool {
    /*
     * We check shared state each time only until Hot Standby is active. We
     * can't de-activate Hot Standby, so there's no need to keep checking
     * after the shared variable has once been seen true.
     */
    if LocalHotStandbyActive {
        true
    } else {
        /* spinlock is essential on machines with weak memory ordering! */
        SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
        LocalHotStandbyActive = (*XLogRecoveryCtl).SharedHotStandbyActive;
        SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

        LocalHotStandbyActive
    }
}

/*
 * Like HotStandbyActive(), but to be used only in WAL replay code,
 * where we don't need to ask any other process what the state is.
 */
unsafe fn HotStandbyActiveInReplay() -> bool {
    pg_func!(HotStandbyActiveInReplay);
    Assert!(AmStartupProcess() || !IsPostmasterEnvironment);
    LocalHotStandbyActive
}

/*
 * Get latest redo apply position.
 *
 * Exported to allow WALReceiver to read the pointer directly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetXLogReplayRecPtr(replayTLI: *mut TimeLineID) -> XLogRecPtr {
    let recptr: XLogRecPtr;
    let tli: TimeLineID;

    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    recptr = (*XLogRecoveryCtl).lastReplayedEndRecPtr;
    tli = (*XLogRecoveryCtl).lastReplayedTLI;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    if !replayTLI.is_null() {
        *replayTLI = tli;
    }
    recptr
}

/*
 * Get position of last applied, or the record being applied.
 *
 * This is different from GetXLogReplayRecPtr() in that if a WAL
 * record is currently being applied, this includes that record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCurrentReplayRecPtr(replayEndTLI: *mut TimeLineID) -> XLogRecPtr {
    let recptr: XLogRecPtr;
    let tli: TimeLineID;

    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    recptr = (*XLogRecoveryCtl).replayEndRecPtr;
    tli = (*XLogRecoveryCtl).replayEndTLI;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    if !replayEndTLI.is_null() {
        *replayEndTLI = tli;
    }
    recptr
}

/*
 * Save timestamp of latest processed commit/abort record.
 *
 * We keep this in XLogRecoveryCtl, not a simple static variable, so that it can be
 * seen by processes other than the startup process.  Note in particular
 * that CreateRestartPoint is executed in the checkpointer.
 */
unsafe fn SetLatestXTime(xtime: TimestampTz) {
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    (*XLogRecoveryCtl).recoveryLastXTime = xtime;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);
}

/*
 * Fetch timestamp of latest processed commit/abort record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLatestXTime() -> TimestampTz {
    let xtime: TimestampTz;

    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    xtime = (*XLogRecoveryCtl).recoveryLastXTime;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    xtime
}

/*
 * Save timestamp of the next chunk of WAL records to apply.
 *
 * We keep this in XLogRecoveryCtl, not a simple static variable, so that it can be
 * seen by all backends.
 */
unsafe fn SetCurrentChunkStartTime(xtime: TimestampTz) {
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    (*XLogRecoveryCtl).currentChunkStartTime = xtime;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);
}

/*
 * Fetch timestamp of latest processed commit/abort record.
 * Startup process maintains an accurate local copy in XLogReceiptTime
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCurrentChunkReplayStartTime() -> TimestampTz {
    let xtime: TimestampTz;

    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    xtime = (*XLogRecoveryCtl).currentChunkStartTime;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    xtime
}

/*
 * Returns time of receipt of current chunk of XLOG data, as well as
 * whether it was received from streaming replication or from archives.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetXLogReceiptTime(rtime: *mut TimestampTz, fromStream: *mut bool) {
    pg_func!(GetXLogReceiptTime);
    /*
     * This must be executed in the startup process, since we don't export the
     * relevant state to shared memory.
     */
    Assert!(InRecovery);

    *rtime = XLogReceiptTime;
    *fromStream = XLogReceiptSource == XLOG_FROM_STREAM;
}

/*
 * Note that text field supplied is a parameter name and does not require
 * translation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RecoveryRequiresIntParameter(
    param_name: *const c_char,
    currValue: c_int,
    minValue: c_int,
) {
    pg_func!(RecoveryRequiresIntParameter);
    if currValue < minValue {
        if HotStandbyActiveInReplay() {
            let mut warned_for_promote: bool = false;

            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("hot standby is not possible because of insufficient parameter settings"),
                errdetail!(
                    "%s = %d is a lower setting than on the primary server, where its value was %d.",
                    param_name,
                    currValue,
                    minValue
                )
            );

            SetRecoveryPause(true);

            ereport!(
                LOG,
                errmsg!("recovery has paused"),
                errdetail!("If recovery is unpaused, the server will shut down."),
                errhint!(
                    "You can then restart the server after making the necessary configuration changes."
                )
            );

            while GetRecoveryPauseState() != RECOVERY_NOT_PAUSED {
                ProcessStartupProcInterrupts();

                if CheckForStandbyTrigger() {
                    if !warned_for_promote {
                        ereport!(
                            WARNING,
                            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                            errmsg!(
                                "promotion is not possible because of insufficient parameter settings"
                            ),
                            /*
                             * Repeat the detail from above so it's easy to find
                             * in the log.
                             */
                            errdetail!(
                                "%s = %d is a lower setting than on the primary server, where its value was %d.",
                                param_name,
                                currValue,
                                minValue
                            ),
                            errhint!(
                                "Restart the server after making the necessary configuration changes."
                            )
                        );
                    }
                    warned_for_promote = true;
                }

                /*
                 * If recovery pause is requested then set it paused.  While
                 * we are in the loop, user might resume and pause again so
                 * set this every time.
                 */
                ConfirmRecoveryPaused();

                /*
                 * We wait on a condition variable that will wake us as soon
                 * as the pause ends, but we use a timeout so we can check the
                 * above conditions periodically too.
                 */
                /* (the WaitEventIPC enumerator is converted to the uint32 parameter) */
                ConditionVariableTimedSleep(
                    &raw mut (*XLogRecoveryCtl).recoveryNotPausedCV,
                    1000,
                    WAIT_EVENT_RECOVERY_PAUSE as uint32,
                );
            }
            ConditionVariableCancelSleep();
        }

        ereport!(
            FATAL,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("recovery aborted because of insufficient parameter settings"),
            /* Repeat the detail from above so it's easy to find in the log. */
            errdetail!(
                "%s = %d is a lower setting than on the primary server, where its value was %d.",
                param_name,
                currValue,
                minValue
            ),
            errhint!(
                "You can restart the server after making the necessary configuration changes."
            )
        );
    }
}

/*
 * GUC check_hook for primary_slot_name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_primary_slot_name(
    newval: *mut *mut c_char,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    /* uninitialized in the C; set by ReplicationSlotValidateNameInternal() */
    let mut err_code: c_int = 0;
    let mut err_msg: *mut c_char = null_mut();
    let mut err_hint: *mut c_char = null_mut();

    if !(*newval).is_null()
        && strcmp(*newval, c"".as_ptr()) != 0
        && !ReplicationSlotValidateNameInternal(
            *newval,
            false,
            &raw mut err_code,
            &raw mut err_msg,
            &raw mut err_hint,
        )
    {
        GUC_check_errcode(err_code);
        GUC_check_errdetail!("%s", err_msg);
        if !err_hint.is_null() {
            GUC_check_errhint!("%s", err_hint);
        }
        return false;
    }

    true
}

/*
 * Recovery target settings: Only one of the several recovery_target* settings
 * may be set.  Setting a second one results in an error.  The global variable
 * recoveryTarget tracks which kind of recovery target was chosen.  Other
 * variables store the actual target value (for example a string or a xid).
 * The assign functions of the parameters check whether a competing parameter
 * was already set.  But we want to allow setting the same parameter multiple
 * times.  We also want to allow unsetting a parameter and setting a different
 * one, so we unset recoveryTarget when the parameter is set to an empty
 * string.
 *
 * XXX this code is broken by design.  Throwing an error from a GUC assign
 * hook breaks fundamental assumptions of guc.c.  So long as all the variables
 * for which this can happen are PGC_POSTMASTER, the consequences are limited,
 * since we'd just abort postmaster startup anyway.  Nonetheless it's likely
 * that we have odd behaviors such as unexpected GUC ordering dependencies.
 */

/* (pg_noreturn) */
unsafe fn error_multiple_recovery_targets() -> ! {
    pg_func!(error_multiple_recovery_targets);
    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
        errmsg!("multiple recovery targets specified"),
        errdetail!(
            "At most one of \"recovery_target\", \"recovery_target_lsn\", \"recovery_target_name\", \"recovery_target_time\", \"recovery_target_xid\" may be set."
        )
    );
}

/*
 * GUC check_hook for recovery_target
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_recovery_target(
    newval: *mut *mut c_char,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    if strcmp(*newval, c"immediate".as_ptr()) != 0 && strcmp(*newval, c"".as_ptr()) != 0 {
        GUC_check_errdetail!("The only allowed value is \"immediate\".");
        return false;
    }
    true
}

/*
 * GUC assign_hook for recovery_target
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_recovery_target(newval: *const c_char, _extra: *mut c_void) {
    if recoveryTarget != RECOVERY_TARGET_UNSET && recoveryTarget != RECOVERY_TARGET_IMMEDIATE {
        error_multiple_recovery_targets();
    }

    if !newval.is_null() && strcmp(newval, c"".as_ptr()) != 0 {
        recoveryTarget = RECOVERY_TARGET_IMMEDIATE;
    } else {
        recoveryTarget = RECOVERY_TARGET_UNSET;
    }
}

/*
 * GUC check_hook for recovery_target_lsn
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_recovery_target_lsn(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    if strcmp(*newval, c"".as_ptr()) != 0 {
        let lsn: XLogRecPtr;
        let myextra: *mut XLogRecPtr;
        /* {T_ErrorSaveContext}: the other fields are zero */
        let mut escontext: ErrorSaveContext = ErrorSaveContext {
            type_: T_ErrorSaveContext,
            error_occurred: false,
            details_wanted: false,
            error_data: null_mut(),
        };

        lsn = pg_lsn_in_safe(*newval, (&raw mut escontext).cast::<Node>());
        if escontext.error_occurred {
            return false;
        }

        myextra = guc_malloc(LOG, size_of::<XLogRecPtr>()).cast::<XLogRecPtr>();
        if myextra.is_null() {
            return false;
        }
        *myextra = lsn;
        *extra = myextra.cast::<c_void>();
    }
    true
}

/*
 * GUC assign_hook for recovery_target_lsn
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_recovery_target_lsn(newval: *const c_char, extra: *mut c_void) {
    if recoveryTarget != RECOVERY_TARGET_UNSET && recoveryTarget != RECOVERY_TARGET_LSN {
        error_multiple_recovery_targets();
    }

    if !newval.is_null() && strcmp(newval, c"".as_ptr()) != 0 {
        recoveryTarget = RECOVERY_TARGET_LSN;
        recoveryTargetLSN = *extra.cast::<XLogRecPtr>();
    } else {
        recoveryTarget = RECOVERY_TARGET_UNSET;
    }
}

/*
 * GUC check_hook for recovery_target_name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_recovery_target_name(
    newval: *mut *mut c_char,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    /* Use the value of newval directly */
    /* (the int MAXFNAMELEN is converted to size_t for the comparison) */
    if strlen(*newval) >= MAXFNAMELEN as usize {
        GUC_check_errdetail!(
            "\"%s\" is too long (maximum %d characters).",
            c"recovery_target_name".as_ptr(),
            MAXFNAMELEN - 1
        );
        return false;
    }
    true
}

/*
 * GUC assign_hook for recovery_target_name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_recovery_target_name(newval: *const c_char, _extra: *mut c_void) {
    if recoveryTarget != RECOVERY_TARGET_UNSET && recoveryTarget != RECOVERY_TARGET_NAME {
        error_multiple_recovery_targets();
    }

    if !newval.is_null() && strcmp(newval, c"".as_ptr()) != 0 {
        recoveryTarget = RECOVERY_TARGET_NAME;
        recoveryTargetName = newval;
    } else {
        recoveryTarget = RECOVERY_TARGET_UNSET;
    }
}

/*
 * GUC check_hook for recovery_target_time
 *
 * The interpretation of the recovery_target_time string can depend on the
 * time zone setting, so we need to wait until after all GUC processing is
 * done before we can do the final parsing of the string.  This check function
 * only does a parsing pass to catch syntax errors, but we store the string
 * and parse it again when we need to use it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_recovery_target_time(
    newval: *mut *mut c_char,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    if strcmp(*newval, c"".as_ptr()) != 0 {
        /* reject some special values */
        if strcmp(*newval, c"now".as_ptr()) == 0
            || strcmp(*newval, c"today".as_ptr()) == 0
            || strcmp(*newval, c"tomorrow".as_ptr()) == 0
            || strcmp(*newval, c"yesterday".as_ptr()) == 0
        {
            return false;
        }

        /*
         * parse timestamp value (see also timestamptz_in())
         */
        {
            let str: *mut c_char = *newval;
            /* uninitialized in the C; DecodeDateTime() sets it */
            let mut fsec: fsec_t = 0;
            let mut tt = MaybeUninit::<pg_tm>::uninit();
            let tm: *mut pg_tm = tt.as_mut_ptr();
            /* uninitialized in the C; DecodeDateTime() sets them */
            let mut tz: c_int = 0;
            let mut dtype: c_int = 0;
            let mut nf: c_int = 0;
            let mut dterr: c_int;
            /* uninitialized in the C; ParseDateTime() fills them */
            let mut field: [*mut c_char; MAXDATEFIELDS as usize] =
                [null_mut(); MAXDATEFIELDS as usize];
            let mut ftype: [c_int; MAXDATEFIELDS as usize] = [0; MAXDATEFIELDS as usize];
            let mut workbuf: [c_char; (MAXDATELEN + MAXDATEFIELDS) as usize] =
                [0; (MAXDATELEN + MAXDATEFIELDS) as usize];
            let mut dtextra = MaybeUninit::<DateTimeErrorExtra>::uninit();
            /* uninitialized in the C; tm2timestamp() sets it */
            let mut timestamp: TimestampTz = 0;

            dterr = ParseDateTime(
                str,
                workbuf.as_mut_ptr(),
                size_of_val(&workbuf),
                field.as_mut_ptr(),
                ftype.as_mut_ptr(),
                MAXDATEFIELDS,
                &raw mut nf,
            );
            if dterr == 0 {
                dterr = DecodeDateTime(
                    field.as_mut_ptr(),
                    ftype.as_mut_ptr(),
                    nf,
                    &raw mut dtype,
                    tm,
                    &raw mut fsec,
                    &raw mut tz,
                    dtextra.as_mut_ptr(),
                );
            }
            if dterr != 0 {
                return false;
            }
            if dtype != DTK_DATE {
                return false;
            }

            if tm2timestamp(tm, fsec, &raw mut tz, &raw mut timestamp) != 0 {
                GUC_check_errdetail!("Timestamp out of range: \"%s\".", str);
                return false;
            }
        }
    }
    true
}

/*
 * GUC assign_hook for recovery_target_time
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_recovery_target_time(newval: *const c_char, _extra: *mut c_void) {
    if recoveryTarget != RECOVERY_TARGET_UNSET && recoveryTarget != RECOVERY_TARGET_TIME {
        error_multiple_recovery_targets();
    }

    if !newval.is_null() && strcmp(newval, c"".as_ptr()) != 0 {
        recoveryTarget = RECOVERY_TARGET_TIME;
    } else {
        recoveryTarget = RECOVERY_TARGET_UNSET;
    }
}

/*
 * GUC check_hook for recovery_target_timeline
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_recovery_target_timeline(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    let rttg: RecoveryTargetTimeLineGoal;
    let myextra: *mut RecoveryTargetTimeLineGoal;

    if strcmp(*newval, c"current".as_ptr()) == 0 {
        rttg = RECOVERY_TARGET_TIMELINE_CONTROLFILE;
    } else if strcmp(*newval, c"latest".as_ptr()) == 0 {
        rttg = RECOVERY_TARGET_TIMELINE_LATEST;
    } else {
        /* uninitialized in the C; strtou64() sets it */
        let mut endp: *mut c_char = null_mut();
        let timeline: uint64;

        rttg = RECOVERY_TARGET_TIMELINE_NUMERIC;

        *errno() = 0;
        timeline = strtou64(*newval, &raw mut endp, 0);

        if *endp != b'\0' as c_char || *errno() == EINVAL || *errno() == ERANGE {
            GUC_check_errdetail!(
                "\"%s\" is not a valid number.",
                c"recovery_target_timeline".as_ptr()
            );
            return false;
        }

        /* (the uint32 PG_UINT32_MAX is converted to uint64 for the comparison) */
        if timeline < 1 || timeline > PG_UINT32_MAX as uint64 {
            GUC_check_errdetail!(
                "\"%s\" must be between %u and %u.",
                c"recovery_target_timeline".as_ptr(),
                1 as c_uint,
                PG_UINT32_MAX
            );
            return false;
        }
    }

    myextra = guc_malloc(LOG, size_of::<RecoveryTargetTimeLineGoal>())
        .cast::<RecoveryTargetTimeLineGoal>();
    if myextra.is_null() {
        return false;
    }
    *myextra = rttg;
    *extra = myextra.cast::<c_void>();

    true
}

/*
 * GUC assign_hook for recovery_target_timeline
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_recovery_target_timeline(
    newval: *const c_char,
    extra: *mut c_void,
) {
    recoveryTargetTimeLineGoal = *extra.cast::<RecoveryTargetTimeLineGoal>();
    if recoveryTargetTimeLineGoal == RECOVERY_TARGET_TIMELINE_NUMERIC {
        /* (the unsigned long result is converted to TimeLineID) */
        recoveryTargetTLIRequested = strtoul(newval, null_mut(), 0) as TimeLineID;
    } else {
        recoveryTargetTLIRequested = 0;
    }
}

/*
 * GUC check_hook for recovery_target_xid
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_recovery_target_xid(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    if strcmp(*newval, c"".as_ptr()) != 0 {
        let xid: TransactionId;
        let myextra: *mut TransactionId;
        /* uninitialized in the C; strtou64() sets it */
        let mut endp: *mut c_char = null_mut();
        let mut val: *mut c_char;

        *errno() = 0;

        /*
         * Consume leading whitespace to determine if number is negative
         */
        val = *newval;

        while isspace(*val as c_uchar as c_int) != 0 {
            val = val.add(1);
        }

        /*
         * This cast will remove the epoch, if any
         */
        xid = strtou64(val, &raw mut endp, 0) as TransactionId;

        if *endp != b'\0' as c_char
            || *errno() == EINVAL
            || *errno() == ERANGE
            || *val == b'-' as c_char
        {
            GUC_check_errdetail!(
                "\"%s\" is not a valid number.",
                c"recovery_target_xid".as_ptr()
            );
            return false;
        }

        if xid < FirstNormalTransactionId {
            GUC_check_errdetail!(
                "\"%s\" without epoch must be greater than or equal to %u.",
                c"recovery_target_xid".as_ptr(),
                FirstNormalTransactionId
            );
            return false;
        }

        myextra = guc_malloc(LOG, size_of::<TransactionId>()).cast::<TransactionId>();
        if myextra.is_null() {
            return false;
        }
        *myextra = xid;
        *extra = myextra.cast::<c_void>();
    }
    true
}

/*
 * GUC assign_hook for recovery_target_xid
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_recovery_target_xid(newval: *const c_char, extra: *mut c_void) {
    if recoveryTarget != RECOVERY_TARGET_UNSET && recoveryTarget != RECOVERY_TARGET_XID {
        error_multiple_recovery_targets();
    }

    if !newval.is_null() && strcmp(newval, c"".as_ptr()) != 0 {
        recoveryTarget = RECOVERY_TARGET_XID;
        recoveryTargetXid = *extra.cast::<TransactionId>();
    } else {
        recoveryTarget = RECOVERY_TARGET_UNSET;
    }
}
