/*-------------------------------------------------------------------------
 *
 * pgcheckdir.rs
 *
 * A simple subroutine to check whether a directory exists and is empty or not.
 * Useful in both initdb and the backend.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		src/port/pgcheckdir.rs
 *
 * Ported from pgcheckdir.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};

use pg_sys::libc::{ENOENT, errno, strcmp};
use pg_sys::*;

pg_check_decl!(pg_check_dir(_));

/*
 * Test to see if a directory exists and is empty or not.
 *
 * Returns:
 *		0 if nonexistent
 *		1 if exists and empty
 *		2 if exists and contains _only_ dot files
 *		3 if exists and contains a mount point
 *		4 if exists and not empty
 *		-1 if trouble accessing directory (errno reflects the error)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_check_dir(dir: *const c_char) -> c_int {
    let mut result: c_int = 1;
    let chkdir: *mut DIR;
    let mut file: *mut dirent;
    let mut dot_found: bool = false;
    let mut mount_found: bool = false;
    let readdir_errno: c_int;

    chkdir = opendir(dir);
    if chkdir.is_null() {
        return if *errno() == ENOENT { 0 } else { -1 };
    }

    while {
        *errno() = 0;
        file = readdir(chkdir);
        !file.is_null()
    } {
        if strcmp(c".".as_ptr(), (*file).d_name.as_ptr()) == 0
            || strcmp(c"..".as_ptr(), (*file).d_name.as_ptr()) == 0
        {
            /* skip this and parent directory */
            continue;
        }
        /* #ifndef WIN32 */
        /* file starts with "." */
        else if cfg!(not(windows)) && (*file).d_name[0] == b'.' as c_char {
            dot_found = true;
        }
        /* lost+found directory */
        else if cfg!(not(windows)) && strcmp(c"lost+found".as_ptr(), (*file).d_name.as_ptr()) == 0
        {
            mount_found = true;
        }
        /* #endif */
        else {
            result = 4; /* not empty */
            break;
        }
    }

    if *errno() != 0 {
        result = -1; /* some kind of I/O error? */
    }

    /* Close chkdir and avoid overwriting the readdir errno on success */
    readdir_errno = *errno();
    if closedir(chkdir) != 0 {
        result = -1; /* error executing closedir */
    } else {
        *errno() = readdir_errno;
    }

    /* We report on mount point if we find a lost+found directory */
    if result == 1 && mount_found {
        result = 3;
    }

    /* We report on dot-files if we _only_ find dot files */
    if result == 1 && dot_found {
        result = 2;
    }

    result
}
