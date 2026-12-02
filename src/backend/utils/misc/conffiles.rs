/*--------------------------------------------------------------------
 * conffiles.rs
 *
 * Utilities related to the handling of configuration files.
 *
 * This file contains some generic tools to work on configuration files
 * used by PostgreSQL, be they related to GUCs or authentication.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/conffiles.rs
 *
 * Ported from conffiles.c.
 *
 * Port notes.
 *
 * The C's `goto cleanup` is a break out of the labelled block 'cleanup,
 * which the cleanup code follows.  The string literal the C assigns to
 * *err_msg (a char *) is cast to that type.
 *
 *--------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{strcmp, strlen, strspn};
use pg_sys::*;

pg_check_decl!(AbsoluteConfigLocation(_, _));
pg_check_decl!(GetConfFilesInDir(_, _, _, _, _));

/*
 * AbsoluteConfigLocation
 *
 * Given a configuration file or directory location that may be a relative
 * path, return an absolute one.  We consider the location to be relative to
 * the directory holding the calling file, or to DataDir if no calling file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AbsoluteConfigLocation(
    location: *const c_char,
    calling_file: *const c_char,
) -> *mut c_char {
    if is_absolute_path(location) != 0 {
        return pstrdup(location);
    } else {
        /* uninitialized in the C */
        let mut abs_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        if !calling_file.is_null() {
            strlcpy(
                abs_path.as_mut_ptr(),
                calling_file,
                size_of::<[c_char; MAXPGPATH as usize]>() as _,
            );
            get_parent_directory(abs_path.as_mut_ptr());
            join_path_components(abs_path.as_mut_ptr(), abs_path.as_ptr(), location);
            canonicalize_path(abs_path.as_mut_ptr());
        } else {
            Assert!(!DataDir.is_null());
            join_path_components(abs_path.as_mut_ptr(), DataDir, location);
            canonicalize_path(abs_path.as_mut_ptr());
        }
        return pstrdup(abs_path.as_ptr());
    }
}

/*
 * GetConfFilesInDir
 *
 * Returns the list of config files located in a directory, in alphabetical
 * order.  On error, returns NULL with details about the error stored in
 * "err_msg".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetConfFilesInDir(
    includedir: *const c_char,
    calling_file: *const c_char,
    elevel: c_int,
    num_filenames: *mut c_int,
    err_msg: *mut *mut c_char,
) -> *mut *mut c_char {
    pg_func!(GetConfFilesInDir);
    let directory: *mut c_char;
    let d: *mut DIR;
    let mut de: *mut dirent;
    let mut filenames: *mut *mut c_char = null_mut();
    let mut size_filenames: c_int;

    /*
     * Reject directory name that is all-blank (including empty), as that
     * leads to confusion --- we'd read the containing directory, typically
     * resulting in recursive inclusion of the same file(s).
     */
    if strspn(includedir, c" \t\r\n".as_ptr()) == strlen(includedir) {
        ereport!(
            elevel,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("empty configuration directory name: \"%s\"", includedir)
        );
        *err_msg = c"empty configuration directory name".as_ptr() as *mut c_char;
        return null_mut();
    }

    directory = AbsoluteConfigLocation(includedir, calling_file);
    d = AllocateDir(directory);
    'cleanup: {
        if d.is_null() {
            ereport!(
                elevel,
                errcode_for_file_access(),
                errmsg!(
                    "could not open configuration directory \"%s\": %m",
                    directory
                )
            );
            *err_msg = psprintf!("could not open directory \"%s\"", directory);
            break 'cleanup;
        }

        /*
         * Read the directory and put the filenames in an array, so we can sort
         * them prior to caller processing the contents.
         */
        size_filenames = 32;
        filenames = palloc_array::<*mut c_char>(size_filenames as Size);
        *num_filenames = 0;

        loop {
            de = ReadDir(d, directory);
            if de.is_null() {
                break;
            }
            let de_type: PGFileType;
            /* uninitialized in the C */
            let mut filename: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
            let d_name: *const c_char = (&raw const (*de).d_name).cast::<c_char>();

            /*
             * Only parse files with names ending in ".conf".  Explicitly reject
             * files starting with ".".  This excludes things like "." and "..",
             * as well as typical hidden files, backup files, and editor debris.
             */
            if strlen(d_name) < 6 {
                continue;
            }
            if *d_name == b'.' as c_char {
                continue;
            }
            if strcmp(d_name.add(strlen(d_name)).sub(5), c".conf".as_ptr()) != 0 {
                continue;
            }

            join_path_components(filename.as_mut_ptr(), directory, d_name);
            canonicalize_path(filename.as_mut_ptr());
            de_type = get_dirent_type(filename.as_ptr(), de, true, elevel);
            if de_type == PGFILETYPE_ERROR {
                *err_msg = psprintf!("could not stat file \"%s\"", filename.as_ptr());
                pfree(filenames.cast());
                filenames = null_mut();
                break 'cleanup;
            } else if de_type != PGFILETYPE_DIR {
                /* Add file to array, increasing its size in blocks of 32 */
                if *num_filenames >= size_filenames {
                    size_filenames += 32;
                    filenames = repalloc(
                        filenames.cast(),
                        (size_filenames as usize).wrapping_mul(size_of::<*mut c_char>()),
                    ) as *mut *mut c_char;
                }
                *filenames.offset(*num_filenames as isize) = pstrdup(filename.as_ptr());
                *num_filenames += 1;
            }
        }

        /* Sort the files by name before leaving */
        if *num_filenames > 0 {
            qsort(
                filenames,
                *num_filenames as usize,
                size_of::<*mut c_char>(),
                pg_qsort_strcmp,
            );
        }
    }

    /* cleanup: */
    if !d.is_null() {
        FreeDir(d);
    }
    pfree(directory.cast());
    return filenames;
}
