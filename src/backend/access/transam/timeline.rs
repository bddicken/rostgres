/*-------------------------------------------------------------------------
 *
 * timeline.rs
 *		Functions for reading and writing timeline history files.
 *
 * A timeline history file lists the timeline changes of the timeline, in
 * a simple text format. They are archived along with the WAL segments.
 *
 * The files are named like "<tli>.history". For example, if the database
 * starts up and switches to timeline 5, the timeline history file would be
 * called "00000005.history".
 *
 * Each line in the file represents a timeline switch:
 *
 * <parentTLI> <switchpoint> <reason>
 *
 *	parentTLI	ID of the parent timeline
 *	switchpoint XLogRecPtr of the WAL location where the switch happened
 *	reason		human-readable explanation of why the timeline was changed
 *
 * The fields are separated by tabs. Lines beginning with # are comments, and
 * are ignored. Empty lines are also ignored.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/access/transam/timeline.rs
 *
 * Ported from timeline.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of_val;

use pg_sys::libc::{ENOENT, ENOSPC, errno, isspace, strlen};
use pg_sys::*;

pg_check_decl!(restoreTimeLineHistoryFiles(_, _));
pg_check_decl!(readTimeLineHistory(_));
pg_check_decl!(existsTimeLineHistory(_));
pg_check_decl!(findNewestTimeLine(_));
pg_check_decl!(writeTimeLineHistory(_, _, _, _));
pg_check_decl!(writeTimeLineHistoryFile(_, _, _));
pg_check_decl!(tliInHistory(_, _));
pg_check_decl!(tliOfPointInHistory(_, _));
pg_check_decl!(tliSwitchPoint(_, _, _));

/* the XLOGDIR pasted into the "/xlogtemp.%d" formats below */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/*
 * Copies all timeline history files with id's between 'begin' and 'end'
 * from archive to pg_wal.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn restoreTimeLineHistoryFiles(begin: TimeLineID, end: TimeLineID) {
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut histfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut tli: TimeLineID;

    tli = begin;
    while tli < end {
        if tli == 1 {
            tli += 1;
            continue;
        }

        TLHistoryFileName(histfname.as_mut_ptr(), tli);
        if RestoreArchivedFile(
            path.as_mut_ptr(),
            histfname.as_ptr(),
            c"RECOVERYHISTORY".as_ptr(),
            0,
            false,
        ) {
            KeepFileRestoredFromArchive(path.as_ptr(), histfname.as_ptr());
        }
        tli += 1;
    }
}

/*
 * Try to read a timeline's history file.
 *
 * If successful, return the list of component TLIs (the given TLI followed by
 * its ancestor TLIs).  If we can't find the history file, assume that the
 * timeline has no parents, and return a list of just the specified timeline
 * ID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn readTimeLineHistory(targetTLI: TimeLineID) -> *mut List {
    pg_func!(readTimeLineHistory);
    let mut result: *mut List;
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut histfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let fd: *mut FILE;
    let mut entry: *mut TimeLineHistoryEntry;
    let mut lasttli: TimeLineID = 0;
    let mut prevend: XLogRecPtr;
    let mut fromArchive: bool = false;

    /* Timeline 1 does not have a history file, so no need to check */
    if targetTLI == 1 {
        entry = palloc_object::<TimeLineHistoryEntry>();
        (*entry).tli = targetTLI;
        /* entry->begin = entry->end = InvalidXLogRecPtr; */
        (*entry).end = InvalidXLogRecPtr as XLogRecPtr;
        (*entry).begin = (*entry).end;
        return list_make1(entry);
    }

    if ArchiveRecoveryRequested {
        TLHistoryFileName(histfname.as_mut_ptr(), targetTLI);
        fromArchive = RestoreArchivedFile(
            path.as_mut_ptr(),
            histfname.as_ptr(),
            c"RECOVERYHISTORY".as_ptr(),
            0,
            false,
        );
    } else {
        TLHistoryFilePath(path.as_mut_ptr(), targetTLI);
    }

    fd = AllocateFile(path.as_ptr(), c"r".as_ptr());
    if fd.is_null() {
        if *errno() != ENOENT {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", path.as_ptr())
            );
        }
        /* Not there, so assume no parents */
        entry = palloc_object::<TimeLineHistoryEntry>();
        (*entry).tli = targetTLI;
        /* entry->begin = entry->end = InvalidXLogRecPtr; */
        (*entry).end = InvalidXLogRecPtr as XLogRecPtr;
        (*entry).begin = (*entry).end;
        return list_make1(entry);
    }

    result = NIL;

    /*
     * Parse the file...
     */
    prevend = InvalidXLogRecPtr as XLogRecPtr;
    loop {
        let mut fline: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
        let res: *mut c_char;
        let mut ptr: *mut c_char;
        let mut tli: TimeLineID = 0; /* uninitialized in the C; set by sscanf */
        let mut switchpoint_hi: uint32 = 0; /* uninitialized in the C; set by sscanf */
        let mut switchpoint_lo: uint32 = 0; /* uninitialized in the C; set by sscanf */
        let nfields: c_int;

        pgstat_report_wait_start(WAIT_EVENT_TIMELINE_HISTORY_READ as uint32);
        /* (sizeof(fline), a size_t, is converted to the int parameter) */
        res = fgets(fline.as_mut_ptr(), size_of_val(&fline) as c_int, fd);
        pgstat_report_wait_end();
        if res.is_null() {
            if ferror(fd) != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not read file \"%s\": %m", path.as_ptr())
                );
            }

            break;
        }

        /* skip leading whitespace and check for # comment */
        ptr = fline.as_mut_ptr();
        while *ptr != 0 {
            if isspace(*ptr as c_uchar as c_int) == 0 {
                break;
            }
            ptr = ptr.add(1);
        }
        if *ptr == b'\0' as c_char || *ptr == b'#' as c_char {
            continue;
        }

        nfields = sscanf(
            fline.as_ptr(),
            c"%u\t%X/%08X".as_ptr(),
            &raw mut tli,
            &raw mut switchpoint_hi,
            &raw mut switchpoint_lo,
        );

        if nfields < 1 {
            /* expect a numeric timeline ID as first field of line */
            ereport!(
                FATAL,
                errmsg!("syntax error in history file: %s", fline.as_ptr()),
                errhint!("Expected a numeric timeline ID.")
            );
        }
        if nfields != 3 {
            ereport!(
                FATAL,
                errmsg!("syntax error in history file: %s", fline.as_ptr()),
                errhint!("Expected a write-ahead log switchpoint location.")
            );
        }

        if !result.is_null() && tli <= lasttli {
            ereport!(
                FATAL,
                errmsg!("invalid data in history file: %s", fline.as_ptr()),
                errhint!("Timeline IDs must be in increasing sequence.")
            );
        }

        lasttli = tli;

        entry = palloc_object::<TimeLineHistoryEntry>();
        (*entry).tli = tli;
        (*entry).begin = prevend;
        (*entry).end = ((switchpoint_hi as uint64) << 32) | (switchpoint_lo as uint64);
        prevend = (*entry).end;

        /* Build list with newest item first */
        result = lcons(entry.cast::<c_void>(), result);

        /* we ignore the remainder of each line */
    }

    FreeFile(fd);

    if !result.is_null() && targetTLI <= lasttli {
        ereport!(
            FATAL,
            errmsg!("invalid data in history file \"%s\"", path.as_ptr()),
            errhint!("Timeline IDs must be less than child timeline's ID.")
        );
    }

    /*
     * Create one more entry for the "tip" of the timeline, which has no entry
     * in the history file.
     */
    entry = palloc_object::<TimeLineHistoryEntry>();
    (*entry).tli = targetTLI;
    (*entry).begin = prevend;
    (*entry).end = InvalidXLogRecPtr as XLogRecPtr;

    result = lcons(entry.cast::<c_void>(), result);

    /*
     * If the history file was fetched from archive, save it in pg_wal for
     * future reference.
     */
    if fromArchive {
        KeepFileRestoredFromArchive(path.as_ptr(), histfname.as_ptr());
    }

    result
}

/*
 * Probe whether a timeline history file exists for the given timeline ID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn existsTimeLineHistory(probeTLI: TimeLineID) -> bool {
    pg_func!(existsTimeLineHistory);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut histfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let fd: *mut FILE;

    /* Timeline 1 does not have a history file, so no need to check */
    if probeTLI == 1 {
        return false;
    }

    if ArchiveRecoveryRequested {
        TLHistoryFileName(histfname.as_mut_ptr(), probeTLI);
        RestoreArchivedFile(
            path.as_mut_ptr(),
            histfname.as_ptr(),
            c"RECOVERYHISTORY".as_ptr(),
            0,
            false,
        );
    } else {
        TLHistoryFilePath(path.as_mut_ptr(), probeTLI);
    }

    fd = AllocateFile(path.as_ptr(), c"r".as_ptr());
    if !fd.is_null() {
        FreeFile(fd);
        true
    } else {
        if *errno() != ENOENT {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", path.as_ptr())
            );
        }
        false
    }
}

/*
 * Find the newest existing timeline, assuming that startTLI exists.
 *
 * Note: while this is somewhat heuristic, it does positively guarantee
 * that (result + 1) is not a known timeline, and therefore it should
 * be safe to assign that ID to a new timeline.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn findNewestTimeLine(startTLI: TimeLineID) -> TimeLineID {
    let mut newestTLI: TimeLineID;
    let mut probeTLI: TimeLineID;

    /*
     * The algorithm is just to probe for the existence of timeline history
     * files.  XXX is it useful to allow gaps in the sequence?
     */
    newestTLI = startTLI;

    /* (the uint32 TimeLineID arithmetic wraps, as in the C) */
    probeTLI = startTLI.wrapping_add(1);
    loop {
        if existsTimeLineHistory(probeTLI) {
            newestTLI = probeTLI; /* probeTLI exists */
        } else {
            /* doesn't exist, assume we're done */
            break;
        }
        probeTLI = probeTLI.wrapping_add(1);
    }

    newestTLI
}

/*
 * Create a new timeline history file.
 *
 *	newTLI: ID of the new timeline
 *	parentTLI: ID of its immediate parent
 *	switchpoint: WAL location where the system switched to the new timeline
 *	reason: human-readable explanation of why the timeline was switched
 *
 * Currently this is only used at the end recovery, and so there are no locking
 * considerations.  But we should be just as tense as XLogFileInit to avoid
 * emplacing a bogus file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn writeTimeLineHistory(
    newTLI: TimeLineID,
    parentTLI: TimeLineID,
    switchpoint: XLogRecPtr,
    reason: *mut c_char,
) {
    pg_func!(writeTimeLineHistory);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut histfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut buffer: [c_char; BLCKSZ as usize] = [0; BLCKSZ as usize];
    let srcfd: c_int;
    let fd: c_int;
    let mut nbytes: c_int;

    Assert!(newTLI > parentTLI); /* else bad selection of newTLI */

    /*
     * Write into a temp file name.
     */
    snprintf!(
        tmppath.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/xlogtemp.%d",
        getpid() as c_int
    );

    unlink(tmppath.as_ptr());

    /* do not use get_sync_bit() here --- want to fsync only at end of fill */
    fd = OpenTransientFile(tmppath.as_ptr(), O_RDWR | O_CREAT | O_EXCL);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tmppath.as_ptr())
        );
    }

    /*
     * If a history file exists for the parent, copy it verbatim
     */
    if ArchiveRecoveryRequested {
        TLHistoryFileName(histfname.as_mut_ptr(), parentTLI);
        RestoreArchivedFile(
            path.as_mut_ptr(),
            histfname.as_ptr(),
            c"RECOVERYHISTORY".as_ptr(),
            0,
            false,
        );
    } else {
        TLHistoryFilePath(path.as_mut_ptr(), parentTLI);
    }

    srcfd = OpenTransientFile(path.as_ptr(), O_RDONLY);
    if srcfd < 0 {
        if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", path.as_ptr())
            );
        }
        /* Not there, so assume parent has no parents */
    } else {
        loop {
            *errno() = 0;
            pgstat_report_wait_start(WAIT_EVENT_TIMELINE_HISTORY_READ as uint32);
            nbytes = read(
                srcfd,
                buffer.as_mut_ptr().cast::<c_void>(),
                size_of_val(&buffer),
            ) as c_int;
            pgstat_report_wait_end();
            if nbytes < 0 || *errno() != 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not read file \"%s\": %m", path.as_ptr())
                );
            }
            if nbytes == 0 {
                break;
            }
            *errno() = 0;
            pgstat_report_wait_start(WAIT_EVENT_TIMELINE_HISTORY_WRITE as uint32);
            /* (the int nbytes, 1 to BLCKSZ here, is converted to size_t) */
            if write(fd, buffer.as_ptr().cast::<c_void>(), nbytes as usize) as c_int != nbytes {
                let save_errno: c_int = *errno();

                /*
                 * If we fail to make the file, delete it to release disk
                 * space
                 */
                unlink(tmppath.as_ptr());

                /*
                 * if write didn't set errno, assume problem is no disk space
                 */
                *errno() = if save_errno != 0 { save_errno } else { ENOSPC };

                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not write to file \"%s\": %m", tmppath.as_ptr())
                );
            }
            pgstat_report_wait_end();
        }

        if CloseTransientFile(srcfd) != 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not close file \"%s\": %m", path.as_ptr())
            );
        }
    }

    /*
     * Append one line with the details of this timeline split.
     *
     * If we did have a parent file, insert an extra newline just in case the
     * parent file failed to end with one.
     */
    snprintf!(
        buffer.as_mut_ptr(),
        size_of_val(&buffer),
        "%s%u\t%X/%08X\t%s\n",
        if srcfd < 0 {
            c"".as_ptr()
        } else {
            c"\n".as_ptr()
        },
        parentTLI,
        /* LSN_FORMAT_ARGS(switchpoint) */
        (switchpoint >> 32) as uint32,
        switchpoint as uint32,
        reason
    );

    /* (the size_t, below BLCKSZ, is converted to int) */
    nbytes = strlen(buffer.as_ptr()) as c_int;
    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_TIMELINE_HISTORY_WRITE as uint32);
    /* (the int nbytes, 0 to BLCKSZ - 1, is converted to size_t) */
    if write(fd, buffer.as_ptr().cast::<c_void>(), nbytes as usize) as c_int != nbytes {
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

    pgstat_report_wait_start(WAIT_EVENT_TIMELINE_HISTORY_SYNC as uint32);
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

    /*
     * Now move the completed history file into place with its final name.
     */
    TLHistoryFilePath(path.as_mut_ptr(), newTLI);
    Assert!(access(path.as_ptr(), F_OK) != 0 && *errno() == ENOENT);
    durable_rename(tmppath.as_ptr(), path.as_ptr(), ERROR);

    /* The history file can be archived immediately. */
    if XLogArchivingActive() {
        TLHistoryFileName(histfname.as_mut_ptr(), newTLI);
        XLogArchiveNotify(histfname.as_ptr());
    }
}

/*
 * Writes a history file for given timeline and contents.
 *
 * Currently this is only used in the walreceiver process, and so there are
 * no locking considerations.  But we should be just as tense as XLogFileInit
 * to avoid emplacing a bogus file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn writeTimeLineHistoryFile(
    tli: TimeLineID,
    content: *mut c_char,
    size: c_int,
) {
    pg_func!(writeTimeLineHistoryFile);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut tmppath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let fd: c_int;

    /*
     * Write into a temp file name.
     */
    snprintf!(
        tmppath.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/xlogtemp.%d",
        getpid() as c_int
    );

    unlink(tmppath.as_ptr());

    /* do not use get_sync_bit() here --- want to fsync only at end of fill */
    fd = OpenTransientFile(tmppath.as_ptr(), O_RDWR | O_CREAT | O_EXCL);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tmppath.as_ptr())
        );
    }

    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_TIMELINE_HISTORY_FILE_WRITE as uint32);
    /* (the int size is converted to size_t, the ssize_t result to int) */
    if write(fd, content.cast::<c_void>(), size as usize) as c_int != size {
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

    pgstat_report_wait_start(WAIT_EVENT_TIMELINE_HISTORY_FILE_SYNC as uint32);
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

    /*
     * Now move the completed history file into place with its final name,
     * replacing any existing file with the same name.
     */
    TLHistoryFilePath(path.as_mut_ptr(), tli);
    durable_rename(tmppath.as_ptr(), path.as_ptr(), ERROR);
}

/*
 * Returns true if 'expectedTLEs' contains a timeline with id 'tli'
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tliInHistory(tli: TimeLineID, expectedTLEs: *mut List) -> bool {
    let mut cell: *mut ListCell;

    foreach!(cell, expectedTLEs, {
        if (*(*lfirst(cell) as *mut TimeLineHistoryEntry)).tli == tli {
            return true;
        }
    });

    false
}

/*
 * Returns the ID of the timeline in use at a particular point in time, in
 * the given timeline history.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tliOfPointInHistory(ptr: XLogRecPtr, history: *mut List) -> TimeLineID {
    pg_func!(tliOfPointInHistory);
    let mut cell: *mut ListCell;

    foreach!(cell, history, {
        let tle: *mut TimeLineHistoryEntry = *lfirst(cell) as *mut TimeLineHistoryEntry;

        if (!XLogRecPtrIsValid((*tle).begin) || (*tle).begin <= ptr)
            && (!XLogRecPtrIsValid((*tle).end) || ptr < (*tle).end)
        {
            /* found it */
            return (*tle).tli;
        }
    });

    /* shouldn't happen. */
    elog!(ERROR, "timeline history was not contiguous");
    /* return 0;					/* keep compiler quiet */ */
}

/*
 * Returns the point in history where we branched off the given timeline,
 * and the timeline we branched to (*nextTLI). Returns InvalidXLogRecPtr if
 * the timeline is current, ie. we have not branched off from it, and throws
 * an error if the timeline is not part of this server's history.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tliSwitchPoint(
    tli: TimeLineID,
    history: *mut List,
    nextTLI: *mut TimeLineID,
) -> XLogRecPtr {
    pg_func!(tliSwitchPoint);
    let mut cell: *mut ListCell;

    if !nextTLI.is_null() {
        *nextTLI = 0;
    }
    foreach!(cell, history, {
        let tle: *mut TimeLineHistoryEntry = *lfirst(cell) as *mut TimeLineHistoryEntry;

        if (*tle).tli == tli {
            return (*tle).end;
        }
        if !nextTLI.is_null() {
            *nextTLI = (*tle).tli;
        }
    });

    ereport!(
        ERROR,
        errmsg!("requested timeline %u is not in this server's history", tli)
    );
    /* return InvalidXLogRecPtr;	/* keep compiler quiet */ */
}
