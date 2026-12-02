/*-------------------------------------------------------------------------
 *
 * assert.rs
 *	  Assert support code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/error/assert.rs
 *
 * Ported from assert.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};

use pg_sys::libc::{abort, fflush, getpid, stderr};
use pg_sys::*;

pg_check_decl!(ExceptionalCondition(_, _, _));

/*
 * ExceptionalCondition - Handles the failure of an Assert()
 *
 * We intentionally do not go through elog() here, on the grounds of
 * wanting to minimize the amount of infrastructure that has to be
 * working to report an assertion failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExceptionalCondition(
    conditionName: *const c_char,
    fileName: *const c_char,
    lineNumber: c_int,
) -> ! {
    /* Report the failure on stderr (or local equivalent) */
    if conditionName.is_null() || fileName.is_null() {
        /* (int) getpid(): pid_t is an int on every supported platform */
        write_stderr!(
            "TRAP: ExceptionalCondition: bad arguments in PID %d\n",
            getpid()
        );
    } else {
        write_stderr!(
            "TRAP: failed Assert(\"%s\"), File: \"%s\", Line: %d, PID: %d\n",
            conditionName,
            fileName,
            lineNumber,
            getpid()
        );
    }

    /* Usually this shouldn't be needed, but make sure the msg went out */
    fflush(stderr);

    /* If we have support for it, dump a simple backtrace */
    #[cfg(HAVE_BACKTRACE_SYMBOLS)]
    {
        /* uninitialized in the C; backtrace() fills it */
        let mut buf: [*mut core::ffi::c_void; 100] = [core::ptr::null_mut(); 100];
        let nframes: c_int;

        /*
         * lengthof(buf) is a size_t; backtrace() takes and returns an int on
         * macOS and in glibc, a size_t in FreeBSD's libexecinfo, and the
         * conversions are the C's implicit ones.
         */
        nframes = backtrace(buf.as_mut_ptr(), buf.len() as _) as _;
        backtrace_symbols_fd(buf.as_ptr(), nframes as _, fileno(stderr));
    }

    /*
     * If configured to do so, sleep indefinitely to allow user to attach a
     * debugger.  It would be nice to use pg_usleep() here, but that can sleep
     * at most 2G usec or ~33 minutes, which seems too short.
     */
    #[cfg(SLEEP_ON_ASSERT)]
    sleep(1000000);

    abort();
}
