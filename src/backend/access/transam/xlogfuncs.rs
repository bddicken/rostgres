/*-------------------------------------------------------------------------
 *
 * xlogfuncs.rs
 *
 * PostgreSQL write-ahead log manager user interface functions
 *
 * This file contains WAL control and information functions.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/xlogfuncs.rs
 *
 * Ported from xlogfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of_val;
use core::ptr::{null, null_mut};

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(pg_backup_start(_));
pg_check_decl!(pg_backup_stop(_));
pg_check_decl!(pg_switch_wal(_));
pg_check_decl!(pg_log_standby_snapshot(_));
pg_check_decl!(pg_create_restore_point(_));
pg_check_decl!(pg_current_wal_lsn(_));
pg_check_decl!(pg_current_wal_insert_lsn(_));
pg_check_decl!(pg_current_wal_flush_lsn(_));
pg_check_decl!(pg_last_wal_receive_lsn(_));
pg_check_decl!(pg_last_wal_replay_lsn(_));
pg_check_decl!(pg_walfile_name_offset(_));
pg_check_decl!(pg_walfile_name(_));
pg_check_decl!(pg_split_walfile_name(_));
pg_check_decl!(pg_wal_replay_pause(_));
pg_check_decl!(pg_wal_replay_resume(_));
pg_check_decl!(pg_is_wal_replay_paused(_));
pg_check_decl!(pg_get_wal_replay_pause_state(_));
pg_check_decl!(pg_last_xact_replay_timestamp(_));
pg_check_decl!(pg_is_in_recovery(_));
pg_check_decl!(pg_wal_lsn_diff(_));
pg_check_decl!(pg_promote(_));
pg_check_decl!(pg_stat_get_recovery(_));

/*
 * Backup-related variables.
 */
static mut backup_state: *mut BackupState = null_mut();
static mut tablespace_map: StringInfo = null_mut();

/* Session-level context for the SQL-callable backup functions */
static mut backupcontext: MemoryContext = null_mut();

/*
 * Return a string constant representing the recovery pause state. This is
 * used in system functions and views, and should *not* be translated.
 */
unsafe fn GetRecoveryPauseStateString(pause_state: RecoveryPauseState) -> *const c_char {
    let mut statestr: *const c_char = null();

    match pause_state {
        RECOVERY_NOT_PAUSED => {
            statestr = c"not paused".as_ptr();
        }
        RECOVERY_PAUSE_REQUESTED => {
            statestr = c"pause requested".as_ptr();
        }
        RECOVERY_PAUSED => {
            statestr = c"paused".as_ptr();
        }
        _ => {}
    }

    Assert!(!statestr.is_null());
    statestr
}

/*
 * pg_backup_start: set up for taking an on-line backup dump
 *
 * Essentially what this does is to create the contents required for the
 * backup_label file and the tablespace map.
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_backup_start(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_backup_start);
    let backupid: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let fast: bool = PG_GETARG_BOOL(fcinfo, 1);
    let backupidstr: *mut c_char;
    let status: SessionBackupState = get_backup_status();
    let oldcontext: MemoryContext;

    backupidstr = text_to_cstring(backupid);

    if status == SESSION_BACKUP_RUNNING {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("a backup is already in progress in this session")
        );
    }

    /*
     * backup_state and tablespace_map need to be long-lived as they are used
     * in pg_backup_stop().  These are allocated in a dedicated memory context
     * child of TopMemoryContext, deleted at the end of pg_backup_stop().  If
     * an error happens before ending the backup, memory would be leaked in
     * this context until pg_backup_start() is called again.
     */
    if backupcontext.is_null() {
        backupcontext = AllocSetContextCreate(
            TopMemoryContext,
            c"on-line backup context",
            /* ALLOCSET_START_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    } else {
        backup_state = null_mut();
        tablespace_map = null_mut();
        MemoryContextReset(backupcontext);
    }

    oldcontext = MemoryContextSwitchTo(backupcontext);
    backup_state = palloc0_object::<BackupState>();
    tablespace_map = makeStringInfo();
    MemoryContextSwitchTo(oldcontext);

    register_persistent_abort_backup_handler();
    do_pg_backup_start(backupidstr, fast, null_mut(), backup_state, tablespace_map);

    LSNGetDatum((*backup_state).startpoint)
}

/*
 * pg_backup_stop: finish taking an on-line backup.
 *
 * The first parameter (variable 'waitforarchive'), which is optional,
 * allows the user to choose if they want to wait for the WAL to be archived
 * or if we should just return as soon as the WAL record is written.
 *
 * This function stops an in-progress backup, creates backup_label contents and
 * it returns the backup stop LSN, backup_label and tablespace_map contents.
 *
 * The backup_label contains the user-supplied label string (typically this
 * would be used to tell where the backup dump will be stored), the starting
 * time, starting WAL location for the dump and so on.  It is the caller's
 * responsibility to write the backup_label and tablespace_map files in the
 * data folder that will be restored from this backup.
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_backup_stop(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_backup_stop);
    /* #define PG_BACKUP_STOP_V2_COLS 3 */
    const PG_BACKUP_STOP_V2_COLS: usize = 3;
    let mut tupdesc: TupleDesc = null_mut();
    let mut values: [Datum; PG_BACKUP_STOP_V2_COLS] = [0; PG_BACKUP_STOP_V2_COLS];
    let nulls: [bool; PG_BACKUP_STOP_V2_COLS] = [false; PG_BACKUP_STOP_V2_COLS];
    let waitforarchive: bool = PG_GETARG_BOOL(fcinfo, 0);
    let backup_label: *mut c_char;
    let status: SessionBackupState = get_backup_status();

    /* Initialize attributes information in the tuple descriptor */
    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    if status != SESSION_BACKUP_RUNNING {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("backup is not in progress"),
            errhint!("Did you call pg_backup_start()?")
        );
    }

    Assert!(!backup_state.is_null());
    Assert!(!tablespace_map.is_null());

    /* Stop the backup */
    do_pg_backup_stop(backup_state, waitforarchive);

    /* Build the contents of backup_label */
    backup_label = build_backup_content(backup_state, false);

    values[0] = LSNGetDatum((*backup_state).stoppoint);
    values[1] = CStringGetTextDatum(backup_label);
    values[2] = CStringGetTextDatum((*tablespace_map).data);

    /* Deallocate backup-related variables */
    pfree(backup_label.cast::<c_void>());

    /* Clean up the session-level state and its memory context */
    backup_state = null_mut();
    tablespace_map = null_mut();
    MemoryContextDelete(backupcontext);
    backupcontext = null_mut();

    /* Returns the record as Datum */
    HeapTupleGetDatum(heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr()))
}

/*
 * pg_switch_wal: switch to next xlog file
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_switch_wal(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_switch_wal);
    let switchpoint: XLogRecPtr;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("WAL control functions cannot be executed during recovery.")
        );
    }

    switchpoint = RequestXLogSwitch(false);

    /*
     * As a convenience, return the WAL location of the switch record
     */
    LSNGetDatum(switchpoint)
}

/*
 * pg_log_standby_snapshot: call LogStandbySnapshot()
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_log_standby_snapshot(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_log_standby_snapshot);
    let recptr: XLogRecPtr;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!(
                "%s cannot be executed during recovery.",
                c"pg_log_standby_snapshot()".as_ptr()
            )
        );
    }

    if !XLogStandbyInfoActive() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("pg_log_standby_snapshot() can only be used if \"wal_level\" >= \"replica\"")
        );
    }

    recptr = LogStandbySnapshot();

    /*
     * As a convenience, return the WAL location of the last inserted record
     */
    LSNGetDatum(recptr)
}

/*
 * pg_create_restore_point: a named point for restore
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_create_restore_point(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_create_restore_point);
    let restore_name: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let restore_name_str: *mut c_char;
    let restorepoint: XLogRecPtr;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("WAL control functions cannot be executed during recovery.")
        );
    }

    if !XLogIsNeeded() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("WAL level not sufficient for creating a restore point"),
            errhint!("\"wal_level\" must be set to \"replica\" or \"logical\" at server start.")
        );
    }

    restore_name_str = text_to_cstring(restore_name);

    /* (the int MAXFNAMELEN is converted to size_t for the comparison) */
    if strlen(restore_name_str) >= MAXFNAMELEN as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "value too long for restore point (maximum %d characters)",
                MAXFNAMELEN - 1
            )
        );
    }

    restorepoint = XLogRestorePoint(restore_name_str);

    /*
     * As a convenience, return the WAL location of the restore point record
     */
    LSNGetDatum(restorepoint)
}

/*
 * Report the current WAL write location (same format as pg_backup_start etc)
 *
 * This is useful for determining how much of WAL is visible to an external
 * archiving process.  Note that the data before this point is written out
 * to the kernel, but is not necessarily synced to disk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_current_wal_lsn(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_current_wal_lsn);
    let current_recptr: XLogRecPtr;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("WAL control functions cannot be executed during recovery.")
        );
    }

    current_recptr = GetXLogWriteRecPtr();

    LSNGetDatum(current_recptr)
}

/*
 * Report the current WAL insert location (same format as pg_backup_start etc)
 *
 * This function is mostly for debugging purposes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_current_wal_insert_lsn(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_current_wal_insert_lsn);
    let current_recptr: XLogRecPtr;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("WAL control functions cannot be executed during recovery.")
        );
    }

    current_recptr = GetXLogInsertRecPtr();

    LSNGetDatum(current_recptr)
}

/*
 * Report the current WAL flush location (same format as pg_backup_start etc)
 *
 * This function is mostly for debugging purposes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_current_wal_flush_lsn(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_current_wal_flush_lsn);
    let current_recptr: XLogRecPtr;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!("WAL control functions cannot be executed during recovery.")
        );
    }

    current_recptr = GetFlushRecPtr(null_mut());

    LSNGetDatum(current_recptr)
}

/*
 * Report the last WAL receive location (same format as pg_backup_start etc)
 *
 * This is useful for determining how much of WAL is guaranteed to be received
 * and synced to disk by walreceiver.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_last_wal_receive_lsn(fcinfo: FunctionCallInfo) -> Datum {
    let recptr: XLogRecPtr;

    recptr = GetWalRcvFlushRecPtr(null_mut(), null_mut());

    if !XLogRecPtrIsValid(recptr) {
        PG_RETURN_NULL!(fcinfo);
    }

    LSNGetDatum(recptr)
}

/*
 * Report the last WAL replay location (same format as pg_backup_start etc)
 *
 * This is useful for determining how much of WAL is visible to read-only
 * connections during recovery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_last_wal_replay_lsn(fcinfo: FunctionCallInfo) -> Datum {
    let recptr: XLogRecPtr;

    recptr = GetXLogReplayRecPtr(null_mut());

    if !XLogRecPtrIsValid(recptr) {
        PG_RETURN_NULL!(fcinfo);
    }

    LSNGetDatum(recptr)
}

/*
 * Compute an xlog file name and decimal byte offset given a WAL location,
 * such as is returned by pg_backup_stop() or pg_switch_wal().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_walfile_name_offset(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_walfile_name_offset);
    /* uninitialized in the C; XLByteToSeg() sets it */
    let mut xlogsegno: XLogSegNo = 0;
    let xrecoff: uint32;
    let locationpoint: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    /* uninitialized in the C; XLogFileName() fills it */
    let mut xlogfilename: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    /* uninitialized in the C; both elements are set below */
    let mut values: [Datum; 2] = [0; 2];
    let mut isnull: [bool; 2] = [false; 2];
    let mut resultTupleDesc: TupleDesc;
    let resultHeapTuple: HeapTuple;
    let result: Datum;

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!(
                "%s cannot be executed during recovery.",
                c"pg_walfile_name_offset()".as_ptr()
            )
        );
    }

    /*
     * Construct a tuple descriptor for the result row.  This must match this
     * function's pg_proc entry!
     */
    /* (the int type OIDs are converted to Oid, the parameter's type) */
    resultTupleDesc = CreateTemplateTupleDesc(2);
    TupleDescInitEntry(
        resultTupleDesc,
        1 as AttrNumber,
        c"file_name".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitEntry(
        resultTupleDesc,
        2 as AttrNumber,
        c"file_offset".as_ptr(),
        INT4OID as Oid,
        -1,
        0,
    );

    TupleDescFinalize(resultTupleDesc);
    resultTupleDesc = BlessTupleDesc(resultTupleDesc);

    /*
     * xlogfilename
     */
    XLByteToSeg(locationpoint, &raw mut xlogsegno, wal_segment_size);
    XLogFileName(
        xlogfilename.as_mut_ptr(),
        GetWALInsertionTimeLine(),
        xlogsegno,
        wal_segment_size,
    );

    values[0] = CStringGetTextDatum(xlogfilename.as_ptr());
    isnull[0] = false;

    /*
     * offset
     */
    /* (the uint64 offset is converted to the uint32 on assignment) */
    xrecoff = XLogSegmentOffset(locationpoint, wal_segment_size) as uint32;

    values[1] = UInt32GetDatum(xrecoff);
    isnull[1] = false;

    /*
     * Tuple jam: Having first prepared your Datums, then squash together
     */
    resultHeapTuple = heap_form_tuple(resultTupleDesc, values.as_ptr(), isnull.as_ptr());

    result = HeapTupleGetDatum(resultHeapTuple);

    result
}

/*
 * Compute an xlog file name given a WAL location,
 * such as is returned by pg_backup_stop() or pg_switch_wal().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_walfile_name(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_walfile_name);
    /* uninitialized in the C; XLByteToSeg() sets it */
    let mut xlogsegno: XLogSegNo = 0;
    let locationpoint: XLogRecPtr = PG_GETARG_LSN(fcinfo, 0);
    /* uninitialized in the C; XLogFileName() fills it */
    let mut xlogfilename: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

    if RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is in progress"),
            errhint!(
                "%s cannot be executed during recovery.",
                c"pg_walfile_name()".as_ptr()
            )
        );
    }

    XLByteToSeg(locationpoint, &raw mut xlogsegno, wal_segment_size);
    XLogFileName(
        xlogfilename.as_mut_ptr(),
        GetWALInsertionTimeLine(),
        xlogsegno,
        wal_segment_size,
    );

    PointerGetDatum(cstring_to_text(xlogfilename.as_ptr()))
}

/*
 * Extract the sequence number and the timeline ID from given a WAL file
 * name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_split_walfile_name(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_split_walfile_name);
    /* #define PG_SPLIT_WALFILE_NAME_COLS 2 */
    const PG_SPLIT_WALFILE_NAME_COLS: usize = 2;
    let fname: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    let fname_upper: *mut c_char;
    let mut p: *mut c_char;
    /* uninitialized in the C; XLogFromFileName() sets both */
    let mut tli: TimeLineID = 0;
    let mut segno: XLogSegNo = 0;
    let mut values: [Datum; PG_SPLIT_WALFILE_NAME_COLS] = [0; PG_SPLIT_WALFILE_NAME_COLS];
    let isnull: [bool; PG_SPLIT_WALFILE_NAME_COLS] = [false; PG_SPLIT_WALFILE_NAME_COLS];
    let mut tupdesc: TupleDesc = null_mut();
    let tuple: HeapTuple;
    /* uninitialized in the C; snprintf() fills it */
    let mut buf: [c_char; 256] = [0; 256];
    let result: Datum;

    fname_upper = pstrdup(fname);

    /* Capitalize WAL file name. */
    p = fname_upper;
    while *p != 0 {
        /* (the unsigned char result is converted back to char) */
        *p = pg_ascii_toupper(*p as c_uchar) as c_char;
        p = p.add(1);
    }

    if !IsXLogFileName(fname_upper) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid WAL file name \"%s\"", fname)
        );
    }

    XLogFromFileName(fname_upper, &raw mut tli, &raw mut segno, wal_segment_size);

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* Convert to numeric. */
    /* UINT64_FORMAT is "%" PRIu64 */
    snprintf!(buf.as_mut_ptr(), size_of_val(&buf), "%llu", segno);
    values[0] = DirectFunctionCall3(
        numeric_in,
        CStringGetDatum(buf.as_ptr()),
        ObjectIdGetDatum(0),
        Int32GetDatum(-1),
    );

    /* (the uint32 timeline is converted to int64) */
    values[1] = Int64GetDatum(tli as int64);

    tuple = heap_form_tuple(tupdesc, values.as_ptr(), isnull.as_ptr());
    result = HeapTupleGetDatum(tuple);

    result
    /* #undef PG_SPLIT_WALFILE_NAME_COLS */
}

/*
 * pg_wal_replay_pause - Request to pause recovery
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_wal_replay_pause(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_wal_replay_pause);
    if !RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is not in progress"),
            errhint!("Recovery control functions can only be executed during recovery.")
        );
    }

    if PromoteIsTriggered() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("standby promotion is ongoing"),
            errhint!(
                "%s cannot be executed after promotion is triggered.",
                c"pg_wal_replay_pause()".as_ptr()
            )
        );
    }

    SetRecoveryPause(true);

    /* wake up the recovery process so that it can process the pause request */
    WakeupRecovery();

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_wal_replay_resume - resume recovery now
 *
 * Permission checking for this function is managed through the normal
 * GRANT system.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_wal_replay_resume(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_wal_replay_resume);
    if !RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is not in progress"),
            errhint!("Recovery control functions can only be executed during recovery.")
        );
    }

    if PromoteIsTriggered() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("standby promotion is ongoing"),
            errhint!(
                "%s cannot be executed after promotion is triggered.",
                c"pg_wal_replay_resume()".as_ptr()
            )
        );
    }

    SetRecoveryPause(false);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_is_wal_replay_paused
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_is_wal_replay_paused(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_is_wal_replay_paused);
    if !RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is not in progress"),
            errhint!("Recovery control functions can only be executed during recovery.")
        );
    }

    BoolGetDatum(GetRecoveryPauseState() != RECOVERY_NOT_PAUSED)
}

/*
 * pg_get_wal_replay_pause_state - Returns the recovery pause state.
 *
 * Returned values:
 *
 * 'not paused' - if pause is not requested
 * 'pause requested' - if pause is requested but recovery is not yet paused
 * 'paused' - if recovery is paused
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_wal_replay_pause_state(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_wal_replay_pause_state);
    let state: RecoveryPauseState;

    if !RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is not in progress"),
            errhint!("Recovery control functions can only be executed during recovery.")
        );
    }

    state = GetRecoveryPauseState();

    /* get the recovery pause state */
    PointerGetDatum(cstring_to_text(GetRecoveryPauseStateString(state)))
}

/*
 * Returns timestamp of latest processed commit/abort record.
 *
 * When the server has been started normally without recovery the function
 * returns NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_last_xact_replay_timestamp(fcinfo: FunctionCallInfo) -> Datum {
    let xtime: TimestampTz;

    xtime = GetLatestXTime();
    if xtime == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    TimestampTzGetDatum(xtime)
}

/*
 * Returns bool with current recovery mode, a global state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_is_in_recovery(_fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(RecoveryInProgress())
}

/*
 * Compute the difference in bytes between two WAL locations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_wal_lsn_diff(fcinfo: FunctionCallInfo) -> Datum {
    let result: Datum;

    result = DirectFunctionCall2(
        pg_lsn_mi,
        PG_GETARG_DATUM(fcinfo, 0),
        PG_GETARG_DATUM(fcinfo, 1),
    );

    result
}

/*
 * Promotes a standby server.
 *
 * A result of "true" means that promotion has been completed if "wait" is
 * "true", or initiated if "wait" is false.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_promote(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_promote);
    let wait: bool = PG_GETARG_BOOL(fcinfo, 0);
    let wait_seconds: c_int = PG_GETARG_INT32(fcinfo, 1);
    let promote_file: *mut FILE;
    let end_time: TimestampTz;

    if !RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("recovery is not in progress"),
            errhint!("Recovery control functions can only be executed during recovery.")
        );
    }

    if wait_seconds <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_NUMERIC_VALUE_OUT_OF_RANGE),
            errmsg!("\"wait_seconds\" must not be negative or zero")
        );
    }

    /* create the promote signal file */
    promote_file = AllocateFile(PROMOTE_SIGNAL_FILE.as_ptr(), c"w".as_ptr());
    if promote_file.is_null() {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not create file \"%s\": %m",
                PROMOTE_SIGNAL_FILE.as_ptr()
            )
        );
    }

    if FreeFile(promote_file) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not write file \"%s\": %m",
                PROMOTE_SIGNAL_FILE.as_ptr()
            )
        );
    }

    /* signal the postmaster */
    if kill(PostmasterPid, SIGUSR1) != 0 {
        let _ = unlink(PROMOTE_SIGNAL_FILE.as_ptr());
        ereport!(
            ERROR,
            errcode(ERRCODE_SYSTEM_ERROR),
            errmsg!("failed to send signal to postmaster: %m")
        );
    }

    /* return immediately if waiting was not requested */
    if !wait {
        return BoolGetDatum(true);
    }

    /* wait for the amount of time wanted until promotion */
    /* (the int wait_seconds is converted to int64) */
    end_time = TimestampTzPlusSeconds(GetCurrentTimestamp(), wait_seconds as int64);
    while GetCurrentTimestamp() < end_time {
        let rc: c_int;

        ResetLatch(MyLatch);

        if !RecoveryInProgress() {
            return BoolGetDatum(true);
        }

        CHECK_FOR_INTERRUPTS();

        /* (the int event mask, the long timeout and the enum event are as the C converts them) */
        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_TIMEOUT | WL_POSTMASTER_DEATH,
            100 as c_long,
            WAIT_EVENT_PROMOTE,
        );

        /*
         * Emergency bailout if postmaster has died.  This is to avoid the
         * necessity for manual cleanup of all postmaster children.
         */
        if rc & WL_POSTMASTER_DEATH != 0 {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("terminating connection due to unexpected postmaster exit"),
                errcontext!("while waiting on promotion")
            );
        }
    }

    /* (the int wait_seconds is converted to the unsigned long n) */
    ereport!(
        WARNING,
        errmsg_plural!(
            "server did not promote within %d second",
            "server did not promote within %d seconds",
            wait_seconds as c_ulong,
            wait_seconds
        )
    );
    BoolGetDatum(false)
}

/*
 * pg_stat_get_recovery - returns information about WAL recovery state
 *
 * Returns NULL when not in recovery or when the caller lacks
 * pg_read_all_stats privileges; one row otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_recovery(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_stat_get_recovery);
    let mut tupdesc: TupleDesc = null_mut();
    let values: *mut Datum;
    let nulls: *mut bool;

    /* Local copies of shared state */
    let promote_triggered: bool;
    let last_replayed_read_lsn: XLogRecPtr;
    let last_replayed_end_lsn: XLogRecPtr;
    let last_replayed_tli: TimeLineID;
    let replay_end_lsn: XLogRecPtr;
    let replay_end_tli: TimeLineID;
    let recovery_last_xact_time: TimestampTz;
    let current_chunk_start_time: TimestampTz;
    let pause_state: RecoveryPauseState;

    if !RecoveryInProgress() {
        PG_RETURN_NULL!(fcinfo);
    }

    /* (the int role OID is converted to Oid) */
    if !has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_STATS as Oid) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Take a lock to ensure value consistency */
    SpinLockAcquire(&raw mut (*XLogRecoveryCtl).info_lck);
    promote_triggered = (*XLogRecoveryCtl).SharedPromoteIsTriggered;
    last_replayed_read_lsn = (*XLogRecoveryCtl).lastReplayedReadRecPtr;
    last_replayed_end_lsn = (*XLogRecoveryCtl).lastReplayedEndRecPtr;
    last_replayed_tli = (*XLogRecoveryCtl).lastReplayedTLI;
    replay_end_lsn = (*XLogRecoveryCtl).replayEndRecPtr;
    replay_end_tli = (*XLogRecoveryCtl).replayEndTLI;
    recovery_last_xact_time = (*XLogRecoveryCtl).recoveryLastXTime;
    current_chunk_start_time = (*XLogRecoveryCtl).currentChunkStartTime;
    pause_state = (*XLogRecoveryCtl).recoveryPauseState;
    SpinLockRelease(&raw mut (*XLogRecoveryCtl).info_lck);

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* (the int natts is converted to the Size count) */
    values = palloc0_array::<Datum>((*tupdesc).natts as Size);
    nulls = palloc0_array::<bool>((*tupdesc).natts as Size);

    *values.add(0) = BoolGetDatum(promote_triggered);

    if XLogRecPtrIsValid(last_replayed_read_lsn) {
        *values.add(1) = LSNGetDatum(last_replayed_read_lsn);
    } else {
        *nulls.add(1) = true;
    }

    if XLogRecPtrIsValid(last_replayed_end_lsn) {
        *values.add(2) = LSNGetDatum(last_replayed_end_lsn);
    } else {
        *nulls.add(2) = true;
    }

    /* (the uint32 timeline is converted to int32, Int32GetDatum's parameter) */
    if XLogRecPtrIsValid(last_replayed_end_lsn) {
        *values.add(3) = Int32GetDatum(last_replayed_tli as int32);
    } else {
        *nulls.add(3) = true;
    }

    if XLogRecPtrIsValid(replay_end_lsn) {
        *values.add(4) = LSNGetDatum(replay_end_lsn);
    } else {
        *nulls.add(4) = true;
    }

    if XLogRecPtrIsValid(replay_end_lsn) {
        *values.add(5) = Int32GetDatum(replay_end_tli as int32);
    } else {
        *nulls.add(5) = true;
    }

    if recovery_last_xact_time != 0 {
        *values.add(6) = TimestampTzGetDatum(recovery_last_xact_time);
    } else {
        *nulls.add(6) = true;
    }

    if current_chunk_start_time != 0 {
        *values.add(7) = TimestampTzGetDatum(current_chunk_start_time);
    } else {
        *nulls.add(7) = true;
    }

    *values.add(8) = CStringGetTextDatum(GetRecoveryPauseStateString(pause_state));

    HeapTupleGetDatum(heap_form_tuple(tupdesc, values, nulls))
}
