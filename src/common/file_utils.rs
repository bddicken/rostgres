/*-------------------------------------------------------------------------
 *
 * File-processing utility routines.
 *
 * Assorted utility functions to work on files.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/common/file_utils.rs
 *
 * Ported from file_utils.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};

use pg_sys::libc::{DT_DIR, DT_LNK, DT_REG, EINVAL, S_ISDIR, S_ISLNK, S_ISREG, errno, memmove};
use pg_sys::*;

pg_check_decl!(get_dirent_type(_, _, _, _));
pg_check_decl!(compute_remaining_iovec(_, _, _, _));
pg_check_decl!(pg_pwritev_with_retry(_, _, _, _));
pg_check_decl!(pg_pwrite_zeros(_, _, _));

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/*
 * Return the type of a directory entry.
 *
 * In frontend code, elevel should be a level from logging.h; in backend code
 * it should be a level from elog.h.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_dirent_type(
    path: *const c_char,
    de: *const dirent,
    look_through_symlinks: bool,
    elevel: c_int,
) -> PGFileType {
    pg_func!(get_dirent_type);
    let mut result: PGFileType;

    /*
     * Some systems tell us the type directly in the dirent struct, but that's
     * a BSD and Linux extension not required by POSIX.  Even when the
     * interface is present, sometimes the type is unknown, depending on the
     * filesystem.
     */
    /*
     * #if defined(DT_REG) && defined(DT_DIR) && defined(DT_LNK): <dirent.h>
     * defines all three on macOS, FreeBSD and in glibc (pg_sys::libc has
     * them for each; a platform without them fails to compile here).  The
     * #else branch, `result = PGFILETYPE_UNKNOWN;`, is compiled on none of
     * them.  d_type is an unsigned char, promoted to int for the
     * comparisons.
     */
    if (*de).d_type as c_int == DT_REG {
        result = PGFILETYPE_REG;
    } else if (*de).d_type as c_int == DT_DIR {
        result = PGFILETYPE_DIR;
    } else if (*de).d_type as c_int == DT_LNK && !look_through_symlinks {
        result = PGFILETYPE_LNK;
    } else {
        result = PGFILETYPE_UNKNOWN;
    }

    if result == PGFILETYPE_UNKNOWN {
        let mut fst: MaybeUninit<stat> = MaybeUninit::uninit();
        let sret: c_int;

        if look_through_symlinks {
            sret = stat(path, fst.as_mut_ptr());
        } else {
            sret = lstat(path, fst.as_mut_ptr());
        }

        if sret < 0 {
            result = PGFILETYPE_ERROR;
            // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
            ereport!(
                elevel,
                errcode_for_file_access(),
                errmsg!("could not stat file \"%s\": %m", path)
            );
        } else if S_ISREG((*fst.as_ptr()).st_mode) != 0 {
            result = PGFILETYPE_REG;
        } else if S_ISDIR((*fst.as_ptr()).st_mode) != 0 {
            result = PGFILETYPE_DIR;
        } else if S_ISLNK((*fst.as_ptr()).st_mode) != 0 {
            result = PGFILETYPE_LNK;
        }
    }

    result
}

/*
 * Compute what remains to be done after a possibly partial vectored read or
 * write.  The part of 'source' beginning after 'transferred' bytes is copied
 * to 'destination', and its length is returned.  'source' and 'destination'
 * may point to the same array, for in-place adjustment.  A return value of
 * zero indicates completion (for callers without a cheaper way to know that).
 */
#[unsafe(no_mangle)]
#[allow(clippy::ptr_eq)] /* the C's "source != destination" */
pub unsafe extern "C" fn compute_remaining_iovec(
    destination: *mut iovec,
    mut source: *const iovec,
    mut iovcnt: c_int,
    mut transferred: usize,
) -> c_int {
    pg_func!(compute_remaining_iovec);
    Assert!(iovcnt > 0);

    /* Skip wholly transferred iovecs. */
    while (*source).iov_len <= transferred {
        transferred -= (*source).iov_len;
        source = source.add(1);
        iovcnt -= 1;

        /* All iovecs transferred? */
        if iovcnt == 0 {
            /*
             * We don't expect the kernel to transfer more than we asked it
             * to, or something is out of sync.
             */
            Assert!(transferred == 0);
            return 0;
        }
    }

    /* Copy the remaining iovecs to the front of the array. */
    if source != destination as *const iovec {
        memmove(
            destination.cast::<c_void>(),
            source.cast::<c_void>(),
            size_of::<iovec>().wrapping_mul(iovcnt as usize),
        );
    }

    /* Adjust leading iovec, which may have been partially transferred. */
    Assert!((*destination).iov_len > transferred);
    (*destination).iov_base = (*destination)
        .iov_base
        .cast::<c_char>()
        .wrapping_add(transferred)
        .cast::<c_void>();
    (*destination).iov_len -= transferred;

    iovcnt
}

/*
 * pg_pwritev_with_retry
 *
 * Convenience wrapper for pg_pwritev() that retries on partial write.  If an
 * error is returned, it is unspecified how much has been written.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_pwritev_with_retry(
    fd: c_int,
    mut iov: *const iovec,
    mut iovcnt: c_int,
    mut offset: pgoff_t,
) -> isize {
    /* uninitialized in the C */
    let mut iov_copy: [MaybeUninit<iovec>; PG_IOV_MAX as usize] =
        [const { MaybeUninit::uninit() }; PG_IOV_MAX as usize];
    let mut sum: isize = 0;
    let mut part: isize;

    /* We'd better have space to make a copy, in case we need to retry. */
    if iovcnt > PG_IOV_MAX as c_int {
        *errno() = EINVAL;
        return -1;
    }

    loop {
        /* Write as much as we can. */
        part = pg_pwritev(fd, iov, iovcnt, offset);
        if part < 0 {
            return -1;
        }

        #[cfg(SIMULATE_SHORT_WRITE)]
        {
            part = Min(part, 4096);
        }

        /* Count our progress. */
        sum = sum.wrapping_add(part);
        offset = offset.wrapping_add(part as pgoff_t);

        /*
         * See what is left.  On the first loop we used the caller's array,
         * but in later loops we'll use our local copy that we are allowed to
         * mutate.
         */
        iovcnt = compute_remaining_iovec(
            iov_copy.as_mut_ptr().cast::<iovec>(),
            iov,
            iovcnt,
            part as usize,
        );
        iov = iov_copy.as_ptr().cast::<iovec>();
        if !(iovcnt > 0) {
            break;
        }
    }

    sum
}

/*
 * pg_pwrite_zeros
 *
 * Writes zeros to file worth "size" bytes at "offset" (from the start of the
 * file), using vectored I/O.
 *
 * Returns the total amount of data written.  On failure, a negative value
 * is returned with errno set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_pwrite_zeros(fd: c_int, size: usize, mut offset: pgoff_t) -> isize {
    pg_func!(pg_pwrite_zeros);
    static zbuffer: PGIOAlignedBlock = PGIOAlignedBlock {
        data: [0; BLCKSZ as usize],
    }; /* worth BLCKSZ */
    /* unconstify(PGIOAlignedBlock *, &zbuffer)->data: nothing writes through it */
    let zerobuf_addr: *mut c_void = (&raw const zbuffer.data).cast_mut().cast::<c_void>();
    /* uninitialized in the C */
    let mut iov: [MaybeUninit<iovec>; PG_IOV_MAX as usize] =
        [const { MaybeUninit::uninit() }; PG_IOV_MAX as usize];
    let mut remaining_size: usize = size;
    let mut total_written: isize = 0;

    /* Loop, writing as many blocks as we can for each system call. */
    while remaining_size > 0 {
        let mut iovcnt: c_int = 0;
        let written: isize;

        while iovcnt < PG_IOV_MAX as c_int && remaining_size > 0 {
            let this_iov_size: usize;
            let iov_i: *mut iovec = iov.as_mut_ptr().add(iovcnt as usize).cast::<iovec>();

            (*iov_i).iov_base = zerobuf_addr;

            if remaining_size < BLCKSZ as usize {
                this_iov_size = remaining_size;
            } else {
                this_iov_size = BLCKSZ as usize;
            }

            (*iov_i).iov_len = this_iov_size;
            remaining_size -= this_iov_size;
            iovcnt += 1;
        }

        written = pg_pwritev_with_retry(fd, iov.as_ptr().cast::<iovec>(), iovcnt, offset);

        if written < 0 {
            return written;
        }

        offset = offset.wrapping_add(written as pgoff_t);
        total_written = total_written.wrapping_add(written);
    }

    Assert!(total_written as usize == size);

    total_written
}
