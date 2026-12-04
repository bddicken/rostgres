/*-------------------------------------------------------------------------
 *
 * xlogbackup.rs
 *		Internal routines for base backups.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *      src/backend/access/transam/xlogbackup.rs
 *
 * Ported from xlogbackup.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of_val};

use pg_sys::*;

pg_check_decl!(build_backup_content(_, _));

/*
 * Build contents for backup_label or backup history file.
 *
 * When ishistoryfile is true, it creates the contents for a backup history
 * file, otherwise it creates contents for a backup_label file.
 *
 * Returns the result generated as a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_backup_content(
    state: *mut BackupState,
    ishistoryfile: bool,
) -> *mut c_char {
    /* uninitialized in the C; pg_strftime and XLogFileName fill them */
    let mut startstrbuf: [c_char; 128] = [0; 128];
    let mut startxlogfile: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize]; /* backup start WAL file */
    let mut startsegno: XLogSegNo = 0; /* uninitialized in the C; set by XLByteToSeg */
    let mut result = MaybeUninit::<StringInfoData>::uninit();

    Assert!(!state.is_null());

    initStringInfo(result.as_mut_ptr());

    /* Use the log timezone here, not the session timezone */
    pg_strftime(
        startstrbuf.as_mut_ptr(),
        size_of_val(&startstrbuf),
        c"%Y-%m-%d %H:%M:%S %Z".as_ptr(),
        pg_localtime(&raw const (*state).starttime, log_timezone),
    );

    XLByteToSeg((*state).startpoint, &raw mut startsegno, wal_segment_size);
    XLogFileName(
        startxlogfile.as_mut_ptr(),
        (*state).starttli,
        startsegno,
        wal_segment_size,
    );
    appendStringInfo!(
        result.as_mut_ptr(),
        "START WAL LOCATION: %X/%08X (file %s)\n",
        /* LSN_FORMAT_ARGS(state->startpoint) */
        ((*state).startpoint >> 32) as uint32,
        (*state).startpoint as uint32,
        startxlogfile.as_ptr()
    );

    if ishistoryfile {
        /* uninitialized in the C; XLogFileName fills it */
        let mut stopxlogfile: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize]; /* backup stop WAL file */
        let mut stopsegno: XLogSegNo = 0; /* uninitialized in the C; set by XLByteToSeg */

        XLByteToSeg((*state).stoppoint, &raw mut stopsegno, wal_segment_size);
        XLogFileName(
            stopxlogfile.as_mut_ptr(),
            (*state).stoptli,
            stopsegno,
            wal_segment_size,
        );
        appendStringInfo!(
            result.as_mut_ptr(),
            "STOP WAL LOCATION: %X/%08X (file %s)\n",
            /* LSN_FORMAT_ARGS(state->stoppoint) */
            ((*state).stoppoint >> 32) as uint32,
            (*state).stoppoint as uint32,
            stopxlogfile.as_ptr()
        );
    }

    appendStringInfo!(
        result.as_mut_ptr(),
        "CHECKPOINT LOCATION: %X/%08X\n",
        /* LSN_FORMAT_ARGS(state->checkpointloc) */
        ((*state).checkpointloc >> 32) as uint32,
        (*state).checkpointloc as uint32
    );
    appendStringInfoString(result.as_mut_ptr(), c"BACKUP METHOD: streamed\n".as_ptr());
    appendStringInfo!(
        result.as_mut_ptr(),
        "BACKUP FROM: %s\n",
        if (*state).started_in_recovery {
            c"standby".as_ptr()
        } else {
            c"primary".as_ptr()
        }
    );
    appendStringInfo!(
        result.as_mut_ptr(),
        "START TIME: %s\n",
        startstrbuf.as_ptr()
    );
    appendStringInfo!(
        result.as_mut_ptr(),
        "LABEL: %s\n",
        (&raw const (*state).name).cast::<c_char>()
    );
    appendStringInfo!(
        result.as_mut_ptr(),
        "START TIMELINE: %u\n",
        (*state).starttli
    );

    if ishistoryfile {
        /* uninitialized in the C; pg_strftime fills it */
        let mut stopstrfbuf: [c_char; 128] = [0; 128];

        /* Use the log timezone here, not the session timezone */
        pg_strftime(
            stopstrfbuf.as_mut_ptr(),
            size_of_val(&stopstrfbuf),
            c"%Y-%m-%d %H:%M:%S %Z".as_ptr(),
            pg_localtime(&raw const (*state).stoptime, log_timezone),
        );

        appendStringInfo!(result.as_mut_ptr(), "STOP TIME: %s\n", stopstrfbuf.as_ptr());
        appendStringInfo!(result.as_mut_ptr(), "STOP TIMELINE: %u\n", (*state).stoptli);
    }

    /* either both istartpoint and istarttli should be set, or neither */
    Assert!(XLogRecPtrIsValid((*state).istartpoint) == ((*state).istarttli != 0));
    if XLogRecPtrIsValid((*state).istartpoint) {
        appendStringInfo!(
            result.as_mut_ptr(),
            "INCREMENTAL FROM LSN: %X/%08X\n",
            /* LSN_FORMAT_ARGS(state->istartpoint) */
            ((*state).istartpoint >> 32) as uint32,
            (*state).istartpoint as uint32
        );
        appendStringInfo!(
            result.as_mut_ptr(),
            "INCREMENTAL FROM TLI: %u\n",
            (*state).istarttli
        );
    }

    (*result.as_mut_ptr()).data
}
