/*-------------------------------------------------------------------------
 *
 * archive.rs
 *	  Common WAL archive routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/archive.rs
 *
 * Ported from archive.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_void};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(BuildRestoreCommand(_, _, _, _));

/*
 * BuildRestoreCommand
 *
 * Builds a restore command to retrieve a file from WAL archives, replacing
 * the supported aliases with values supplied by the caller as defined by
 * the GUC parameter restore_command: xlogpath for %p, xlogfname for %f and
 * lastRestartPointFname for %r.
 *
 * The result is a palloc'd string for the restore command built.  The
 * caller is responsible for freeing it.  If any of the required arguments
 * is NULL and that the corresponding alias is found in the command given
 * by the caller, then an error is thrown.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BuildRestoreCommand(
    restoreCommand: *const c_char,
    xlogpath: *const c_char,
    xlogfname: *const c_char,
    lastRestartPointFname: *const c_char,
) -> *mut c_char {
    let mut nativePath: *mut c_char = null_mut();
    let result: *mut c_char;

    if !xlogpath.is_null() {
        nativePath = pstrdup(xlogpath);
        make_native_path(nativePath);
    }

    result = replace_percent_placeholders(
        restoreCommand,
        c"restore_command".as_ptr(),
        c"frp".as_ptr(),
        xlogfname,
        lastRestartPointFname,
        nativePath,
    );

    if !nativePath.is_null() {
        pfree(nativePath as *mut c_void);
    }

    result
}
