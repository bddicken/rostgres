/*-------------------------------------------------------------------------
 *
 * walsummary.rs
 *	  Functions for accessing and managing WAL summary data.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * src/backend/backup/walsummary.rs
 *
 * Ported from walsummary.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{ManuallyDrop, MaybeUninit};

use pg_sys::libc::{ENOENT, errno, sscanf, st_mtime, strcmp, strspn};
use pg_sys::*;

pg_check_decl!(GetWalSummaries(_, _, _));
pg_check_decl!(FilterWalSummaries(_, _, _, _));
pg_check_decl!(WalSummariesAreComplete(_, _, _, _));
pg_check_decl!(OpenWalSummaryFile(_, _));
pg_check_decl!(RemoveWalSummaryIfOlderThan(_, _));
pg_check_decl!(ReadWalSummary(_, _, _));
pg_check_decl!(WriteWalSummary(_, _, _));
pg_check_decl!(ReportWalSummaryError(_, _, ...));

/* the XLOGDIR pasted into this file's directory names and formats */
const _: () = assert!(matches!(XLOGDIR.to_bytes(), b"pg_wal"));

/*
 * Get a list of WAL summaries.
 *
 * If tli != 0, only WAL summaries with the indicated TLI will be included.
 *
 * If start_lsn != InvalidXLogRecPtr, only summaries that end after the
 * indicated LSN will be included.
 *
 * If end_lsn != InvalidXLogRecPtr, only summaries that start before the
 * indicated LSN will be included.
 *
 * The intent is that you can call GetWalSummaries(tli, start_lsn, end_lsn)
 * to get all WAL summaries on the indicated timeline that overlap the
 * specified LSN range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetWalSummaries(
    tli: TimeLineID,
    start_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
) -> *mut List {
    let sdir: *mut DIR;
    let mut dent: *mut dirent;
    let mut result: *mut List = NIL;

    /* XLOGDIR "/summaries" */
    sdir = AllocateDir(c"pg_wal/summaries".as_ptr());
    loop {
        dent = ReadDir(sdir, c"pg_wal/summaries".as_ptr());
        if dent.is_null() {
            break;
        }
        let ws: *mut WalSummaryFile;
        let mut tmp: [uint32; 5] = [0; 5]; /* uninitialized in the C */
        let file_tli: TimeLineID;
        let file_start_lsn: XLogRecPtr;
        let file_end_lsn: XLogRecPtr;

        /* Decode filename, or skip if it's not in the expected format. */
        if !IsWalSummaryFilename((*dent).d_name.as_mut_ptr()) {
            continue;
        }
        sscanf(
            (*dent).d_name.as_ptr(),
            c"%08X%08X%08X%08X%08X".as_ptr(),
            &raw mut tmp[0],
            &raw mut tmp[1],
            &raw mut tmp[2],
            &raw mut tmp[3],
            &raw mut tmp[4],
        );
        file_tli = tmp[0];
        file_start_lsn = ((tmp[1] as uint64) << 32) | tmp[2] as uint64;
        file_end_lsn = ((tmp[3] as uint64) << 32) | tmp[4] as uint64;

        /* Skip if it doesn't match the filter criteria. */
        if tli != 0 && tli != file_tli {
            continue;
        }
        if XLogRecPtrIsValid(start_lsn) && start_lsn >= file_end_lsn {
            continue;
        }
        if XLogRecPtrIsValid(end_lsn) && end_lsn <= file_start_lsn {
            continue;
        }

        /* Add it to the list. */
        ws = palloc_object::<WalSummaryFile>();
        (*ws).tli = file_tli;
        (*ws).start_lsn = file_start_lsn;
        (*ws).end_lsn = file_end_lsn;
        result = lappend(result, ws as *mut c_void);
    }
    FreeDir(sdir);

    result
}

/*
 * Build a new list of WAL summaries based on an existing list, but filtering
 * out summaries that don't match the search parameters.
 *
 * If tli != 0, only WAL summaries with the indicated TLI will be included.
 *
 * If start_lsn != InvalidXLogRecPtr, only summaries that end after the
 * indicated LSN will be included.
 *
 * If end_lsn != InvalidXLogRecPtr, only summaries that start before the
 * indicated LSN will be included.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FilterWalSummaries(
    wslist: *mut List,
    tli: TimeLineID,
    start_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
) -> *mut List {
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;

    /* Loop over input. */
    foreach!(lc, wslist, {
        let ws: *mut WalSummaryFile = *lfirst(lc) as *mut WalSummaryFile;

        /* Skip if it doesn't match the filter criteria. */
        if tli != 0 && tli != (*ws).tli {
            continue;
        }
        if XLogRecPtrIsValid(start_lsn) && start_lsn >= (*ws).end_lsn {
            continue;
        }
        if XLogRecPtrIsValid(end_lsn) && end_lsn <= (*ws).start_lsn {
            continue;
        }

        /* Add it to the result list. */
        result = lappend(result, ws as *mut c_void);
    });

    result
}

/*
 * Check whether the supplied list of WalSummaryFile objects covers the
 * whole range of LSNs from start_lsn to end_lsn. This function ignores
 * timelines, so the caller should probably filter using the appropriate
 * timeline before calling this.
 *
 * If the whole range of LSNs is covered, returns true, otherwise false.
 * If false is returned, *missing_lsn is set either to InvalidXLogRecPtr
 * if there are no WAL summary files in the input list, or to the first LSN
 * in the range that is not covered by a WAL summary file in the input list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSummariesAreComplete(
    mut wslist: *mut List,
    start_lsn: XLogRecPtr,
    end_lsn: XLogRecPtr,
    missing_lsn: *mut XLogRecPtr,
) -> bool {
    let mut current_lsn: XLogRecPtr = start_lsn;
    let mut lc: *mut ListCell;

    /* Special case for empty list. */
    if wslist == NIL {
        *missing_lsn = InvalidXLogRecPtr as XLogRecPtr;
        return false;
    }

    /* Make a private copy of the list and sort it by start LSN. */
    wslist = list_copy(wslist);
    list_sort(wslist, Some(ListComparatorForWalSummaryFiles));

    /*
     * Consider summary files in order of increasing start_lsn, advancing the
     * known-summarized range from start_lsn toward end_lsn.
     *
     * Normally, the summary files should cover non-overlapping WAL ranges,
     * but this algorithm is intended to be correct even in case of overlap.
     */
    foreach!(lc, wslist, {
        let ws: *mut WalSummaryFile = *lfirst(lc) as *mut WalSummaryFile;

        if (*ws).start_lsn > current_lsn {
            /* We found a gap. */
            break;
        }
        if (*ws).end_lsn > current_lsn {
            /*
             * Next summary extends beyond end of previous summary, so extend
             * the end of the range known to be summarized.
             */
            current_lsn = (*ws).end_lsn;

            /*
             * If the range we know to be summarized has reached the required
             * end LSN, we have proved completeness.
             */
            if current_lsn >= end_lsn {
                return true;
            }
        }
    });

    /*
     * We either ran out of summary files without reaching the end LSN, or we
     * hit a gap in the sequence that resulted in us bailing out of the loop
     * above.
     */
    *missing_lsn = current_lsn;
    false
}

/*
 * Open a WAL summary file.
 *
 * This will throw an error in case of trouble. As an exception, if
 * missing_ok = true and the trouble is specifically that the file does
 * not exist, it will not throw an error and will return a value less than 0.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OpenWalSummaryFile(ws: *mut WalSummaryFile, missing_ok: bool) -> File {
    pg_func!(OpenWalSummaryFile);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let file: File;

    /* XLOGDIR "/summaries/%08X%08X%08X%08X%08X.summary" */
    snprintf!(
        path.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/summaries/%08X%08X%08X%08X%08X.summary",
        (*ws).tli,
        /* LSN_FORMAT_ARGS(ws->start_lsn) */
        ((*ws).start_lsn >> 32) as uint32,
        (*ws).start_lsn as uint32,
        /* LSN_FORMAT_ARGS(ws->end_lsn) */
        ((*ws).end_lsn >> 32) as uint32,
        (*ws).end_lsn as uint32
    );

    file = PathNameOpenFile(path.as_ptr(), O_RDONLY);
    if file < 0 && (*errno() != ENOENT || !missing_ok) {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }

    file
}

/*
 * Remove a WAL summary file if the last modification time precedes the
 * cutoff time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveWalSummaryIfOlderThan(ws: *mut WalSummaryFile, cutoff_time: time_t) {
    pg_func!(RemoveWalSummaryIfOlderThan);
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let mut statbuf: MaybeUninit<stat> = MaybeUninit::uninit();

    /* XLOGDIR "/summaries/%08X%08X%08X%08X%08X.summary" */
    snprintf!(
        path.as_mut_ptr(),
        MAXPGPATH as usize,
        "pg_wal/summaries/%08X%08X%08X%08X%08X.summary",
        (*ws).tli,
        /* LSN_FORMAT_ARGS(ws->start_lsn) */
        ((*ws).start_lsn >> 32) as uint32,
        (*ws).start_lsn as uint32,
        /* LSN_FORMAT_ARGS(ws->end_lsn) */
        ((*ws).end_lsn >> 32) as uint32,
        (*ws).end_lsn as uint32
    );

    if lstat(path.as_ptr(), statbuf.as_mut_ptr()) != 0 {
        if *errno() == ENOENT {
            return;
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", path.as_ptr())
        );
    }
    if st_mtime(statbuf.as_ptr()) >= cutoff_time {
        return;
    }
    if unlink(path.as_ptr()) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not remove file \"%s\": %m", path.as_ptr())
        );
    }
    ereport!(
        DEBUG2,
        errmsg_internal!("removing file \"%s\"", path.as_ptr())
    );
}

/*
 * Test whether a filename looks like a WAL summary file.
 */
unsafe fn IsWalSummaryFilename(filename: *mut c_char) -> bool {
    strspn(filename, c"0123456789ABCDEF".as_ptr()) == 40
        && strcmp(filename.add(40), c".summary".as_ptr()) == 0
}

/*
 * Data read callback for use with CreateBlockRefTableReader.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReadWalSummary(
    wal_summary_io: *mut c_void,
    data: *mut c_void,
    length: c_int,
) -> c_int {
    pg_func!(ReadWalSummary);
    let io: *mut WalSummaryIO = wal_summary_io as *mut WalSummaryIO;
    let nbytes: c_int;

    /* the int length converted to the size_t parameter; the ssize_t result stored in the int */
    nbytes = FileRead(
        (*io).file,
        data,
        length as usize,
        (*io).filepos,
        WAIT_EVENT_WAL_SUMMARY_READ as uint32,
    ) as c_int;
    if nbytes < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not read file \"%s\": %m", FilePathName((*io).file))
        );
    }

    /* off_t += int */
    (*io).filepos = (*io).filepos.wrapping_add(nbytes as off_t);
    nbytes
}

/*
 * Data write callback for use with WriteBlockRefTable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WriteWalSummary(
    wal_summary_io: *mut c_void,
    data: *mut c_void,
    length: c_int,
) -> c_int {
    pg_func!(WriteWalSummary);
    let io: *mut WalSummaryIO = wal_summary_io as *mut WalSummaryIO;
    let nbytes: c_int;

    /* the int length converted to the size_t parameter; the ssize_t result stored in the int */
    nbytes = FileWrite(
        (*io).file,
        data as *const c_void,
        length as usize,
        (*io).filepos,
        WAIT_EVENT_WAL_SUMMARY_WRITE as uint32,
    ) as c_int;
    if nbytes < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not write file \"%s\": %m", FilePathName((*io).file))
        );
    }
    if nbytes != length {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not write file \"%s\": wrote only %d of %d bytes at offset %u",
                FilePathName((*io).file),
                nbytes,
                length,
                (*io).filepos as c_uint
            ),
            errhint!("Check free disk space.")
        );
    }

    /* off_t += int */
    (*io).filepos = (*io).filepos.wrapping_add(nbytes as off_t);
    nbytes
}

/*
 * Error-reporting callback for use with CreateBlockRefTableReader.
 *
 * The C's va_start() and va_end() bracket each call of appendStringInfoVA(),
 * so every pass of the loop formats from the first variadic argument.  Here
 * the variadic parameter is the list as started at entry; it is never read
 * itself.  Each pass hands appendStringInfoVA() a copy of it (va_copy, which
 * is where the C's va_start would put the list), and the callee consumes the
 * copy as it consumes the C's va_list.  The list is in a ManuallyDrop: an
 * error leaves this frame by longjmp (port/RULES.md sections 3 and 7).
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn ReportWalSummaryError(
    callback_arg: *mut c_void,
    fmt: *mut c_char,
    args: ...
) {
    pg_func!(ReportWalSummaryError);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
    /* va_list ap: a copy of args, made at each va_start below */
    let mut needed: c_int;

    initStringInfo(&raw mut buf);
    loop {
        /* va_start(ap, fmt); needed = appendStringInfoVA(&buf, fmt, ap); va_end(ap); */
        needed = appendStringInfoVA(&raw mut buf, fmt, (*args).clone());
        if needed == 0 {
            break;
        }
        enlargeStringInfo(&raw mut buf, needed);
    }
    ereport!(
        ERROR,
        errcode(ERRCODE_DATA_CORRUPTED),
        errmsg_internal!("%s", buf.data)
    );
}

/*
 * Comparator to sort a List of WalSummaryFile objects by start_lsn.
 */
unsafe extern "C" fn ListComparatorForWalSummaryFiles(
    a: *const ListCell,
    b: *const ListCell,
) -> c_int {
    let ws1: *mut WalSummaryFile = *lfirst(a) as *mut WalSummaryFile;
    let ws2: *mut WalSummaryFile = *lfirst(b) as *mut WalSummaryFile;

    pg_cmp_u64((*ws1).start_lsn, (*ws2).start_lsn)
}
