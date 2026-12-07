/*-------------------------------------------------------------------------
 *
 * rmtree.rs
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/common/rmtree.rs
 *
 * Ported from rmtree.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int};
use core::mem::size_of;

use pg_sys::libc::{ENOENT, errno, strcmp};
use pg_sys::*;

pg_check_decl!(rmtree(_, _));

/*
 * #define pg_log_warning(...) elog(WARNING, __VA_ARGS__)
 * #define LOG_LEVEL WARNING
 * #define OPENDIR(x) AllocateDir(x)
 * #define CLOSEDIR(x) FreeDir(x)
 */
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
const LOG_LEVEL: c_int = WARNING as c_int;

/*
 *	rmtree
 *
 *	Delete a directory tree recursively.
 *	Assumes path points to a valid directory.
 *	Deletes everything under path.
 *	If rmtopdir is true deletes the directory too.
 *	Returns true if successful, false if there was any problem.
 *	(The details of the problem are reported already, so caller
 *	doesn't really have to say anything more, but most do.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rmtree(path: *const c_char, rmtopdir: bool) -> bool {
    pg_func!(rmtree);
    let mut pathbuf: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let dir: *mut DIR;
    let mut de: *mut dirent;
    let mut result: bool = true;
    let mut dirnames_size: usize = 0;
    let mut dirnames_capacity: usize = 8;
    let mut dirnames: *mut *mut c_char;

    dir = AllocateDir(path);
    if dir.is_null() {
        elog!(WARNING, "could not open directory \"%s\": %m", path);
        return false;
    }

    dirnames = palloc_array::<*mut c_char>(dirnames_capacity);

    loop {
        *errno() = 0;
        de = readdir(dir);
        if de.is_null() {
            break;
        }
        let d_name: *const c_char = (&raw const (*de).d_name).cast::<c_char>();
        if strcmp(d_name, c".".as_ptr()) == 0 || strcmp(d_name, c"..".as_ptr()) == 0 {
            continue;
        }
        snprintf!(
            pathbuf.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize]>(),
            "%s/%s",
            path,
            d_name
        );
        match get_dirent_type(pathbuf.as_ptr(), de, false, LOG_LEVEL) {
            PGFILETYPE_ERROR => { /* already logged, press on */ }
            PGFILETYPE_DIR => {
                /*
                 * Defer recursion until after we've closed this directory, to
                 * avoid using more than one file descriptor at a time.
                 */
                if dirnames_size == dirnames_capacity {
                    dirnames = repalloc(
                        dirnames.cast(),
                        size_of::<*mut c_char>()
                            .wrapping_mul(dirnames_capacity)
                            .wrapping_mul(2),
                    )
                    .cast::<*mut c_char>();
                    dirnames_capacity = dirnames_capacity.wrapping_mul(2);
                }
                *dirnames.add(dirnames_size) = pstrdup(pathbuf.as_ptr());
                dirnames_size += 1;
            }
            _ => {
                if unlink(pathbuf.as_ptr()) != 0 && *errno() != ENOENT {
                    elog!(
                        WARNING,
                        "could not remove file \"%s\": %m",
                        pathbuf.as_ptr()
                    );
                    result = false;
                }
            }
        }
    }

    if *errno() != 0 {
        elog!(WARNING, "could not read directory \"%s\": %m", path);
        result = false;
    }

    FreeDir(dir);

    /* Now recurse into the subdirectories we found. */
    let mut i: usize = 0;
    while i < dirnames_size {
        if !rmtree(*dirnames.add(i), true) {
            result = false;
        }
        pfree((*dirnames.add(i)).cast());
        i += 1;
    }

    if rmtopdir {
        if rmdir(path) != 0 {
            elog!(WARNING, "could not remove directory \"%s\": %m", path);
            result = false;
        }
    }

    pfree(dirnames.cast());

    result
}
