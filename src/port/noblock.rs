/*-------------------------------------------------------------------------
 *
 * noblock.rs
 *	  set a file descriptor as blocking or non-blocking
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/port/noblock.rs
 *
 * Ported from noblock.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

#[cfg(not(windows))]
use core::ffi::c_int;

use pg_sys::*;

pg_check_decl!(pg_set_noblock(_));
pg_check_decl!(pg_set_block(_));

/*
 * Put socket into nonblock mode.
 * Returns true on success, false on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_set_noblock(sock: pgsocket) -> bool {
    /* #if !defined(WIN32) */
    #[cfg(not(windows))]
    {
        let flags: c_int;

        flags = fcntl(sock, F_GETFL);
        if flags < 0 {
            return false;
        }
        if fcntl(sock, F_SETFL, flags | O_NONBLOCK) == -1 {
            return false;
        }
        true
    }
    /* #else */
    #[cfg(windows)]
    {
        let mut ioctlsocket_ret: core::ffi::c_ulong = 1;

        /* Returns non-0 on failure, while fcntl() returns -1 on failure */
        ioctlsocket(sock, FIONBIO, &raw mut ioctlsocket_ret) == 0
    }
    /* #endif */
}

/*
 * Put socket into blocking mode.
 * Returns true on success, false on failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_set_block(sock: pgsocket) -> bool {
    /* #if !defined(WIN32) */
    #[cfg(not(windows))]
    {
        let flags: c_int;

        flags = fcntl(sock, F_GETFL);
        if flags < 0 {
            return false;
        }
        if fcntl(sock, F_SETFL, flags & !O_NONBLOCK) == -1 {
            return false;
        }
        true
    }
    /* #else */
    #[cfg(windows)]
    {
        let mut ioctlsocket_ret: core::ffi::c_ulong = 0;

        /* Returns non-0 on failure, while fcntl() returns -1 on failure */
        ioctlsocket(sock, FIONBIO, &raw mut ioctlsocket_ret) == 0
    }
    /* #endif */
}
