/*-------------------------------------------------------------------------
 *
 * pg_tablespace.rs
 *	  routines to support manipulation of the pg_tablespace relation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/catalog/pg_tablespace.rs
 *
 * Ported from pg_tablespace.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{MaybeUninit, size_of_val};

use pg_sys::libc::S_ISLNK;
use pg_sys::*;

pg_check_decl!(get_tablespace_location(_));

/*
 * get_tablespace_location
 *		Get a tablespace's location as a C-string, by its OID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tablespace_location(mut tablespaceOid: Oid) -> *mut c_char {
    pg_func!(get_tablespace_location);

    let mut sourcepath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut targetpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let rllen: c_int;
    let mut st = MaybeUninit::<stat>::uninit();

    /*
     * It's useful to apply this to pg_class.reltablespace, wherein zero means
     * "the database's default tablespace".  So, rather than throwing an error
     * for zero, we choose to assume that's what is meant.
     */
    if tablespaceOid == InvalidOid {
        tablespaceOid = MyDatabaseTableSpace;
    }

    /*
     * Return empty string for the cluster's default tablespaces
     */
    if tablespaceOid == DEFAULTTABLESPACE_OID as Oid || tablespaceOid == GLOBALTABLESPACE_OID as Oid
    {
        return pstrdup(c"".as_ptr());
    }

    /*
     * Find the location of the tablespace by reading the symbolic link that
     * is in pg_tblspc/<oid>.
     */
    snprintf!(
        sourcepath.as_mut_ptr(),
        size_of_val(&sourcepath),
        "%s/%u",
        PG_TBLSPC_DIR.as_ptr(),
        tablespaceOid
    );

    /*
     * Before reading the link, check if the source path is a link or a
     * junction point.  Note that a directory is possible for a tablespace
     * created with allow_in_place_tablespaces enabled.  If a directory is
     * found, a relative path to the data directory is returned.
     */
    if lstat(sourcepath.as_ptr(), st.as_mut_ptr()) < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", sourcepath.as_ptr())
        );
    }

    if S_ISLNK((*st.as_ptr()).st_mode) == 0 {
        return pstrdup(sourcepath.as_ptr());
    }

    /*
     * In presence of a link or a junction point, return the path pointed to.
     */
    /* readlink() returns ssize_t; the C assigns it to an int */
    rllen = readlink(
        sourcepath.as_ptr(),
        targetpath.as_mut_ptr(),
        size_of_val(&targetpath) as _,
    ) as c_int;
    if rllen < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not read symbolic link \"%s\": %m",
                sourcepath.as_ptr()
            )
        );
    }
    /* int against size_t: computed in size_t (rllen is not negative here) */
    if rllen as usize >= size_of_val(&targetpath) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "symbolic link \"%s\" target is too long",
                sourcepath.as_ptr()
            )
        );
    }
    targetpath[rllen as usize] = b'\0' as c_char;

    pstrdup(targetpath.as_ptr())
}
