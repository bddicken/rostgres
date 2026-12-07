/*-------------------------------------------------------------------------
 *
 * getpeereid.rs
 *		get peer userid for UNIX-domain socket connection
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/port/getpeereid.rs
 *
 * Ported from getpeereid.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links this
 * port.
 *
 * Meson compiles the C only where the C library has no getpeereid()
 * (!HAVE_GETPEEREID: Linux here, not macOS); crate.rs declares this module
 * under the same cfg.  Linux takes the SO_PEERCRED arm; the LOCAL_PEERCRED
 * (Debian GNU/kFreeBSD) and getpeerucred() (Solaris) arms have never been
 * compiled, and the bindings have none of their names.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
#[cfg(any(SO_PEERCRED, LOCAL_PEERCRED))]
use core::mem::MaybeUninit;

#[cfg(all(not(SO_PEERCRED), LOCAL_PEERCRED))]
use pg_sys::libc::cr_gid;
#[cfg(all(not(SO_PEERCRED), not(LOCAL_PEERCRED), not(HAVE_GETPEERUCRED)))]
use pg_sys::libc::errno;
use pg_sys::*;

pg_check_decl!(getpeereid(_, _, _));

/*
 * #include <sys/param.h>
 * #include <sys/socket.h>
 * #include <sys/un.h>
 * #include <unistd.h>
 * #ifdef HAVE_UCRED_H
 * #include <ucred.h>
 * #endif
 * #ifdef HAVE_SYS_UCRED_H
 * #include <sys/ucred.h>
 * #endif
 */

/*
 * BSD-style getpeereid() for platforms that lack it.
 */
#[unsafe(no_mangle)]
#[allow(unreachable_code)]
pub unsafe extern "C" fn getpeereid(sock: c_int, uid: *mut uid_t, gid: *mut gid_t) -> c_int {
    /* #if defined(SO_PEERCRED) */
    #[cfg(SO_PEERCRED)]
    {
        /* Linux: use getsockopt(SO_PEERCRED) */
        let mut peercred: MaybeUninit<ucred> = MaybeUninit::uninit();
        let mut so_len: socklen_t = size_of::<ucred>() as socklen_t;

        if getsockopt(
            sock,
            SOL_SOCKET as c_int,
            SO_PEERCRED as c_int,
            peercred.as_mut_ptr().cast(),
            &raw mut so_len,
        ) != 0
            || so_len as usize != size_of::<ucred>()
        {
            return -1;
        }
        *uid = (*peercred.as_ptr()).uid;
        *gid = (*peercred.as_ptr()).gid;
        return 0;
    }
    /* #elif defined(LOCAL_PEERCRED) */
    #[cfg(all(not(SO_PEERCRED), LOCAL_PEERCRED))]
    {
        /* Debian with FreeBSD kernel: use getsockopt(LOCAL_PEERCRED) */
        let mut peercred: MaybeUninit<xucred> = MaybeUninit::uninit();
        let mut so_len: socklen_t = size_of::<xucred>() as socklen_t;

        if getsockopt(
            sock,
            0,
            LOCAL_PEERCRED as c_int,
            peercred.as_mut_ptr().cast(),
            &raw mut so_len,
        ) != 0
            || so_len as usize != size_of::<xucred>()
            || (*peercred.as_ptr()).cr_version != XUCRED_VERSION as _
        {
            return -1;
        }
        *uid = (*peercred.as_ptr()).cr_uid;
        *gid = cr_gid(peercred.as_ptr()); /* peercred.cr_gid: a macro, cr_groups[0] */
        return 0;
    }
    /* #elif defined(HAVE_GETPEERUCRED) */
    #[cfg(all(not(SO_PEERCRED), not(LOCAL_PEERCRED), HAVE_GETPEERUCRED))]
    {
        /* Solaris: use getpeerucred() */
        let mut ucred: *mut ucred_t;

        ucred = core::ptr::null_mut(); /* must be initialized to NULL */
        if getpeerucred(sock, &raw mut ucred) == -1 {
            return -1;
        }

        *uid = ucred_geteuid(ucred);
        *gid = ucred_getegid(ucred);
        ucred_free(ucred);

        if *uid == (-1_i32) as uid_t || *gid == (-1_i32) as gid_t {
            return -1;
        }
        return 0;
    }
    /* #else */
    #[cfg(all(not(SO_PEERCRED), not(LOCAL_PEERCRED), not(HAVE_GETPEERUCRED)))]
    {
        let _ = (sock, uid, gid);
        /* No implementation available on this platform */
        *errno() = ENOSYS as c_int;
        -1
    }
    /* #endif */
}
