/*-------------------------------------------------------------------------
 *
 * pgfnames.rs
 *	  directory handling functions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/common/pgfnames.rs
 *
 * Ported from pgfnames.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::libc::{errno, strcmp};
use pg_sys::*;

pg_check_decl!(pgfnames(_));
pg_check_decl!(pgfnames_cleanup(_));

/* #define pg_log_warning(...) elog(WARNING, __VA_ARGS__) */
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/*
 * pgfnames
 *
 * return a list of the names of objects in the argument directory.  Caller
 * must call pgfnames_cleanup later to free the memory allocated by this
 * function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgfnames(path: *const c_char) -> *mut *mut c_char {
    pg_func!(pgfnames);
    let dir: *mut DIR;
    let mut file: *mut dirent;
    let mut filenames: *mut *mut c_char;
    let mut numnames: c_int = 0;
    let mut fnsize: c_int = 200; /* enough for many small dbs */

    dir = opendir(path);
    if dir.is_null() {
        elog!(WARNING, "could not open directory \"%s\": %m", path);
        return null_mut();
    }

    filenames = palloc_array::<*mut c_char>(fnsize as Size);

    loop {
        *errno() = 0;
        file = readdir(dir);
        if file.is_null() {
            break;
        }
        let d_name: *const c_char = (&raw const (*file).d_name).cast::<c_char>();
        if strcmp(d_name, c".".as_ptr()) != 0 && strcmp(d_name, c"..".as_ptr()) != 0 {
            if numnames + 1 >= fnsize {
                fnsize = fnsize.wrapping_mul(2);
                filenames = repalloc_array::<*mut c_char>(filenames, fnsize as Size);
            }
            *filenames.add(numnames as usize) = pstrdup(d_name);
            numnames += 1;
        }
    }

    if *errno() != 0 {
        elog!(WARNING, "could not read directory \"%s\": %m", path);
    }

    *filenames.add(numnames as usize) = null_mut();

    if closedir(dir) != 0 {
        elog!(WARNING, "could not close directory \"%s\": %m", path);
    }

    filenames
}

/*
 *	pgfnames_cleanup
 *
 *	deallocate memory used for filenames
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgfnames_cleanup(filenames: *mut *mut c_char) {
    let mut fn_: *mut *mut c_char;

    fn_ = filenames;
    while !(*fn_).is_null() {
        pfree((*fn_).cast());
        fn_ = fn_.add(1);
    }

    pfree(filenames.cast());
}
