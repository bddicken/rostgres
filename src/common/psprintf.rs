/*-------------------------------------------------------------------------
 *
 * psprintf.rs
 *		sprintf into an allocated-on-demand buffer
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/psprintf.rs
 *
 * Ported from psprintf.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{VaList, c_char, c_int, c_void};
use core::mem::ManuallyDrop;

use pg_sys::libc::errno;
use pg_sys::*;

pg_check_decl!(psprintf(_, ...));
/*
 * pg_check_decl!(pvsnprintf(_, _, _, _)), written out: the macro's inferred
 * pointer type cannot hold the lifetime of VaList<'_>, so the type is
 * spelled, for every lifetime, and both functions must coerce to it (as
 * for vwrite_stderr in utils/error/elog.rs).
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [for<'a> unsafe extern "C" fn(
            *mut c_char,
            usize,
            *const c_char,
            VaList<'a>,
        ) -> usize; 2] = [pg_sys::pvsnprintf, pvsnprintf];
    }
};

/*
 * psprintf
 *
 * Format text data under the control of fmt (an sprintf-style format string)
 * and return it in an allocated-on-demand buffer.  The buffer is allocated
 * with palloc in the backend, or malloc in frontend builds.  Caller is
 * responsible to free the buffer when no longer needed, if appropriate.
 *
 * Errors are not returned to the caller, but are reported via elog(ERROR)
 * in the backend, or printf-to-stderr-and-exit() in frontend builds.
 * One should therefore think twice about using this in libpq.
 */
/*
 * The C's va_start() and va_end() bracket each formatting attempt, so every
 * pass reads the arguments from the first.  Here the variadic parameter is
 * kept unread in a ManuallyDrop (an error leaves this frame by longjmp), and
 * each pass hands pvsnprintf() a clone of it: va_copy of a list nothing has
 * advanced, which is where the C's va_start puts its list, and which the
 * callee consumes (port/RULES.md, section 3).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn psprintf(fmt: *const c_char, args: ...) -> *mut c_char {
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let save_errno: c_int = *errno();
    let mut len: usize = 128; /* initial assumption about buffer size */

    loop {
        let result: *mut c_char;
        let newlen: usize;

        /*
         * Allocate result buffer.  Note that in frontend this maps to malloc
         * with exit-on-error.
         */
        result = palloc(len) as *mut c_char;

        /* Try to format the data. */
        *errno() = save_errno;
        /* va_start(args, fmt); newlen = pvsnprintf(result, len, fmt, args); va_end(args); */
        newlen = pvsnprintf(result, len, fmt, (*args).clone());

        if newlen < len {
            return result; /* success */
        }

        /* Release buffer and loop around to try again with larger len. */
        pfree(result as *mut c_void);
        len = newlen;
    }
}

/*
 * pvsnprintf
 *
 * Attempt to format text data under the control of fmt (an sprintf-style
 * format string) and insert it into buf (which has length len).
 *
 * If successful, return the number of bytes emitted, not counting the
 * trailing zero byte.  This will always be strictly less than len.
 *
 * If there's not enough space in buf, return an estimate of the buffer size
 * needed to succeed (this *must* be more than the given len, else callers
 * might loop infinitely).
 *
 * Other error cases do not return, but exit via elog(ERROR) or exit().
 * Hence, this shouldn't be used inside libpq.
 *
 * Caution: callers must be sure to preserve their entry-time errno
 * when looping, in case the fmt contains "%m".
 *
 * Note that the semantics of the return value are not exactly C99's.
 * First, we don't promise that the estimated buffer size is exactly right;
 * callers must be prepared to loop multiple times to get the right size.
 * (Given a C99-compliant vsnprintf, that won't happen, but it is rumored
 * that some implementations don't always return the same value ...)
 * Second, we return the recommended buffer size, not one less than that;
 * this lets overflow concerns be handled here rather than in the callers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pvsnprintf(
    buf: *mut c_char,
    len: usize,
    fmt: *const c_char,
    args: VaList<'_>,
) -> usize {
    pg_func!(pvsnprintf);
    let nprinted: c_int;

    /* vsnprintf(buf, len, fmt, args): port.h's #define makes it pg_vsnprintf */
    nprinted = pg_vsnprintf(buf, len, fmt, args);

    /* We assume failure means the fmt is bogus, hence hard failure is OK */
    if nprinted < 0 {
        elog!(ERROR, "vsnprintf failed: %m with format string \"%s\"", fmt);
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }

    if (nprinted as usize) < len {
        /* Success.  Note nprinted does not include trailing null. */
        return nprinted as usize;
    }

    /*
     * We assume a C99-compliant vsnprintf, so believe its estimate of the
     * required space, and add one for the trailing null.  (If it's wrong, the
     * logic will still work, but we may loop multiple times.)
     *
     * Choke if the required space would exceed MaxAllocSize.  Note we use
     * this palloc-oriented overflow limit even when in frontend.
     */
    if nprinted as usize > MaxAllocSize - 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("out of memory")
        );
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }

    /* nprinted + 1: int arithmetic, converted to size_t on return */
    nprinted.wrapping_add(1) as usize
}
