/*
 * This is adapted from FreeBSD's src/bin/mkdir/mkdir.c, which bears
 * the following copyright notice:
 *
 * Copyright (c) 1983, 1992, 1993
 *	The Regents of the University of California.  All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *	  notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *	  notice, this list of conditions and the following disclaimer in the
 *	  documentation and/or other materials provided with the distribution.
 * 4. Neither the name of the University nor the names of its contributors
 *	  may be used to endorse or promote products derived from this software
 *	  without specific prior written permission.
 *
 * THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

/*
 * src/port/pgmkdirp.rs
 *
 * Ported from pgmkdirp.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 */

use core::ffi::{c_char, c_int};
#[cfg(not(windows))]
use core::mem::MaybeUninit;

#[cfg(not(windows))]
use pg_sys::libc::S_ISDIR;
use pg_sys::libc::{EEXIST, errno};
use pg_sys::*;

pg_check_decl!(pg_mkdir_p(_, _));

/*
 * pg_mkdir_p --- create a directory and, if necessary, parent directories
 *
 * This is equivalent to "mkdir -p" except we don't complain if the target
 * directory already exists.
 *
 * We assume the path is in canonical form, i.e., uses / as the separator.
 *
 * omode is the file permissions bits for the target directory.  Note that any
 * parent directories that have to be created get permissions according to the
 * prevailing umask, but with u+wx forced on to ensure we can create there.
 * (We declare omode as int, not mode_t, to minimize dependencies for port.h.)
 *
 * Returns 0 on success, -1 (with errno set) on failure.
 *
 * Note that on failure, the path arg has been modified to show the particular
 * directory level we had problems with.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mkdir_p(path: *mut c_char, omode: c_int) -> c_int {
    let numask: mode_t;
    let oumask: mode_t;
    let mut last: c_int;
    let mut retval: c_int;
    let mut p: *mut c_char;

    retval = 0;
    p = path;

    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        /* skip network and drive specifiers for win32 */
        if strlen(p) >= 2 {
            if *p.offset(0) == b'/' as c_char && *p.offset(1) == b'/' as c_char {
                /* network drive */
                p = strchr(p.add(2), b'/' as c_int);
                if p.is_null() {
                    *errno() = EINVAL;
                    return -1;
                }
            } else if *p.offset(1) == b':' as c_char
                && ((*p.offset(0) >= b'a' as c_char && *p.offset(0) <= b'z' as c_char)
                    || (*p.offset(0) >= b'A' as c_char && *p.offset(0) <= b'Z' as c_char))
            {
                /* local drive */
                p = p.add(2);
            }
        }
    }
    /* #endif */

    /*
     * POSIX 1003.2: For each dir operand that does not name an existing
     * directory, effects equivalent to those caused by the following command
     * shall occur:
     *
     * mkdir -p -m $(umask -S),u+wx $(dirname dir) && mkdir [-m mode] dir
     *
     * We change the user's umask and then restore it, instead of doing
     * chmod's.  Note we assume umask() can't change errno.
     */
    oumask = umask(0);
    /*
     * The mask is computed in int where mode_t is 16 bits (macOS: oumask is
     * promoted) and in mode_t where it is unsigned int (glibc: the int is
     * converted); the bits are the same either way, and the value fits in
     * mode_t.
     */
    numask = ((oumask as c_int) & !(S_IWUSR | S_IXUSR)) as mode_t;
    let _ = umask(numask);

    if *p.offset(0) == b'/' as c_char {
        /* Skip leading '/'. */
        p = p.add(1);
    }
    /* for (last = 0; !last; ++p): the step is repeated before the continue */
    last = 0;
    while last == 0 {
        if *p.offset(0) == b'\0' as c_char {
            last = 1;
        } else if *p.offset(0) != b'/' as c_char {
            p = p.add(1);
            continue;
        }
        *p = b'\0' as c_char;
        if last == 0 && *p.offset(1) == b'\0' as c_char {
            last = 1;
        }

        if last != 0 {
            let _ = umask(oumask);
        }

        /* the int of the ?: is converted to mkdir()'s mode_t, as in the C */
        if mkdir(
            path,
            (if last != 0 {
                omode
            } else {
                S_IRWXU | S_IRWXG | S_IRWXO
            }) as mode_t,
        ) < 0
        {
            /*
             * If we got EEXIST because there's already a directory there,
             * don't complain.
             */
            /* #ifndef WIN32 */
            #[cfg(not(windows))]
            {
                let save_errno: c_int = *errno();
                let mut sb = MaybeUninit::<stat>::uninit();

                if save_errno != EEXIST
                    || stat(path, sb.as_mut_ptr()) != 0
                    || S_ISDIR((*sb.as_ptr()).st_mode) == 0
                {
                    /* Don't let stat replace mkdir's errno */
                    *errno() = save_errno;
                    retval = -1;
                    break;
                }
            }
            /* #else							/* WIN32 */ */
            #[cfg(windows)]
            {
                /*
                 * On Windows, stat() opens a handle and can transiently fail on a
                 * directory another process is concurrently creating.  Probe with
                 * a path-based attribute query instead: it requests only
                 * FILE_READ_ATTRIBUTES and is exempt from share-mode denial, so
                 * it reliably sees a concurrently-created directory.  We assume
                 * GetFileAttributes() won't change errno.
                 */
                let attr: DWORD = GetFileAttributes(path);

                if *errno() != EEXIST
                    || attr == INVALID_FILE_ATTRIBUTES
                    || (attr & FILE_ATTRIBUTE_DIRECTORY) == 0
                {
                    retval = -1;
                    break;
                }
            }
            /* #endif							/* WIN32 */ */
        }

        if last == 0 {
            *p = b'/' as c_char;
        }
        p = p.add(1);
    }

    /* ensure we restored umask */
    let _ = umask(oumask);

    retval
}
