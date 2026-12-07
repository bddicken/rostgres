/*-------------------------------------------------------------------------
 *
 * username.rs
 *	  get user name
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/common/username.rs
 *
 * Ported from username.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * #ifdef WIN32 is #[cfg(windows)].  pg_sys has no declarations of the
 * Windows API, so a Windows build fails to compile in the #[cfg(windows)]
 * code until they are added.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_long};
use core::ptr::null_mut;

use pg_sys::libc::{errno, stderr};
use pg_sys::*;

pg_check_decl!(get_user_name(_));
pg_check_decl!(get_user_name_or_exit(_));

/*
 * Returns the current user name in a static buffer
 * On error, returns NULL and sets *errstr to point to a palloc'd message
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_user_name(errstr: *mut *mut c_char) -> *const c_char {
    #[cfg(not(windows))]
    {
        let pw: *mut passwd;
        let user_id: uid_t = geteuid();

        *errstr = null_mut();

        *errno() = 0; /* clear errno before call */
        pw = getpwuid(user_id);
        if pw.is_null() {
            *errstr = psprintf!(
                _("could not look up effective user ID %ld: %s"),
                user_id as c_long,
                if *errno() != 0 {
                    pg_strerror(*errno())
                } else {
                    gettext(c"user does not exist".as_ptr())
                }
            );
            return core::ptr::null();
        }

        (*pw).pw_name
    }
    #[cfg(windows)]
    {
        /* Microsoft recommends buffer size of UNLEN+1, where UNLEN = 256 */
        /* "static" variable remains after function exit */
        static mut username: [c_char; 256 + 1] = [0; 256 + 1];
        let mut len: DWORD = size_of::<[c_char; 256 + 1]>() as DWORD;

        *errstr = null_mut();

        if GetUserName((&raw mut username).cast::<c_char>(), &raw mut len) == 0 {
            *errstr = psprintf!(
                _("user name lookup failure: error code %lu"),
                GetLastError()
            );
            return core::ptr::null();
        }

        (&raw const username).cast::<c_char>()
    }
}

/*
 * Returns the current user name in a static buffer or exits
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_user_name_or_exit(progname_: *const c_char) -> *const c_char {
    /* progname_ is the C's progname: `progname` is a static of pg_sys */
    let user_name: *const c_char;
    let mut errstr: *mut c_char = null_mut(); /* uninitialized in the C */

    user_name = get_user_name(&raw mut errstr);

    if user_name.is_null() {
        fprintf!(stderr, "%s: %s\n", progname_, errstr);
        exit(1);
    }
    user_name
}
