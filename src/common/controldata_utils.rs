/*-------------------------------------------------------------------------
 *
 * controldata_utils.rs
 *		Common code for control data file output.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/controldata_utils.rs
 *
 * Ported from controldata_utils.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server
 * links this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{ENOSPC, errno, memcpy, memset};
use pg_sys::*;

pg_check_decl!(get_controlfile(_, _));
pg_check_decl!(get_controlfile_by_exact_path(_, _));
pg_check_decl!(update_controlfile(_, _, _));

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/*
 * get_controlfile()
 *
 * Get controlfile values.  The result is returned as a palloc'd copy of the
 * control file data.
 *
 * crc_ok_p can be used by the caller to see whether the CRC of the control
 * file data is correct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_controlfile(
    DataDir_: *const c_char, /* "DataDir" in the C: a parameter cannot shadow the static */
    crc_ok_p: *mut bool,
) -> *mut ControlFileData {
    /* uninitialized in the C */
    let mut ControlFilePath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    snprintf!(
        ControlFilePath.as_mut_ptr(),
        MAXPGPATH as usize,
        "%s/%s",
        DataDir_,
        XLOG_CONTROL_FILE
    );

    get_controlfile_by_exact_path(ControlFilePath.as_ptr(), crc_ok_p)
}

/*
 * get_controlfile_by_exact_path()
 *
 * As above, but the caller specifies the path to the control file itself,
 * rather than the path to the data directory.
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_is_multiple_of)] /* the C's "pg_control_version % 65536 == 0" */
pub unsafe extern "C" fn get_controlfile_by_exact_path(
    ControlFilePath: *const c_char,
    crc_ok_p: *mut bool,
) -> *mut ControlFileData {
    pg_func!(get_controlfile_by_exact_path);
    let ControlFile: *mut ControlFileData;
    let fd: c_int;
    let mut crc: pg_crc32c = 0;
    let r: c_int;
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    Assert!(!crc_ok_p.is_null());

    ControlFile = palloc_object::<ControlFileData>();

    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    fd = OpenTransientFile(ControlFilePath, O_RDONLY as c_int | PG_BINARY as c_int);
    if fd == -1 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not open file \"%s\" for reading: %m",
                ControlFilePath
            )
        );
    }
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    r = read(
        fd,
        ControlFile.cast::<c_void>(),
        size_of::<ControlFileData>(),
    ) as c_int;
    if r as usize != size_of::<ControlFileData>() {
        if r < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", ControlFilePath)
            );
        }
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "could not read file \"%s\": read %d of %zu",
                    ControlFilePath,
                    r,
                    size_of::<ControlFileData>()
                )
            );
        }
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", ControlFilePath)
        );
    }
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    /* Check the CRC. */
    INIT_CRC32C(&raw mut crc);
    COMP_CRC32C(&raw mut crc, ControlFile, offset_of!(ControlFileData, crc));
    FIN_CRC32C(&raw mut crc);

    *crc_ok_p = EQ_CRC32C(crc, (*ControlFile).crc);

    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    /* Make sure the control file is valid byte order. */
    if (*ControlFile).pg_control_version % 65536 == 0
        && (*ControlFile).pg_control_version / 65536 != 0
    {
        elog!(ERROR, _("byte ordering mismatch"));
    }
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    ControlFile
}

/*
 * update_controlfile()
 *
 * Update controlfile values with the contents given by caller.  The
 * contents to write are included in "ControlFile". "do_sync" can be
 * optionally used to flush the updated control file.  Note that it is up
 * to the caller to properly lock ControlFileLock when calling this
 * routine in the backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn update_controlfile(
    DataDir_: *const c_char, /* "DataDir" in the C: a parameter cannot shadow the static */
    ControlFile: *mut ControlFileData,
    do_sync: bool,
) {
    pg_func!(update_controlfile);
    let fd: c_int;
    /* uninitialized in the C; the memset() below zeroes it */
    let mut buffer: [c_char; PG_CONTROL_FILE_SIZE as usize] = [0; PG_CONTROL_FILE_SIZE as usize];
    /* uninitialized in the C */
    let mut ControlFilePath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    /* Update timestamp  */
    (*ControlFile).time = time(null_mut()) as pg_time_t;

    /* Recalculate CRC of control file */
    INIT_CRC32C(&raw mut (*ControlFile).crc);
    COMP_CRC32C(
        &raw mut (*ControlFile).crc,
        ControlFile,
        offset_of!(ControlFileData, crc),
    );
    FIN_CRC32C(&raw mut (*ControlFile).crc);

    /*
     * Write out PG_CONTROL_FILE_SIZE bytes into pg_control by zero-padding
     * the excess over sizeof(ControlFileData), to avoid premature EOF related
     * errors when reading it.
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

    snprintf!(
        ControlFilePath.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
        "%s/%s",
        DataDir_,
        XLOG_CONTROL_FILE
    );

    /*
     * All errors issue a PANIC, so no need to use OpenTransientFile() and to
     * worry about file descriptor leaks.
     */
    fd = BasicOpenFile(
        ControlFilePath.as_ptr(),
        O_RDWR as c_int | PG_BINARY as c_int,
    );
    if fd < 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", ControlFilePath.as_ptr())
        );
    }
    // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_CONTROL_FILE_WRITE_UPDATE);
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
            errmsg!("could not write file \"%s\": %m", ControlFilePath.as_ptr())
        );
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }
    pgstat_report_wait_end();

    if do_sync {
        pgstat_report_wait_start(WAIT_EVENT_CONTROL_FILE_SYNC_UPDATE);
        if pg_fsync(fd) != 0 {
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!("could not fsync file \"%s\": %m", ControlFilePath.as_ptr())
            );
        }
        pgstat_report_wait_end();
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }

    if close(fd) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", ControlFilePath.as_ptr())
        );
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }
}
