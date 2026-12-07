/*-------------------------------------------------------------------------
 *
 * pgsleep.rs
 *	   Portable delay handling.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * src/port/pgsleep.rs
 *
 * Ported from pgsleep.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

#[cfg(not(windows))]
use core::ffi::c_long;
#[cfg(not(windows))]
use core::mem::MaybeUninit;
#[cfg(not(windows))]
use core::ptr::null_mut;

#[cfg(not(windows))]
use pg_sys::*;

#[cfg(not(windows))]
pg_check_decl!(pg_usleep(_));

/*
 * In a Windows backend, we don't use this implementation, but rather
 * the signal-aware version in src/backend/port/win32/signal.c.
 */
/* #if defined(FRONTEND) || !defined(WIN32) */

/*
 * pg_usleep --- delay the specified number of microseconds.
 *
 * NOTE: Although the delay is specified in microseconds, older Unixen and
 * Windows use periodic kernel ticks to wake up, which might increase the delay
 * time significantly.  We've observed delay increases as large as 20
 * milliseconds on supported platforms.
 *
 * On machines where "long" is 32 bits, the maximum delay is ~2000 seconds.
 *
 * CAUTION: It's not a good idea to use long sleeps in the backend.  They will
 * silently return early if a signal is caught, but that doesn't include
 * latches being set on most OSes, and even signal handlers that set MyLatch
 * might happen to run before the sleep begins, allowing the full delay.
 * Better practice is to use WaitLatch() with a timeout, so that backends
 * respond to latches and signals promptly.
 */
/*
 * microsec is positive where the divisions are made, so neither the
 * quotient nor the remainder times 1000 can overflow a long; tv_sec is a
 * time_t and tv_nsec a long, as the C assigns them.
 */
#[cfg(not(windows))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_usleep(microsec: c_long) {
    if microsec > 0 {
        /* #ifndef WIN32 */
        let mut delay = MaybeUninit::<timespec>::uninit();

        (*delay.as_mut_ptr()).tv_sec = (microsec / 1000000) as time_t;
        (*delay.as_mut_ptr()).tv_nsec = (microsec % 1000000) * 1000;
        let _ = nanosleep(delay.as_ptr(), null_mut());
        /* #else */
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        /* #endif */
    }
}

/* #endif (defined(FRONTEND) || !defined(WIN32)) */
