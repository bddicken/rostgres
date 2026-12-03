/*-------------------------------------------------------------------------
 *
 * copydir.rs
 *	  copies a directory
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *	While "xcopy /e /i /q" works fine for copying directories, on Windows XP
 *	it requires a Window handle which prevents it from working when invoked
 *	as a service.
 *
 * IDENTIFICATION
 *	  src/backend/storage/file/copydir.rs
 *
 * Ported from copydir.c.
 *
 * The C's platform tests are cfgs of the same names (src/pg_sys/build.rs):
 * HAVE_COPYFILE and HAVE_COPY_FILE_RANGE come from pg_config.h
 * (CONFIG_CFGS), COPYFILE_CLONE_FORCE from <copyfile.h> and __darwin__
 * from port/darwin.h (MANUAL_CFGS, tested in src/pg_sys/manual_cfgs.h).
 * <copyfile.h>, which the C includes under HAVE_COPYFILE_H, is included by
 * src/pg_sys/system_headers.h under the same #ifdef.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of_val;
#[cfg(any(all(HAVE_COPYFILE, COPYFILE_CLONE_FORCE), HAVE_COPY_FILE_RANGE))]
use core::ptr::null_mut;

use pg_sys::libc::{errno, strcmp};
use pg_sys::*;

pg_check_decl!(copydir(_, _, _));
pg_check_decl!(copy_file(_, _));

/* GUCs */
#[unsafe(no_mangle)]
pub static mut file_copy_method: c_int = FILE_COPY_METHOD_COPY as c_int;

/*
 * copydir: copy a directory
 *
 * If recurse is false, subdirectories are ignored.  Anything that's not
 * a directory or a regular file is ignored.
 *
 * This function uses the file_copy_method GUC.  New uses of this function must
 * be documented in doc/src/sgml/config.sgml.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn copydir(fromdir: *const c_char, todir: *const c_char, recurse: bool) {
    pg_func!(copydir);

    let mut xldir: *mut DIR;
    let mut xlde: *mut dirent;
    let mut fromfile: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];
    let mut tofile: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];

    if MakePGDirectory(todir) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create directory \"%s\": %m", todir)
        );
    }

    xldir = AllocateDir(fromdir);

    loop {
        xlde = ReadDir(xldir, fromdir);
        if xlde.is_null() {
            break;
        }

        let xlde_type: PGFileType;

        /* If we got a cancel signal during the copy of the directory, quit */
        CHECK_FOR_INTERRUPTS();

        if strcmp((*xlde).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*xlde).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        snprintf!(
            fromfile.as_mut_ptr(),
            size_of_val(&fromfile),
            "%s/%s",
            fromdir,
            (*xlde).d_name.as_ptr()
        );
        snprintf!(
            tofile.as_mut_ptr(),
            size_of_val(&tofile),
            "%s/%s",
            todir,
            (*xlde).d_name.as_ptr()
        );

        xlde_type = get_dirent_type(fromfile.as_ptr(), xlde, false, ERROR);

        if xlde_type == PGFILETYPE_DIR {
            /* recurse to handle subdirectories */
            if recurse {
                copydir(fromfile.as_ptr(), tofile.as_ptr(), true);
            }
        } else if xlde_type == PGFILETYPE_REG {
            if file_copy_method == FILE_COPY_METHOD_CLONE as c_int {
                clone_file(fromfile.as_ptr(), tofile.as_ptr());
            } else {
                copy_file(fromfile.as_ptr(), tofile.as_ptr());
            }
        }
    }
    FreeDir(xldir);

    /*
     * Be paranoid here and fsync all files to ensure the copy is really done.
     * But if fsync is disabled, we're done.
     */
    if !enableFsync {
        return;
    }

    xldir = AllocateDir(todir);

    loop {
        xlde = ReadDir(xldir, todir);
        if xlde.is_null() {
            break;
        }

        if strcmp((*xlde).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*xlde).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        snprintf!(
            tofile.as_mut_ptr(),
            size_of_val(&tofile),
            "%s/%s",
            todir,
            (*xlde).d_name.as_ptr()
        );

        /*
         * We don't need to sync subdirectories here since the recursive
         * copydir will do it before it returns
         */
        if get_dirent_type(tofile.as_ptr(), xlde, false, ERROR) == PGFILETYPE_REG {
            fsync_fname(tofile.as_ptr(), false);
        }
    }
    FreeDir(xldir);

    /*
     * It's important to fsync the destination directory itself as individual
     * file fsyncs don't guarantee that the directory entry for the file is
     * synced. Recent versions of ext4 have made the window much wider but
     * it's been true for ext3 and other filesystems in the past.
     */
    fsync_fname(todir, true);
}

/*
 * copy one file
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn copy_file(fromfile: *const c_char, tofile: *const c_char) {
    pg_func!(copy_file);

    let buffer: *mut c_char;
    let srcfd: c_int;
    let dstfd: c_int;
    let mut nbytes: c_int;
    let mut offset: off_t;
    let mut flush_offset: off_t;

    /* Size of copy buffer (read and write requests) */
    /* #define COPY_BUF_SIZE (8 * BLCKSZ) */
    const COPY_BUF_SIZE: c_int = 8 * BLCKSZ;

    /*
     * Size of data flush requests.  It seems beneficial on most platforms to
     * do this every 1MB or so.  But macOS, at least with early releases of
     * APFS, is really unfriendly to small mmap/msync requests, so there do it
     * only every 32MB.
     */
    /* #if defined(__darwin__) */
    /* #define FLUSH_DISTANCE (32 * 1024 * 1024) */
    #[cfg(__darwin__)]
    const FLUSH_DISTANCE: c_int = 32 * 1024 * 1024;
    /* #else */
    /* #define FLUSH_DISTANCE (1024 * 1024) */
    #[cfg(not(__darwin__))]
    const FLUSH_DISTANCE: c_int = 1024 * 1024;
    /* #endif */

    /* Use palloc to ensure we get a maxaligned buffer */
    buffer = palloc(COPY_BUF_SIZE as Size) as *mut c_char;

    /*
     * Open the files
     */
    srcfd = OpenTransientFile(fromfile, O_RDONLY | PG_BINARY);
    if srcfd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", fromfile)
        );
    }

    dstfd = OpenTransientFile(tofile, O_RDWR | O_CREAT | O_EXCL | PG_BINARY);
    if dstfd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tofile)
        );
    }

    /*
     * Do the data copying.
     */
    flush_offset = 0;
    offset = 0;
    loop {
        /* If we got a cancel signal during the copy of the file, quit */
        CHECK_FOR_INTERRUPTS();

        /*
         * We fsync the files later, but during the copy, flush them every so
         * often to avoid spamming the cache and hopefully get the kernel to
         * start writing them out before the fsync comes.
         */
        if offset.wrapping_sub(flush_offset) >= FLUSH_DISTANCE as off_t {
            pg_flush_data(dstfd, flush_offset, offset.wrapping_sub(flush_offset));
            flush_offset = offset;
        }

        pgstat_report_wait_start(WAIT_EVENT_COPY_FILE_READ);
        /* ssize_t, assigned to an int */
        nbytes = read(srcfd, buffer as *mut c_void, COPY_BUF_SIZE as usize) as c_int;
        pgstat_report_wait_end();
        if nbytes < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", fromfile)
            );
        }
        if nbytes == 0 {
            break;
        }
        *errno() = 0;
        pgstat_report_wait_start(WAIT_EVENT_COPY_FILE_WRITE);
        if write(dstfd, buffer as *const c_void, nbytes as usize) as c_int != nbytes {
            /* if write didn't set errno, assume problem is no disk space */
            if *errno() == 0 {
                *errno() = ENOSPC;
            }
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not write to file \"%s\": %m", tofile)
            );
        }
        pgstat_report_wait_end();

        /* the for loop's step: offset += nbytes (int converted to off_t) */
        offset = offset.wrapping_add(nbytes as off_t);
    }

    if offset > flush_offset {
        pg_flush_data(dstfd, flush_offset, offset.wrapping_sub(flush_offset));
    }

    if CloseTransientFile(dstfd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", tofile)
        );
    }

    if CloseTransientFile(srcfd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", fromfile)
        );
    }

    pfree(buffer as *mut c_void);
}

/*
 * clone one file
 */
/* #if defined(HAVE_COPYFILE) && defined(COPYFILE_CLONE_FORCE) */
#[cfg(all(HAVE_COPYFILE, COPYFILE_CLONE_FORCE))]
unsafe fn clone_file(fromfile: *const c_char, tofile: *const c_char) {
    pg_func!(clone_file);

    if copyfile(
        fromfile,
        tofile,
        null_mut(),
        COPYFILE_CLONE_FORCE as copyfile_flags_t,
    ) < 0
    {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not clone file \"%s\" to \"%s\": %m",
                fromfile,
                tofile
            )
        );
    }
}

/* #elif defined(HAVE_COPY_FILE_RANGE) */
#[cfg(all(not(all(HAVE_COPYFILE, COPYFILE_CLONE_FORCE)), HAVE_COPY_FILE_RANGE))]
unsafe fn clone_file(fromfile: *const c_char, tofile: *const c_char) {
    pg_func!(clone_file);

    let srcfd: c_int;
    let dstfd: c_int;
    let mut nbytes: isize;

    srcfd = OpenTransientFile(fromfile, O_RDONLY | PG_BINARY);
    if srcfd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", fromfile)
        );
    }

    dstfd = OpenTransientFile(tofile, O_WRONLY | O_CREAT | O_EXCL | PG_BINARY);
    if dstfd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tofile)
        );
    }

    loop {
        /*
         * Don't copy too much at once, so we can check for interrupts from
         * time to time if it falls back to a slow copy.
         */
        CHECK_FOR_INTERRUPTS();
        pgstat_report_wait_start(WAIT_EVENT_COPY_FILE_COPY);
        nbytes = copy_file_range(srcfd, null_mut(), dstfd, null_mut(), 1024 * 1024, 0);
        if nbytes < 0 && *errno() != EINTR {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not clone file \"%s\" to \"%s\": %m",
                    fromfile,
                    tofile
                )
            );
        }
        pgstat_report_wait_end();
        if nbytes == 0 {
            break;
        }
    }

    if CloseTransientFile(dstfd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", tofile)
        );
    }

    if CloseTransientFile(srcfd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", fromfile)
        );
    }
}

/* #else */
#[cfg(not(any(all(HAVE_COPYFILE, COPYFILE_CLONE_FORCE), HAVE_COPY_FILE_RANGE)))]
unsafe fn clone_file(_fromfile: *const c_char, _tofile: *const c_char) {
    /* If there is no CLONE support this function should not be called. */
    pg_unreachable();
}
/* #endif */
