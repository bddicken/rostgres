/*-------------------------------------------------------------------------
 *
 * File and directory permission routines
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/common/file_perm.rs
 *
 * Ported from file_perm.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;

use pg_sys::*;

pg_check_decl!(SetDataDirectoryCreatePerm(_));

/* Modes for creating directories and files in the data directory */
#[unsafe(no_mangle)]
pub static mut pg_dir_create_mode: c_int = PG_DIR_MODE_OWNER as c_int;
#[unsafe(no_mangle)]
pub static mut pg_file_create_mode: c_int = PG_FILE_MODE_OWNER as c_int;

/*
 * Mode mask to pass to umask().  This is more of a preventative measure since
 * all file/directory creates should be performed using the create modes above.
 */
#[unsafe(no_mangle)]
pub static mut pg_mode_mask: c_int = PG_MODE_MASK_OWNER as c_int;

/*
 * Set create modes and mask to use when writing to PGDATA based on the data
 * directory mode passed.  If group read/execute are present in the mode, then
 * create modes and mask will be relaxed to allow group read/execute on all
 * newly created files and directories.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetDataDirectoryCreatePerm(dataDirMode: c_int) {
    /* If the data directory mode has group access */
    if (PG_DIR_MODE_GROUP as c_int & dataDirMode) == PG_DIR_MODE_GROUP as c_int {
        pg_dir_create_mode = PG_DIR_MODE_GROUP as c_int;
        pg_file_create_mode = PG_FILE_MODE_GROUP as c_int;
        pg_mode_mask = PG_MODE_MASK_GROUP as c_int;
    }
    /* Else use default permissions */
    else {
        pg_dir_create_mode = PG_DIR_MODE_OWNER as c_int;
        pg_file_create_mode = PG_FILE_MODE_OWNER as c_int;
        pg_mode_mask = PG_MODE_MASK_OWNER as c_int;
    }
}

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/* Each variable has the type its header (common/file_perm.h) declares. */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::pg_dir_create_mode,
            &raw mut pg_dir_create_mode,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::pg_file_create_mode,
            &raw mut pg_file_create_mode,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::pg_mode_mask, &raw mut pg_mode_mask];
    }
};
