/*-------------------------------------------------------------------------
 *
 * xlogarchive.rs
 *		Functions for archiving WAL files and restoring from the archive.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/xlogarchive.rs
 *
 * Ported from xlogarchive.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::{ENOENT, errno, fflush, strcmp, strcpy};
use pg_sys::*;

pg_check_decl!(RestoreArchivedFile(_, _, _, _, _));
pg_check_decl!(ExecuteRecoveryCommand(_, _, _, _));
pg_check_decl!(KeepFileRestoredFromArchive(_, _));
pg_check_decl!(XLogArchiveNotify(_));
pg_check_decl!(XLogArchiveNotifySeg(_, _));
pg_check_decl!(XLogArchiveForceDone(_));
pg_check_decl!(XLogArchiveCheckDone(_));
pg_check_decl!(XLogArchiveIsBusy(_));
pg_check_decl!(XLogArchiveIsReadyOrDone(_));
pg_check_decl!(XLogArchiveIsReady(_));
pg_check_decl!(XLogArchiveCleanup(_));

/* the XLOGDIR pasted into the formats `XLOGDIR "/%s"` below */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/*
 * Attempt to retrieve the specified file from off-line archival storage.
 * If successful, fill "path" with its complete path (note that this will be
 * a temp file name that doesn't follow the normal naming convention), and
 * return true.
 *
 * If not successful, fill "path" with the name of the normal on-line file
 * (which may or may not actually exist, but we'll try to use it), and return
 * false.
 *
 * For fixed-size files, the caller may pass the expected size as an
 * additional crosscheck on successful recovery.  If the file size is not
 * known, set expectedSize = 0.
 *
 * When 'cleanupEnabled' is false, refrain from deleting any old WAL segments
 * in the archive. This is used when fetching the initial checkpoint record,
 * when we are not yet sure how far back we need the WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreArchivedFile(
    path: *mut c_char,
    xlogfname: *const c_char,
    recovername: *const c_char,
    expectedSize: off_t,
    cleanupEnabled: bool,
) -> bool {
    pg_func!(RestoreArchivedFile);
    /* uninitialized in the C; snprintf() fills it */
    let mut xlogpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let xlogRestoreCmd: *mut c_char;
    /* uninitialized in the C; XLogFileName() fills it */
    let mut lastRestartPointFname: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let rc: c_int;
    let mut stat_buf = MaybeUninit::<stat>::uninit();
    /* uninitialized in the C; XLByteToSeg() and GetOldestRestartPoint() set them */
    let mut restartSegNo: XLogSegNo = 0;
    let mut restartRedoPtr: XLogRecPtr = 0;
    let mut restartTli: TimeLineID = 0;

    /*
     * The C jumps forward to the label "not_available" from two places, and
     * falls into it at the end.  The block below runs from the top of the
     * function to the label; leaving it with "break" is the goto.
     */
    'not_available: {
        /*
         * Ignore restore_command when not in archive recovery (meaning we are in
         * crash recovery).
         */
        if !ArchiveRecoveryRequested {
            break 'not_available;
        }

        /* In standby mode, restore_command might not be supplied */
        if recoveryRestoreCommand.is_null() || strcmp(recoveryRestoreCommand, c"".as_ptr()) == 0 {
            break 'not_available;
        }

        /*
         * When doing archive recovery, we always prefer an archived log file even
         * if a file of the same name exists in XLOGDIR.  The reason is that the
         * file in XLOGDIR could be an old, un-filled or partly-filled version
         * that was copied and restored as part of backing up $PGDATA.
         *
         * We could try to optimize this slightly by checking the local copy
         * lastchange timestamp against the archived copy, but we have no API to
         * do this, nor can we guarantee that the lastchange timestamp was
         * preserved correctly when we copied to archive. Our aim is robustness,
         * so we elect not to do this.
         *
         * If we cannot obtain the log file from the archive, however, we will try
         * to use the XLOGDIR file if it exists.  This is so that we can make use
         * of log segments that weren't yet transferred to the archive.
         *
         * Notice that we don't actually overwrite any files when we copy back
         * from archive because the restore_command may inadvertently restore
         * inappropriate xlogs, or they may be corrupt, so we may wish to fallback
         * to the segments remaining in current XLOGDIR later. The
         * copy-from-archive filename is always the same, ensuring that we don't
         * run out of disk space on long recoveries.
         */
        snprintf!(
            xlogpath.as_mut_ptr(),
            MAXPGPATH as usize,
            "pg_wal/%s",
            recovername
        );

        /*
         * Make sure there is no existing file named recovername.
         */
        if stat(xlogpath.as_ptr(), stat_buf.as_mut_ptr()) != 0 {
            if *errno() != ENOENT {
                ereport!(
                    FATAL,
                    errcode_for_file_access(),
                    errmsg!("could not stat file \"%s\": %m", xlogpath.as_ptr())
                );
            }
        } else if unlink(xlogpath.as_ptr()) != 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not remove file \"%s\": %m", xlogpath.as_ptr())
            );
        }

        /*
         * Calculate the archive file cutoff point for use during log shipping
         * replication. All files earlier than this point can be deleted from the
         * archive, though there is no requirement to do so.
         *
         * If cleanup is not enabled, initialise this with the filename of
         * InvalidXLogRecPtr, which will prevent the deletion of any WAL files
         * from the archive because of the alphabetic sorting property of WAL
         * filenames.
         *
         * Once we have successfully located the redo pointer of the checkpoint
         * from which we start recovery we never request a file prior to the redo
         * pointer of the last restartpoint. When redo begins we know that we have
         * successfully located it, so there is no need for additional status
         * flags to signify the point when we can begin deleting WAL files from
         * the archive.
         */
        if cleanupEnabled {
            GetOldestRestartPoint(&raw mut restartRedoPtr, &raw mut restartTli);
            XLByteToSeg(restartRedoPtr, &raw mut restartSegNo, wal_segment_size);
            XLogFileName(
                lastRestartPointFname.as_mut_ptr(),
                restartTli,
                restartSegNo,
                wal_segment_size,
            );
            /* we shouldn't need anything earlier than last restart point */
            Assert!(strcmp(lastRestartPointFname.as_ptr(), xlogfname) <= 0);
        } else {
            XLogFileName(lastRestartPointFname.as_mut_ptr(), 0, 0, wal_segment_size);
        }

        /* Build the restore command to execute */
        xlogRestoreCmd = BuildRestoreCommand(
            recoveryRestoreCommand,
            xlogpath.as_ptr(),
            xlogfname,
            lastRestartPointFname.as_ptr(),
        );

        ereport!(
            DEBUG3,
            errmsg_internal!("executing restore command \"%s\"", xlogRestoreCmd)
        );

        fflush(null_mut());
        pgstat_report_wait_start(WAIT_EVENT_RESTORE_COMMAND);

        /*
         * PreRestoreCommand() informs the SIGTERM handler for the startup process
         * that it should proc_exit() right away.  This is done for the duration
         * of the system() call because there isn't a good way to break out while
         * it is executing.  Since we might call proc_exit() in a signal handler,
         * it is best to put any additional logic before or after the
         * PreRestoreCommand()/PostRestoreCommand() section.
         */
        PreRestoreCommand();

        /*
         * Copy xlog from archival storage to XLOGDIR
         */
        rc = system(xlogRestoreCmd);

        PostRestoreCommand();

        pgstat_report_wait_end();
        pfree(xlogRestoreCmd.cast::<c_void>());

        if rc == 0 {
            /*
             * command apparently succeeded, but let's make sure the file is
             * really there now and has the correct size.
             */
            if stat(xlogpath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
                if expectedSize > 0 && (*stat_buf.as_ptr()).st_size != expectedSize {
                    let elevel: c_int;

                    /*
                     * If we find a partial file in standby mode, we assume it's
                     * because it's just being copied to the archive, and keep
                     * trying.
                     *
                     * Otherwise treat a wrong-sized file as FATAL to ensure the
                     * DBA would notice it, but is that too strong? We could try
                     * to plow ahead with a local copy of the file ... but the
                     * problem is that there probably isn't one, and we'd
                     * incorrectly conclude we've reached the end of WAL and we're
                     * done recovering ...
                     */
                    if StandbyMode && (*stat_buf.as_ptr()).st_size < expectedSize {
                        elevel = DEBUG1;
                    } else {
                        elevel = FATAL;
                    }
                    ereport!(
                        elevel,
                        errmsg!(
                            "archive file \"%s\" has wrong size: %lld instead of %lld",
                            xlogfname,
                            (*stat_buf.as_ptr()).st_size as c_longlong,
                            expectedSize as c_longlong
                        )
                    );
                    return false;
                } else {
                    ereport!(
                        LOG,
                        errmsg!("restored log file \"%s\" from archive", xlogfname)
                    );
                    strcpy(path, xlogpath.as_ptr());
                    return true;
                }
            } else {
                /* stat failed */
                let elevel: c_int = if *errno() == ENOENT { LOG } else { FATAL };

                ereport!(
                    elevel,
                    errcode_for_file_access(),
                    errmsg!("could not stat file \"%s\": %m", xlogpath.as_ptr()),
                    errdetail!(
                        "\"restore_command\" returned a zero exit status, but stat() failed."
                    )
                );
            }
        }

        /*
         * Remember, we rollforward UNTIL the restore fails so failure here is
         * just part of the process... that makes it difficult to determine
         * whether the restore failed because there isn't an archive to restore,
         * or because the administrator has specified the restore program
         * incorrectly.  We have to assume the former.
         *
         * However, if the failure was due to any sort of signal, it's best to
         * punt and abort recovery.  (If we "return false" here, upper levels will
         * assume that recovery is complete and start up the database!) It's
         * essential to abort on child SIGINT and SIGQUIT, because per spec
         * system() ignores SIGINT and SIGQUIT while waiting; if we see one of
         * those it's a good bet we should have gotten it too.
         *
         * On SIGTERM, assume we have received a fast shutdown request, and exit
         * cleanly. It's pure chance whether we receive the SIGTERM first, or the
         * child process. If we receive it first, the signal handler will call
         * proc_exit, otherwise we do it here. If we or the child process received
         * SIGTERM for any other reason than a fast shutdown request, postmaster
         * will perform an immediate shutdown when it sees us exiting
         * unexpectedly.
         *
         * We treat hard shell errors such as "command not found" as fatal, too.
         */
        if wait_result_is_signal(rc, SIGTERM) {
            proc_exit(1);
        }

        ereport!(
            if wait_result_is_any_signal(rc, true) {
                FATAL
            } else {
                DEBUG2
            },
            errmsg!(
                "could not restore file \"%s\" from archive: %s",
                xlogfname,
                wait_result_to_str(rc)
            )
        );
    }

    /* not_available: */

    /*
     * if an archived file is not available, there might still be a version of
     * this file in XLOGDIR, so return that as the filename to open.
     *
     * In many recovery scenarios we expect this to fail also, but if so that
     * just means we've reached the end of WAL.
     */
    snprintf!(path, MAXPGPATH as usize, "pg_wal/%s", xlogfname);
    false
}

/*
 * Attempt to execute an external shell command during recovery.
 *
 * 'command' is the shell command to be executed, 'commandName' is a
 * human-readable name describing the command emitted in the logs. If
 * 'failOnSignal' is true and the command is killed by a signal, a FATAL
 * error is thrown. Otherwise a WARNING is emitted.
 *
 * This is currently used for recovery_end_command and archive_cleanup_command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecuteRecoveryCommand(
    command: *const c_char,
    commandName: *const c_char,
    failOnSignal: bool,
    wait_event_info: uint32,
) {
    pg_func!(ExecuteRecoveryCommand);
    let xlogRecoveryCmd: *mut c_char;
    /* uninitialized in the C; XLogFileName() fills it */
    let mut lastRestartPointFname: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let rc: c_int;
    /* uninitialized in the C; XLByteToSeg() and GetOldestRestartPoint() set them */
    let mut restartSegNo: XLogSegNo = 0;
    let mut restartRedoPtr: XLogRecPtr = 0;
    let mut restartTli: TimeLineID = 0;

    Assert!(!command.is_null() && !commandName.is_null());

    /*
     * Calculate the archive file cutoff point for use during log shipping
     * replication. All files earlier than this point can be deleted from the
     * archive, though there is no requirement to do so.
     */
    GetOldestRestartPoint(&raw mut restartRedoPtr, &raw mut restartTli);
    XLByteToSeg(restartRedoPtr, &raw mut restartSegNo, wal_segment_size);
    XLogFileName(
        lastRestartPointFname.as_mut_ptr(),
        restartTli,
        restartSegNo,
        wal_segment_size,
    );

    /*
     * construct the command to be executed
     */
    xlogRecoveryCmd = replace_percent_placeholders(
        command,
        commandName,
        c"r".as_ptr(),
        lastRestartPointFname.as_ptr(),
    );

    ereport!(
        DEBUG3,
        errmsg_internal!("executing %s \"%s\"", commandName, command)
    );

    /*
     * execute the constructed command
     */
    fflush(null_mut());
    pgstat_report_wait_start(wait_event_info);
    rc = system(xlogRecoveryCmd);
    pgstat_report_wait_end();

    pfree(xlogRecoveryCmd.cast::<c_void>());

    if rc != 0 {
        /*
         * If the failure was due to any sort of signal, it's best to punt and
         * abort recovery.  See comments in RestoreArchivedFile().
         */
        ereport!(
            if failOnSignal && wait_result_is_any_signal(rc, true) {
                FATAL
            } else {
                WARNING
            },
            /*------
             translator: First %s represents a postgresql.conf parameter name like
            "recovery_end_command", the 2nd is the value of that parameter, the
            third an already translated error message. */
            errmsg!(
                "%s \"%s\": %s",
                commandName,
                command,
                wait_result_to_str(rc)
            )
        );
    }
}

/*
 * A file was restored from the archive under a temporary filename (path),
 * and now we want to keep it. Rename it under the permanent filename in
 * pg_wal (xlogfname), replacing any existing file with the same name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn KeepFileRestoredFromArchive(
    path: *const c_char,
    xlogfname: *const c_char,
) {
    pg_func!(KeepFileRestoredFromArchive);
    /* uninitialized in the C; snprintf() fills it */
    let mut xlogfpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut reload: bool = false;
    let mut statbuf = MaybeUninit::<stat>::uninit();

    snprintf!(
        xlogfpath.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/%s",
        xlogfname
    );

    if stat(xlogfpath.as_ptr(), statbuf.as_mut_ptr()) == 0 {
        /* uninitialized in the C; filled below */
        let mut oldpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        /* #ifdef WIN32 */
        #[cfg(windows)]
        {
            static mut deletedcounter: c_uint = 1;

            /*
             * On Windows, if another process (e.g a walsender process) holds the
             * file open in FILE_SHARE_DELETE mode, unlink will succeed, but the
             * file will still show up in directory listing until the last handle
             * is closed, and we cannot rename the new file in its place until
             * that. To avoid that problem, rename the old file to a temporary
             * name first. Use a counter to create a unique filename, because the
             * same file might be restored from the archive multiple times, and a
             * walsender could still be holding onto an old deleted version of it.
             */
            /* deletedcounter++: the old value, then the increment (wrapping) */
            snprintf!(
                oldpath.as_mut_ptr(),
                MAXPGPATH as usize,
                "%s.deleted%u",
                xlogfpath.as_ptr(),
                {
                    let v: c_uint = deletedcounter;
                    deletedcounter = deletedcounter.wrapping_add(1);
                    v
                }
            );
            if rename(xlogfpath.as_ptr(), oldpath.as_ptr()) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not rename file \"%s\" to \"%s\": %m",
                        xlogfpath.as_ptr(),
                        oldpath.as_ptr()
                    )
                );
            }
        }
        /* #else */
        #[cfg(not(windows))]
        {
            /* same-size buffers, so this never truncates */
            /* (the int MAXPGPATH is converted to size_t, whose binding differs by platform) */
            strlcpy(oldpath.as_mut_ptr(), xlogfpath.as_ptr(), MAXPGPATH as _);
        }
        /* #endif */
        if unlink(oldpath.as_ptr()) != 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not remove file \"%s\": %m", xlogfpath.as_ptr())
            );
        }
        reload = true;
    }

    durable_rename(path, xlogfpath.as_ptr(), ERROR);

    /*
     * Create .done file forcibly to prevent the restored segment from being
     * archived again later.
     */
    /* (the enum constant is converted to int for the comparison) */
    if XLogArchiveMode != ARCHIVE_MODE_ALWAYS as c_int {
        XLogArchiveForceDone(xlogfname);
    } else {
        XLogArchiveNotify(xlogfname);
    }

    /*
     * If the existing file was replaced, since walsenders might have it open,
     * request them to reload a currently-open segment. This is only required
     * for WAL segments, walsenders don't hold other files open, but there's
     * no harm in doing this too often, and we don't know what kind of a file
     * we're dealing with here.
     */
    if reload {
        WalSndRqstFileReload();
    }

    /*
     * Signal walsender that new WAL has arrived. Again, this isn't necessary
     * if we restored something other than a WAL segment, but it does no harm
     * either.
     */
    WalSndWakeup(true, false);
}

/*
 * XLogArchiveNotify
 *
 * Create an archive notification file
 *
 * The name of the notification file is the message that will be picked up
 * by the archiver, e.g. we write 0000000100000001000000C6.ready
 * and the archiver then knows to archive XLOGDIR/0000000100000001000000C6,
 * then when complete, rename it to 0000000100000001000000C6.done
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogArchiveNotify(xlog: *const c_char) {
    pg_func!(XLogArchiveNotify);
    /* uninitialized in the C; StatusFilePath() fills it */
    let mut archiveStatusPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let fd: *mut FILE;

    /* insert an otherwise empty file called <XLOG>.ready */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".ready".as_ptr());
    fd = AllocateFile(archiveStatusPath.as_ptr(), c"w".as_ptr());
    if fd.is_null() {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not create archive status file \"%s\": %m",
                archiveStatusPath.as_ptr()
            )
        );
        return;
    }
    if FreeFile(fd) != 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not write archive status file \"%s\": %m",
                archiveStatusPath.as_ptr()
            )
        );
        return;
    }

    /*
     * Timeline history files are given the highest archival priority to lower
     * the chance that a promoted standby will choose a timeline that is
     * already in use.  However, the archiver ordinarily tries to gather
     * multiple files to archive from each scan of the archive_status
     * directory, which means that newly created timeline history files could
     * be left unarchived for a while.  To ensure that the archiver picks up
     * timeline history files as soon as possible, we force the archiver to
     * scan the archive_status directory the next time it looks for a file to
     * archive.
     */
    if IsTLHistoryFileName(xlog) {
        PgArchForceDirScan();
    }

    /* Notify archiver that it's got something to do */
    if IsUnderPostmaster {
        PgArchWakeup();
    }
}

/*
 * Convenience routine to notify using segment number representation of filename
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogArchiveNotifySeg(segno: XLogSegNo, tli: TimeLineID) {
    /* uninitialized in the C; XLogFileName() fills it */
    let mut xlog: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

    Assert!(tli != 0);

    XLogFileName(xlog.as_mut_ptr(), tli, segno, wal_segment_size);
    XLogArchiveNotify(xlog.as_ptr());
}

/*
 * XLogArchiveForceDone
 *
 * Emit notification forcibly that an XLOG segment file has been successfully
 * archived, by creating <XLOG>.done regardless of whether <XLOG>.ready
 * exists or not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogArchiveForceDone(xlog: *const c_char) {
    pg_func!(XLogArchiveForceDone);
    /* uninitialized in the C; StatusFilePath() fills both */
    let mut archiveReady: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut archiveDone: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut stat_buf = MaybeUninit::<stat>::uninit();
    let fd: *mut FILE;

    /* Exit if already known done */
    StatusFilePath(archiveDone.as_mut_ptr(), xlog, c".done".as_ptr());
    if stat(archiveDone.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return;
    }

    /* If .ready exists, rename it to .done */
    StatusFilePath(archiveReady.as_mut_ptr(), xlog, c".ready".as_ptr());
    if stat(archiveReady.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        let _ = durable_rename(archiveReady.as_ptr(), archiveDone.as_ptr(), WARNING);
        return;
    }

    /* insert an otherwise empty file called <XLOG>.done */
    fd = AllocateFile(archiveDone.as_ptr(), c"w".as_ptr());
    if fd.is_null() {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not create archive status file \"%s\": %m",
                archiveDone.as_ptr()
            )
        );
        return;
    }
    if FreeFile(fd) != 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not write archive status file \"%s\": %m",
                archiveDone.as_ptr()
            )
        );
    }
}

/*
 * XLogArchiveCheckDone
 *
 * This is called when we are ready to delete or recycle an old XLOG segment
 * file or backup history file.  If it is okay to delete it then return true.
 * If it is not time to delete it, make sure a .ready file exists, and return
 * false.
 *
 * If <XLOG>.done exists, then return true; else if <XLOG>.ready exists,
 * then return false; else create <XLOG>.ready and return false.
 *
 * The reason we do things this way is so that if the original attempt to
 * create <XLOG>.ready fails, we'll retry during subsequent checkpoints.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogArchiveCheckDone(xlog: *const c_char) -> bool {
    /* uninitialized in the C; StatusFilePath() fills it */
    let mut archiveStatusPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    /* The file is always deletable if archive_mode is "off". */
    if !XLogArchivingActive() {
        return true;
    }

    /*
     * During archive recovery, the file is deletable if archive_mode is not
     * "always".
     */
    if !XLogArchivingAlways() && GetRecoveryState() == RECOVERY_STATE_ARCHIVE {
        return true;
    }

    /*
     * At this point of the logic, note that we are either a primary with
     * archive_mode set to "on" or "always", or a standby with archive_mode
     * set to "always".
     */

    /* First check for .done --- this means archiver is done with it */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".done".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    /* check for .ready --- this means archiver is still busy with it */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".ready".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return false;
    }

    /* Race condition --- maybe archiver just finished, so recheck */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".done".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    /* Retry creation of the .ready file */
    XLogArchiveNotify(xlog);
    false
}

/*
 * XLogArchiveIsBusy
 *
 * Check to see if an XLOG segment file is still unarchived.
 * This is almost but not quite the inverse of XLogArchiveCheckDone: in
 * the first place we aren't chartered to recreate the .ready file, and
 * in the second place we should consider that if the file is already gone
 * then it's not busy.  (This check is needed to handle the race condition
 * that a checkpoint already deleted the no-longer-needed file.)
 */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return false; return true; */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogArchiveIsBusy(xlog: *const c_char) -> bool {
    /* uninitialized in the C; StatusFilePath() fills it */
    let mut archiveStatusPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    /* First check for .done --- this means archiver is done with it */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".done".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return false;
    }

    /* check for .ready --- this means archiver is still busy with it */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".ready".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    /* Race condition --- maybe archiver just finished, so recheck */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".done".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return false;
    }

    /*
     * Check to see if the WAL file has been removed by checkpoint, which
     * implies it has already been archived, and explains why we can't see a
     * status file for it.
     */
    snprintf!(
        archiveStatusPath.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/%s",
        xlog
    );
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) != 0 && *errno() == ENOENT {
        return false;
    }

    true
}

/*
 * XLogArchiveIsReadyOrDone
 *
 * Check to see if an XLOG segment file has a .ready or .done file.
 * This is similar to XLogArchiveIsBusy(), but returns true if the file
 * is already archived or is about to be archived.
 *
 * This is currently only used at recovery.  During normal operation this
 * would be racy: the file might get removed or marked with .ready as we're
 * checking it, or immediately after we return.
 */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogArchiveIsReadyOrDone(xlog: *const c_char) -> bool {
    /* uninitialized in the C; StatusFilePath() fills it */
    let mut archiveStatusPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    /* First check for .done --- this means archiver is done with it */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".done".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    /* check for .ready --- this means archiver is still busy with it */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".ready".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    /* Race condition --- maybe archiver just finished, so recheck */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".done".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    false
}

/*
 * XLogArchiveIsReady
 *
 * Check to see if an XLOG segment file has an archive notification (.ready)
 * file.
 */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogArchiveIsReady(xlog: *const c_char) -> bool {
    /* uninitialized in the C; StatusFilePath() fills it */
    let mut archiveStatusPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".ready".as_ptr());
    if stat(archiveStatusPath.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    false
}

/*
 * XLogArchiveCleanup
 *
 * Cleanup archive notification file(s) for a particular xlog segment
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn XLogArchiveCleanup(xlog: *const c_char) {
    /* uninitialized in the C; StatusFilePath() fills it */
    let mut archiveStatusPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    /* Remove the .done file */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".done".as_ptr());
    unlink(archiveStatusPath.as_ptr());
    /* should we complain about failure? */

    /* Remove the .ready file if present --- normally it shouldn't be */
    StatusFilePath(archiveStatusPath.as_mut_ptr(), xlog, c".ready".as_ptr());
    unlink(archiveStatusPath.as_ptr());
    /* should we complain about failure? */
}
