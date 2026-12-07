/*-------------------------------------------------------------------------
 *
 * pg_get_line.rs
 *	  fgets() with an expansible result buffer
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/pg_get_line.rs
 *
 * Ported from pg_get_line.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links this
 * port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_void};
use core::ptr::{null_mut, write_volatile};

use pg_sys::libc::{errno, strlen};
use pg_sys::*;

pg_check_decl!(pg_get_line(_, _));
pg_check_decl!(pg_get_line_buf(_, _));
pg_check_decl!(pg_get_line_append(_, _, _));

/*
 * pg_get_line()
 *
 * This is meant to be equivalent to fgets(), except that instead of
 * reading into a caller-supplied, fixed-size buffer, it reads into
 * a palloc'd (in frontend, really malloc'd) string, which is resized
 * as needed to handle indefinitely long input lines.  The caller is
 * responsible for pfree'ing the result string when appropriate.
 *
 * As with fgets(), returns NULL if there is a read error or if no
 * characters are available before EOF.  The caller can distinguish
 * these cases by checking ferror(stream).
 *
 * Since this is meant to be equivalent to fgets(), the trailing newline
 * (if any) is not stripped.  Callers may wish to apply pg_strip_crlf().
 *
 * Note that while I/O errors are reflected back to the caller to be
 * dealt with, an OOM condition for the palloc'd buffer will not be;
 * there'll be an ereport(ERROR) or exit(1) inside stringinfo.c.
 *
 * Also note that the palloc'd buffer is usually a lot longer than
 * strictly necessary, so it may be inadvisable to use this function
 * to collect lots of long-lived data.  A less memory-hungry option
 * is to use pg_get_line_buf() or pg_get_line_append() in a loop,
 * then pstrdup() each line.
 *
 * prompt_ctx can optionally be provided to allow this function to be
 * canceled via an existing SIGINT signal handler that will longjmp to the
 * specified place only when *(prompt_ctx->enabled) is true.  If canceled,
 * this function returns NULL, and prompt_ctx->canceled is set to true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_line(
    stream: *mut FILE,
    prompt_ctx: *mut PromptInterruptContext,
) -> *mut c_char {
    let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */

    initStringInfo(&raw mut buf);

    if !pg_get_line_append(stream, &raw mut buf, prompt_ctx) {
        /* ensure that free() doesn't mess up errno */
        let save_errno: c_int = *errno();

        pfree(buf.data as *mut c_void);
        *errno() = save_errno;
        return null_mut();
    }

    buf.data
}

/*
 * pg_get_line_buf()
 *
 * This has similar behavior to pg_get_line(), and thence to fgets(),
 * except that the collected data is returned in a caller-supplied
 * StringInfo buffer.  This is a convenient API for code that just
 * wants to read and process one line at a time, without any artificial
 * limit on line length.
 *
 * Returns true if a line was successfully collected (including the
 * case of a non-newline-terminated line at EOF).  Returns false if
 * there was an I/O error or no data was available before EOF.
 * (Check ferror(stream) to distinguish these cases.)
 *
 * In the false-result case, buf is reset to empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_line_buf(stream: *mut FILE, buf: StringInfo) -> bool {
    /* We just need to drop any data from the previous call */
    resetStringInfo(buf);
    pg_get_line_append(stream, buf, null_mut())
}

/*
 * pg_get_line_append()
 *
 * This has similar behavior to pg_get_line(), and thence to fgets(),
 * except that the collected data is appended to whatever is in *buf.
 * This is useful in preference to pg_get_line_buf() if the caller wants
 * to merge some lines together, e.g. to implement backslash continuation.
 *
 * Returns true if a line was successfully collected (including the
 * case of a non-newline-terminated line at EOF).  Returns false if
 * there was an I/O error or no data was available before EOF.
 * (Check ferror(stream) to distinguish these cases.)
 *
 * In the false-result case, the contents of *buf are logically unmodified,
 * though it's possible that the buffer has been resized.
 *
 * prompt_ctx can optionally be provided to allow this function to be
 * canceled via an existing SIGINT signal handler that will longjmp to the
 * specified place only when *(prompt_ctx->enabled) is true.  If canceled,
 * this function returns false, and prompt_ctx->canceled is set to true.
 */
/*
 * The C's sigsetjmp() into prompt_ctx->jmpbuf, made before the read loop
 * when prompt_ctx is given, stays in C (port/RULES.md, section 7):
 * sigsetjmp_into() sets the buffer and runs the read loop in a closure, and
 * is true when the caller's signal handler jumped back.  Without prompt_ctx
 * the C makes no sigsetjmp() and the loop runs directly.  The loop is
 * written once, as read_loop() below, which both paths call; its result is
 * the C's "return true" from inside the loop once a newline is collected.
 * The closure writes got_newline and nothing else of this frame, and that
 * is not read after a jump.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_line_append(
    stream: *mut FILE,
    buf: StringInfo,
    prompt_ctx: *mut PromptInterruptContext,
) -> bool {
    let orig_len: c_int = (*buf).len;
    let mut got_newline: bool = false;

    if !prompt_ctx.is_null() {
        if sigsetjmp_into((*prompt_ctx).jmpbuf, || {
            got_newline = read_loop(stream, buf, prompt_ctx, orig_len);
        }) {
            /* Got here with longjmp */
            (*prompt_ctx).canceled = true;
            /* Discard any data we collected before detecting error */
            (*buf).len = orig_len;
            *(*buf).data.offset(orig_len as isize) = b'\0' as c_char;
            return false;
        }
    } else {
        got_newline = read_loop(stream, buf, prompt_ctx, orig_len);
    }

    if got_newline {
        return true;
    }

    /* Check for I/O errors and EOF */
    if ferror(stream) != 0 || (*buf).len == orig_len {
        /* Discard any data we collected before detecting error */
        (*buf).len = orig_len;
        *(*buf).data.offset(orig_len as isize) = b'\0' as c_char;
        return false;
    }

    /* No newline at EOF, but we did collect some data */
    true
}

/*
 * The C's read loop of pg_get_line_append(), which has no function of its
 * own there (see above).  True where the C returns true from inside it,
 * false where it breaks out of it.
 */
unsafe fn read_loop(
    stream: *mut FILE,
    buf: StringInfo,
    prompt_ctx: *mut PromptInterruptContext,
    orig_len: c_int,
) -> bool {
    /* Loop until newline or EOF/error */
    loop {
        let res: *mut c_char;

        /* Enable longjmp while waiting for input */
        if !prompt_ctx.is_null() {
            write_volatile((*prompt_ctx).enabled, true as sig_atomic_t);
        }

        /* Read some data, appending it to whatever we already have */
        res = fgets(
            (*buf).data.offset((*buf).len as isize),
            (*buf).maxlen.wrapping_sub((*buf).len),
            stream,
        );

        /* Disable longjmp again, then break if fgets failed */
        if !prompt_ctx.is_null() {
            write_volatile((*prompt_ctx).enabled, false as sig_atomic_t);
        }

        if res.is_null() {
            break;
        }

        /* Got data, so update buf->len */
        (*buf).len = (*buf)
            .len
            .wrapping_add(strlen((*buf).data.offset((*buf).len as isize)) as c_int);

        /* Done if we have collected a newline */
        if (*buf).len > orig_len
            && *(*buf).data.offset(((*buf).len - 1) as isize) == b'\n' as c_char
        {
            return true;
        }

        /* Make some more room in the buffer, and loop to read more data */
        enlargeStringInfo(buf, 128);
    }
    false
}
