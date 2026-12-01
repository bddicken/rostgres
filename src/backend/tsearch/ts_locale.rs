/*-------------------------------------------------------------------------
 *
 * ts_locale.rs
 *		locale compatibility layer for tsearch
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/ts_locale.rs
 *
 * Ported from ts_locale.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(t_isalnum_with_len(_, _));
pg_check_decl!(t_isalnum_cstr(_));
pg_check_decl!(t_isalnum_unbounded(_));
pg_check_decl!(t_isalnum(_));
pg_check_decl!(t_isalpha_with_len(_, _));
pg_check_decl!(t_isalpha_cstr(_));
pg_check_decl!(t_isalpha_unbounded(_));
pg_check_decl!(t_isalpha(_));
pg_check_decl!(tsearch_readline_begin(_, _));
pg_check_decl!(tsearch_readline(_));
pg_check_decl!(tsearch_readline_end(_));

/* space for a single character plus a trailing NUL */
const WC_BUF_LEN: usize = 2;

/*
 * GENERATE_T_ISCLASS_DEF(character_class) defines four functions for a
 * character class; its expansions for alnum and alpha are written out below.
 */

/* GENERATE_T_ISCLASS_DEF(alnum) */

/* mblen shall be that of the first character */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn t_isalnum_with_len(ptr: *const c_char, mblen: c_int) -> c_int {
    pg_func!(t_isalnum_with_len);
    /* uninitialized in the C; filled in by pg_mb2wchar_with_len() */
    let mut wstr: [pg_wchar; WC_BUF_LEN] = [0; WC_BUF_LEN];
    let wlen: c_int;
    wlen = pg_mb2wchar_with_len(ptr, (&raw mut wstr).cast::<pg_wchar>(), mblen);
    Assert!(wlen <= 1);
    /* pass single character, or NUL if empty */
    /* the bool result is converted to int */
    pg_iswalnum(wstr[0], pg_database_locale()) as c_int
}

/* ptr shall point to a NUL-terminated string */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn t_isalnum_cstr(ptr: *const c_char) -> c_int {
    t_isalnum_with_len(ptr, pg_mblen_cstr(ptr))
}

/* ptr shall point to a string with pre-validated encoding */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn t_isalnum_unbounded(ptr: *const c_char) -> c_int {
    t_isalnum_with_len(ptr, pg_mblen_unbounded(ptr))
}

/* historical name for _unbounded */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn t_isalnum(ptr: *const c_char) -> c_int {
    t_isalnum_unbounded(ptr)
}

/* GENERATE_T_ISCLASS_DEF(alpha) */

/* mblen shall be that of the first character */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn t_isalpha_with_len(ptr: *const c_char, mblen: c_int) -> c_int {
    pg_func!(t_isalpha_with_len);
    /* uninitialized in the C; filled in by pg_mb2wchar_with_len() */
    let mut wstr: [pg_wchar; WC_BUF_LEN] = [0; WC_BUF_LEN];
    let wlen: c_int;
    wlen = pg_mb2wchar_with_len(ptr, (&raw mut wstr).cast::<pg_wchar>(), mblen);
    Assert!(wlen <= 1);
    /* pass single character, or NUL if empty */
    /* the bool result is converted to int */
    pg_iswalpha(wstr[0], pg_database_locale()) as c_int
}

/* ptr shall point to a NUL-terminated string */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn t_isalpha_cstr(ptr: *const c_char) -> c_int {
    t_isalpha_with_len(ptr, pg_mblen_cstr(ptr))
}

/* ptr shall point to a string with pre-validated encoding */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn t_isalpha_unbounded(ptr: *const c_char) -> c_int {
    t_isalpha_with_len(ptr, pg_mblen_unbounded(ptr))
}

/* historical name for _unbounded */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn t_isalpha(ptr: *const c_char) -> c_int {
    t_isalpha_unbounded(ptr)
}

/*
 * Set up to read a file using tsearch_readline().  This facility is
 * better than just reading the file directly because it provides error
 * context pointing to the specific line where a problem is detected.
 *
 * Expected usage is:
 *
 *		tsearch_readline_state trst;
 *
 *		if (!tsearch_readline_begin(&trst, filename))
 *			ereport(ERROR,
 *					(errcode(ERRCODE_CONFIG_FILE_ERROR),
 *					 errmsg("could not open stop-word file \"%s\": %m",
 *							filename)));
 *		while ((line = tsearch_readline(&trst)) != NULL)
 *			process line;
 *		tsearch_readline_end(&trst);
 *
 * Note that the caller supplies the ereport() for file open failure;
 * this is so that a custom message can be provided.  The filename string
 * passed to tsearch_readline_begin() must remain valid through
 * tsearch_readline_end().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsearch_readline_begin(
    stp: *mut tsearch_readline_state,
    filename: *const c_char,
) -> bool {
    (*stp).fp = AllocateFile(filename, c"r".as_ptr());
    if (*stp).fp.is_null() {
        return false;
    }
    (*stp).filename = filename;
    (*stp).lineno = 0;
    initStringInfo(&raw mut (*stp).buf);
    (*stp).curline = null_mut();
    /* Setup error traceback support for ereport() */
    (*stp).cb.callback = Some(tsearch_readline_callback);
    (*stp).cb.arg = stp as *mut c_void;
    (*stp).cb.previous = error_context_stack;
    error_context_stack = &raw mut (*stp).cb;
    true
}

/*
 * Read the next line from a tsearch data file (expected to be in UTF-8), and
 * convert it to database encoding if needed. The returned string is palloc'd.
 * NULL return means EOF.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsearch_readline(stp: *mut tsearch_readline_state) -> *mut c_char {
    let recoded: *mut c_char;

    /* Advance line number to use in error reports */
    (*stp).lineno += 1;

    /* Clear curline, it's no longer relevant */
    if !(*stp).curline.is_null() {
        if (*stp).curline != (*stp).buf.data {
            pfree((*stp).curline as *mut c_void);
        }
        (*stp).curline = null_mut();
    }

    /* Collect next line, if there is one */
    if !pg_get_line_buf((*stp).fp, &raw mut (*stp).buf) {
        return null_mut();
    }

    /* Validate the input as UTF-8, then convert to DB encoding if needed */
    /* the enum constant is converted to the int parameter */
    recoded = pg_any_to_server((*stp).buf.data, (*stp).buf.len, PG_UTF8 as c_int);

    /* Save the correctly-encoded string for possible error reports */
    (*stp).curline = recoded; /* might be equal to buf.data */

    /*
     * We always return a freshly pstrdup'd string.  This is clearly necessary
     * if pg_any_to_server() returned buf.data, and we need a second copy even
     * if encoding conversion did occur.  The caller is entitled to pfree the
     * returned string at any time, which would leave curline pointing to
     * recycled storage, causing problems if an error occurs after that point.
     * (It's preferable to return the result of pstrdup instead of the output
     * of pg_any_to_server, because the conversion result tends to be
     * over-allocated.  Since callers might save the result string directly
     * into a long-lived dictionary structure, we don't want it to be a larger
     * palloc chunk than necessary.  We'll reclaim the conversion result on
     * the next call.)
     */
    pstrdup(recoded)
}

/*
 * Close down after reading a file with tsearch_readline()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsearch_readline_end(stp: *mut tsearch_readline_state) {
    /* Suppress use of curline in any error reported below */
    if !(*stp).curline.is_null() {
        if (*stp).curline != (*stp).buf.data {
            pfree((*stp).curline as *mut c_void);
        }
        (*stp).curline = null_mut();
    }

    /* Release other resources */
    pfree((*stp).buf.data as *mut c_void);
    FreeFile((*stp).fp);

    /* Pop the error context stack */
    error_context_stack = (*stp).cb.previous;
}

/*
 * Error context callback for errors occurring while reading a tsearch
 * configuration file.
 *
 * Static in the C, but stored in an ErrorContextCallback as a C function
 * pointer, so it has the C ABI.
 */
unsafe extern "C" fn tsearch_readline_callback(arg: *mut c_void) {
    let stp: *mut tsearch_readline_state = arg as *mut tsearch_readline_state;

    /*
     * We can't include the text of the config line for errors that occur
     * during tsearch_readline() itself.  The major cause of such errors is
     * encoding violations, and we daren't try to print error messages
     * containing badly-encoded data.
     */
    if !(*stp).curline.is_null() {
        errcontext!(
            "line %d of configuration file \"%s\": \"%s\"",
            (*stp).lineno,
            (*stp).filename,
            (*stp).curline
        );
    } else {
        errcontext!(
            "line %d of configuration file \"%s\"",
            (*stp).lineno,
            (*stp).filename
        );
    }
}
