/*-------------------------------------------------------------------------
 *
 * elog.rs
 *	  error logging and reporting
 *
 * Because of the extremely high rate at which log messages can be generated,
 * we need to be mindful of the performance cost of obtaining any information
 * that may be logged.  Also, it's important to keep in mind that this code may
 * get called from within an aborted transaction, in which case operations
 * such as syscache lookups are unsafe.
 *
 * Some notes about recursion and errors during error processing:
 *
 * We need to be robust about recursive-error scenarios --- for example,
 * if we run out of memory, it's important to be able to report that fact.
 * There are a number of considerations that go into this.
 *
 * First, distinguish between re-entrant use and actual recursion.  It
 * is possible for an error or warning message to be emitted while the
 * parameters for an error message are being computed.  In this case
 * errstart has been called for the outer message, and some field values
 * may have already been saved, but we are not actually recursing.  We handle
 * this by providing a (small) stack of ErrorData records.  The inner message
 * can be computed and sent without disturbing the state of the outer message.
 * (If the inner message is actually an error, this isn't very interesting
 * because control won't come back to the outer message generator ... but
 * if the inner message is only debug or log data, this is critical.)
 *
 * Second, actual recursion will occur if an error is reported by one of
 * the elog.c routines or something they call.  By far the most probable
 * scenario of this sort is "out of memory"; and it's also the nastiest
 * to handle because we'd likely also run out of memory while trying to
 * report this error!  Our escape hatch for this case is to reset the
 * ErrorContext to empty before trying to process the inner error.  Since
 * ErrorContext is guaranteed to have at least 8K of space in it (see mcxt.c),
 * we should be able to process an "out of memory" message successfully.
 * Since we lose the prior error state due to the reset, we won't be able
 * to return to processing the original error, but we wouldn't have anyway.
 * (NOTE: the escape hatch is not used for recursive situations where the
 * inner message is of less than ERROR severity; in that case we just
 * try to process it and return normally.  Usually this will work, but if
 * it ends up in infinite recursion, we will PANIC due to error stack
 * overflow.)
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/error/elog.rs
 *
 * Ported from elog.c.
 *
 * Port notes.
 *
 * The C-variadic functions (errmsg() and its siblings, format_elog_string()
 * and write_stderr()) are defined as such (port/RULES.md, section 3).  Each
 * keeps its argument list unread in a ManuallyDrop<VaList>; where the C does
 * va_start(), hands the list on and does va_end() (the formatting loop of
 * EVALUATE_MESSAGE, and write_stderr()), the callee gets a clone of the
 * unread list, which is what a fresh va_start() gives.  vwrite_stderr()
 * takes a VaList, declared by hand in pg_sys (include/utils/elog.rs), and
 * hands it to pg_vfprintf(), likewise declared by hand (include/port.rs).
 *
 * The two macros EVALUATE_MESSAGE and EVALUATE_MESSAGE_PLURAL are
 * macro_rules! of the same names.  Their C bodies use the enclosing
 * function's locals fmt (or fmt_singular, fmt_plural and n) and edata and
 * its variadic parameter; macro_rules! hygiene hides a caller's locals from
 * the macro's body, so those are passed in, before a semicolon, ahead of the
 * C's own arguments.
 *
 * In this file the C redefines `_(x)` as err_gettext(x).  So every `_("..")`
 * is err_gettext(c".."), and a printf-style call whose format the C
 * translates, `appendStringInfo(buf, _("fmt"), ...)`, is the local macro
 * appendStringInfo_err_gettext!, which checks the literal against the
 * arguments at compile time and passes err_gettext(literal).  (Without
 * ENABLE_NLS, as in both builds here, err_gettext() returns its argument.)
 *
 * The C computes `&errordata[errordata_stack_depth]` at the top of most
 * functions, before CHECK_STACK_DEPTH() has checked that the depth is not
 * -1; the pointer is read only after the check.  errordata_ptr() computes
 * the same address with wrapping arithmetic, which is defined for any index.
 *
 * pg_re_throw() and ReThrowError() are pg_noreturn in elog.h, but bindgen
 * does not carry that over to their bindings (it does for
 * ExceptionalCondition()), and pg_check_decl! ties each definition to its
 * binding; so they return `()` here, and each ends in a call of type `!`.
 *
 * #ifdef WIN32 is #[cfg(windows)] and #ifdef _MSC_VER is
 * #[cfg(target_env = "msvc")], as in main.rs.  pg_sys has no declarations
 * of the Windows API, so a Windows build fails to compile in that code until
 * they are added.  #ifdef HAVE_SYSLOG, HAVE_BACKTRACE_SYMBOLS and
 * ENABLE_NLS are the cfgs of the same names (src/pg_sys/config_cfgs.rs).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, VaList, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use core::mem::{ManuallyDrop, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    EACCES, EEXIST, ENOENT, ENOTDIR, EPERM, abort, errno, fflush, isspace, memcpy, memset, stderr,
    stdout, strchr, strcmp, strlen, strrchr, strspn,
};
use pg_sys::*;

pg_check_decl!(message_level_is_interesting(_));
pg_check_decl!(in_error_recursion_trouble());
pg_check_decl!(errstart_cold(_, _));
pg_check_decl!(errstart(_, _));
pg_check_decl!(errfinish(_, _, _));
pg_check_decl!(errsave_start(_, _));
pg_check_decl!(errsave_finish(_, _, _, _));
pg_check_decl!(errcode(_));
pg_check_decl!(errcode_for_file_access());
pg_check_decl!(errcode_for_socket_access());
pg_check_decl!(errmsg(_, ...));
pg_check_decl!(errbacktrace());
pg_check_decl!(errmsg_internal(_, ...));
pg_check_decl!(errmsg_plural(_, _, _, ...));
pg_check_decl!(errdetail(_, ...));
pg_check_decl!(errdetail_internal(_, ...));
pg_check_decl!(errdetail_log(_, ...));
pg_check_decl!(errdetail_log_plural(_, _, _, ...));
pg_check_decl!(errdetail_plural(_, _, _, ...));
pg_check_decl!(errhint(_, ...));
pg_check_decl!(errhint_internal(_, ...));
pg_check_decl!(errhint_plural(_, _, _, ...));
pg_check_decl!(errcontext_msg(_, ...));
pg_check_decl!(set_errcontext_domain(_));
pg_check_decl!(errhidestmt(_));
pg_check_decl!(errhidecontext(_));
pg_check_decl!(errposition(_));
pg_check_decl!(internalerrposition(_));
pg_check_decl!(internalerrquery(_));
pg_check_decl!(err_generic_string(_, _));
pg_check_decl!(geterrcode());
pg_check_decl!(geterrposition());
pg_check_decl!(getinternalerrposition());
pg_check_decl!(pre_format_elog_string(_, _));
pg_check_decl!(format_elog_string(_, ...));
pg_check_decl!(EmitErrorReport());
pg_check_decl!(CopyErrorData());
pg_check_decl!(FreeErrorData(_));
pg_check_decl!(FlushErrorState());
pg_check_decl!(ThrowErrorData(_));
pg_check_decl!(ReThrowError(_));
pg_check_decl!(pg_re_throw());
pg_check_decl!(GetErrorContextStack());
pg_check_decl!(HaveCompleteError());
pg_check_decl!(DebugFileOpen());
pg_check_decl!(check_log_min_messages(_, _, _));
pg_check_decl!(assign_log_min_messages(_, _));
pg_check_decl!(check_backtrace_functions(_, _, _));
pg_check_decl!(assign_backtrace_functions(_, _));
pg_check_decl!(check_log_destination(_, _, _));
pg_check_decl!(assign_log_destination(_, _));
pg_check_decl!(assign_syslog_ident(_, _));
pg_check_decl!(assign_syslog_facility(_, _));
pg_check_decl!(get_formatted_log_time());
pg_check_decl!(reset_formatted_start_time());
pg_check_decl!(get_formatted_start_time());
pg_check_decl!(check_log_of_query(_));
pg_check_decl!(get_backend_type_for_log());
pg_check_decl!(log_status_format(_, _, _));
pg_check_decl!(unpack_sql_state(_));
pg_check_decl!(write_pipe_chunks(_, _, _));
pg_check_decl!(error_severity(_));
pg_check_decl!(write_stderr(_, ...));
/*
 * pg_check_decl!(vwrite_stderr(_, _)), written out: the macro's inferred
 * pointer type cannot hold the lifetime of VaList<'_>, so the type is
 * spelled, for every lifetime, and both functions must coerce to it.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [for<'a> unsafe extern "C" fn(*const c_char, VaList<'a>); 2] =
            [pg_sys::vwrite_stderr, vwrite_stderr];
    }
};

/* PG_TEXTDOMAIN("postgres"): ("postgres" "-" PG_MAJORVERSION), written out */
const PG_TEXTDOMAIN_postgres: &CStr = c"postgres-19";

/* ... and checked against PG_MAJORVERSION */
const _: () = {
    let full = PG_TEXTDOMAIN_postgres.to_bytes();
    let prefix = b"postgres-";
    let major = PG_MAJORVERSION.to_bytes();
    assert!(full.len() == prefix.len() + major.len());
    let mut i = 0;
    while i < prefix.len() {
        assert!(full[i] == prefix[i]);
        i += 1;
    }
    let mut j = 0;
    while j < major.len() {
        assert!(full[prefix.len() + j] == major[j]);
        j += 1;
    }
};

/* In this module, access gettext() via err_gettext() */
/*
 * #undef _
 * #define _(x) err_gettext(x)
 *
 * (see the port notes at the top: `_("..")` is err_gettext(c".."), and
 * appendStringInfo(buf, _("fmt"), ...) is appendStringInfo_err_gettext!)
 */

/// `appendStringInfo(buf, _("fmt"), args...)` with this file's `_()`,
/// err_gettext().  The literal is checked against the arguments at compile
/// time by the appendStringInfo! call in the branch that never runs; the
/// call that runs passes err_gettext(literal), and each argument as written
/// (every caller passes the C's own types: int and char pointers).
macro_rules! appendStringInfo_err_gettext {
    ($buf:expr, $fmt:literal $(, $arg:expr)* $(,)?) => {{
        /* the format checked against the arguments; never run */
        if false {
            appendStringInfo!($buf, $fmt $(, $arg)*);
        }
        appendStringInfo(
            $buf,
            err_gettext(::core::concat!($fmt, "\0").as_ptr().cast::<c_char>())
            $(, $arg)*
        )
    }};
}

/* Global variables */
#[unsafe(no_mangle)]
pub static mut error_context_stack: *mut ErrorContextCallback = null_mut();

#[unsafe(no_mangle)]
pub static mut PG_exception_stack: *mut sigjmp_buf = null_mut();

/*
 * Hook for intercepting messages before they are sent to the server log.
 * Note that the hook will not get called for messages that are suppressed
 * by log_min_messages.  Also note that logging hooks implemented in preload
 * libraries will miss any log messages that are generated before the
 * library is loaded.
 */
#[unsafe(no_mangle)]
pub static mut emit_log_hook: emit_log_hook_type = None;

/* GUC parameters */
#[unsafe(no_mangle)]
pub static mut Log_error_verbosity: c_int = PGERROR_DEFAULT as c_int;
#[unsafe(no_mangle)]
pub static mut Log_line_prefix: *mut c_char = null_mut(); /* format for extra log line info */
#[unsafe(no_mangle)]
pub static mut Log_destination: c_int = LOG_DESTINATION_STDERR;
#[unsafe(no_mangle)]
pub static mut Log_destination_string: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut syslog_sequence_numbers: bool = true;
#[unsafe(no_mangle)]
pub static mut syslog_split_messages: bool = true;

/* Processed form of backtrace_functions GUC */
static mut backtrace_function_list: *mut c_char = null_mut(); /* no initializer in the C */

/*
 * Max string length to send to syslog().  Note that this doesn't count the
 * sequence-number prefix we add, and of course it doesn't count the prefix
 * added by syslog itself.  Solaris and sysklogd truncate the final message
 * at 1024 bytes, so this value leaves 124 bytes for those prefixes.  (Most
 * other syslog implementations seem to have limits of 2KB or so.)
 */
/* #ifndef PG_SYSLOG_LIMIT: nothing defines it before this point */
#[cfg(HAVE_SYSLOG)]
const PG_SYSLOG_LIMIT: c_int = 900;

#[cfg(HAVE_SYSLOG)]
static mut openlog_done: bool = false;
#[cfg(HAVE_SYSLOG)]
static mut syslog_ident: *mut c_char = null_mut();
#[cfg(HAVE_SYSLOG)]
static mut syslog_facility: c_int = LOG_LOCAL0;

#[cfg(target_env = "msvc")]
static mut backtrace_symbols_initialized: bool = false;
#[cfg(target_env = "msvc")]
static mut backtrace_process: HANDLE = null_mut();

/* We provide a small stack of ErrorData records for re-entrant cases */
const ERRORDATA_STACK_SIZE: c_int = 5;

/* no initializer in the C: all zeroes */
static mut errordata: [ErrorData; ERRORDATA_STACK_SIZE as usize] =
    unsafe { core::mem::MaybeUninit::zeroed().assume_init() };

/* These flags should migrate into ErrorData, but for now keep them here */
static mut errordata_complete: [bool; ERRORDATA_STACK_SIZE as usize] =
    [false; ERRORDATA_STACK_SIZE as usize]; /* no initializer in the C */

static mut errordata_stack_depth: c_int = -1; /* index of topmost active frame */

static mut recursion_depth: c_int = 0; /* to detect actual recursion */

/*
 * Saved timeval and buffers for formatted timestamps that might be used by
 * log_line_prefix, csv logs and JSON logs.
 */
static mut saved_timeval: timeval = unsafe { core::mem::MaybeUninit::zeroed().assume_init() }; /* no initializer in the C */
static mut saved_timeval_set: bool = false;

const FORMATTED_TS_LEN: usize = 128;
static mut formatted_start_time: [c_char; FORMATTED_TS_LEN] = [0; FORMATTED_TS_LEN]; /* no initializer in the C */
static mut formatted_log_time: [c_char; FORMATTED_TS_LEN] = [0; FORMATTED_TS_LEN]; /* no initializer in the C */

/// `&errordata[i]`.  The C computes this address at the top of most
/// functions, where i may still be -1 (CHECK_STACK_DEPTH() then reports
/// "errstart was not called" before anything reads it); wrapping arithmetic
/// gives the same address and is defined for any i.
#[inline(always)]
unsafe fn errordata_ptr(i: c_int) -> *mut ErrorData {
    (&raw mut errordata)
        .cast::<ErrorData>()
        .wrapping_offset(i as isize)
}

/// `&errordata_complete[i]`, for an i between 0 and ERRORDATA_STACK_SIZE - 1.
#[inline(always)]
unsafe fn errordata_complete_ptr(i: c_int) -> *mut bool {
    (&raw mut errordata_complete).cast::<bool>().add(i as usize)
}

/* Macro for checking errordata_stack_depth is reasonable */
/*
 * #define CHECK_STACK_DEPTH() \
 *     do { \
 *         if (errordata_stack_depth < 0) \
 *         { \
 *             errordata_stack_depth = -1; \
 *             ereport(ERROR, (errmsg_internal("errstart was not called"))); \
 *         } \
 *     } while (0)
 *
 * A macro here as well: its ereport() reports the __func__ of the function
 * it is written in (that function's pg_func!).
 */
macro_rules! CHECK_STACK_DEPTH {
    () => {
        if errordata_stack_depth < 0 {
            errordata_stack_depth = -1;
            ereport!(ERROR, errmsg_internal!("errstart was not called"));
        }
    };
}

/*
 * static const char *err_gettext(const char *str) pg_attribute_format_arg(1);
 * static ErrorData *get_error_stack_entry(void);
 * static void set_stack_entry_domain(ErrorData *edata, const char *domain);
 * static void set_stack_entry_location(ErrorData *edata,
 *                                      const char *filename, int lineno,
 *                                      const char *funcname);
 * static bool matches_backtrace_functions(const char *funcname);
 * static pg_noinline void set_backtrace(ErrorData *edata, int num_skip);
 * static void backtrace_cleanup(int code, Datum arg);
 * static void set_errdata_field(MemoryContextData *cxt, char **ptr, const char *str);
 * static void FreeErrorDataContents(ErrorData *edata);
 * static int  log_min_messages_cmp(const ListCell *a, const ListCell *b);
 * static void write_console(const char *line, int len);
 * static const char *process_log_prefix_padding(const char *p, int *ppadding);
 * static void log_line_prefix(StringInfo buf, ErrorData *edata);
 * static void send_message_to_server_log(ErrorData *edata);
 * static void send_message_to_frontend(ErrorData *edata);
 * static void append_with_tabs(StringInfo buf, const char *str);
 */

/*
 * is_log_level_output -- is elevel logically >= log_min_level?
 *
 * We use this for tests that should consider LOG to sort out-of-order,
 * between ERROR and FATAL.  Generally this is the right thing for testing
 * whether a message should go to the postmaster log, whereas a simple >=
 * test is correct for testing whether the message should go to the client.
 */
#[inline]
fn is_log_level_output(elevel: c_int, log_min_level: c_int) -> bool {
    if elevel == LOG || elevel == LOG_SERVER_ONLY {
        if log_min_level == LOG || log_min_level <= ERROR {
            return true;
        }
    } else if elevel == WARNING_CLIENT_ONLY || elevel == FATAL_CLIENT_ONLY {
        /* never sent to log, regardless of log_min_level */
        return false;
    } else if log_min_level == LOG {
        /* elevel != LOG */
        if elevel >= FATAL {
            return true;
        }
    }
    /* Neither is LOG */
    else if elevel >= log_min_level {
        return true;
    }

    false
}

/*
 * Policy-setting subroutines.  These are fairly simple, but it seems wise
 * to have the code in just one place.
 */

/*
 * should_output_to_server --- should message of given elevel go to the log?
 */
#[inline]
unsafe fn should_output_to_server(elevel: c_int) -> bool {
    /* log_min_messages[MyBackendType]: an array of BACKEND_NUM_TYPES ints */
    is_log_level_output(
        elevel,
        *(&raw const log_min_messages)
            .cast::<c_int>()
            .add(MyBackendType as usize),
    )
}

/*
 * should_output_to_client --- should message of given elevel go to the client?
 */
#[inline]
unsafe fn should_output_to_client(elevel: c_int) -> bool {
    if whereToSendOutput == DestRemote && elevel != LOG_SERVER_ONLY {
        /*
         * client_min_messages is honored only after we complete the
         * authentication handshake.  This is required both for security
         * reasons and because many clients can't handle NOTICE messages
         * during authentication.
         */
        if ClientAuthInProgress {
            return elevel >= ERROR;
        } else {
            return elevel >= client_min_messages || elevel == INFO;
        }
    }
    false
}

/*
 * message_level_is_interesting --- would ereport/elog do anything?
 *
 * Returns true if ereport/elog with this elevel will not be a no-op.
 * This is useful to short-circuit any expensive preparatory work that
 * might be needed for a logging message.  There is no point in
 * prepending this to a bare ereport/elog call, however.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C's if and return */
pub unsafe extern "C" fn message_level_is_interesting(elevel: c_int) -> bool {
    /*
     * Keep this in sync with the decision-making in errstart().
     */
    if elevel >= ERROR || should_output_to_server(elevel) || should_output_to_client(elevel) {
        return true;
    }
    false
}

/*
 * in_error_recursion_trouble --- are we at risk of infinite error recursion?
 *
 * This function exists to provide common control of various fallback steps
 * that we take if we think we are facing infinite error recursion.  See the
 * callers for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn in_error_recursion_trouble() -> bool {
    /* Pull the plug if recurse more than once */
    recursion_depth > 2
}

/*
 * One of those fallback steps is to stop trying to localize the error
 * message, since there's a significant probability that that's exactly
 * what's causing the recursion.
 */
#[inline]
unsafe fn err_gettext(str: *const c_char) -> *const c_char {
    #[cfg(ENABLE_NLS)]
    {
        if in_error_recursion_trouble() {
            str
        } else {
            gettext(str)
        }
    }
    #[cfg(not(ENABLE_NLS))]
    {
        str
    }
}

/*
 * errstart_cold
 *		A simple wrapper around errstart, but hinted to be "cold".  Supporting
 *		compilers are more likely to move code for branches containing this
 *		function into an area away from the calling function's code.  This can
 *		result in more commonly executed code being more compact and fitting
 *		on fewer cache lines.
 */
#[cold]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errstart_cold(elevel: c_int, domain: *const c_char) -> bool {
    errstart(elevel, domain)
}

/*
 * errstart --- begin an error-reporting cycle
 *
 * Create and initialize error stack entry.  Subsequently, errmsg() and
 * perhaps other routines will be called to further populate the stack entry.
 * Finally, errfinish() will be called to actually process the error report.
 *
 * Returns true in normal case.  Returns false to short-circuit the error
 * report (if it's a warning or lower and not to be reported anywhere).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errstart(mut elevel: c_int, domain: *const c_char) -> bool {
    let edata: *mut ErrorData;
    let output_to_server: bool;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut output_to_client: bool = false;
    let mut i: c_int;

    /*
     * Check some cases in which we want to promote an error into a more
     * severe error.  None of this logic applies for non-error messages.
     */
    if elevel >= ERROR {
        /*
         * If we are inside a critical section, all errors become PANIC
         * errors.  See miscadmin.h.
         */
        /* volatile uint32 in the C */
        if (&raw const CritSectionCount).read_volatile() > 0 {
            elevel = PANIC;
        }

        /*
         * Check reasons for treating ERROR as FATAL:
         *
         * 1. we have no handler to pass the error to (implies we are in the
         * postmaster or in backend startup).
         *
         * 2. ExitOnAnyError mode switch is set (initdb uses this).
         *
         * 3. the error occurred after proc_exit has begun to run.  (It's
         * proc_exit's responsibility to see that this doesn't turn into
         * infinite recursion!)
         */
        if elevel == ERROR {
            if PG_exception_stack.is_null() || ExitOnAnyError || proc_exit_inprogress {
                elevel = FATAL;
            }
        }

        /*
         * If the error level is ERROR or more, errfinish is not going to
         * return to caller; therefore, if there is any stacked error already
         * in progress it will be lost.  This is more or less okay, except we
         * do not want to have a FATAL or PANIC error downgraded because the
         * reporting process was interrupted by a lower-grade error.  So check
         * the stack and make sure we panic if panic is warranted.
         */
        i = 0;
        while i <= errordata_stack_depth {
            elevel = Max(elevel, (*errordata_ptr(i)).elevel);
            i += 1;
        }
    }

    /*
     * Now decide whether we need to process this report at all; if it's
     * warning or less and not enabled for logging, just return false without
     * starting up any error logging machinery.
     */
    output_to_server = should_output_to_server(elevel);
    output_to_client = should_output_to_client(elevel);
    if elevel < ERROR && !output_to_server && !output_to_client {
        return false;
    }

    /*
     * We need to do some actual work.  Make sure that memory context
     * initialization has finished, else we can't do anything useful.
     */
    if ErrorContext.is_null() {
        /* Oops, hard crash time; very little we can do safely here */
        write_stderr!("error occurred before error message processing is available\n");
        exit(2);
    }

    /*
     * Okay, crank up a stack entry to store the info in.
     */

    /* recursion_depth++ > 0: the old value is compared */
    let old_recursion_depth = recursion_depth;
    recursion_depth += 1;
    if old_recursion_depth > 0 && elevel >= ERROR {
        /*
         * Oops, error during error processing.  Clear ErrorContext as
         * discussed at top of file.  We will not return to the original
         * error's reporter or handler, so we don't need it.
         */
        MemoryContextReset(ErrorContext);

        /*
         * Infinite error recursion might be due to something broken in a
         * context traceback routine.  Abandon them too.  We also abandon
         * attempting to print the error statement (which, if long, could
         * itself be the source of the recursive failure).
         */
        if in_error_recursion_trouble() {
            error_context_stack = null_mut();
            debug_query_string = null();
        }
    }

    /* Initialize data for this error frame */
    edata = get_error_stack_entry();
    (*edata).elevel = elevel;
    (*edata).output_to_server = output_to_server;
    (*edata).output_to_client = output_to_client;
    set_stack_entry_domain(edata, domain);
    /* Select default errcode based on elevel */
    if elevel >= ERROR {
        (*edata).sqlerrcode = ERRCODE_INTERNAL_ERROR;
    } else if elevel >= WARNING {
        (*edata).sqlerrcode = ERRCODE_WARNING;
    } else {
        (*edata).sqlerrcode = ERRCODE_SUCCESSFUL_COMPLETION;
    }

    /*
     * Any allocations for this error state level should go into ErrorContext
     */
    (*edata).assoc_context = ErrorContext;

    recursion_depth -= 1;
    true
}

/*
 * errfinish --- end an error-reporting cycle
 *
 * Produce the appropriate error report(s) and pop the error stack.
 *
 * If elevel, as passed to errstart(), is ERROR or worse, control does not
 * return to the caller.  See elog.h for the error level definitions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errfinish(
    filename: *const c_char,
    lineno: c_int,
    funcname: *const c_char,
) {
    pg_func!(errfinish);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let elevel: c_int;
    let oldcontext: MemoryContext;
    let mut econtext: *mut ErrorContextCallback;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();

    /* Save the last few bits of error state into the stack entry */
    set_stack_entry_location(edata, filename, lineno, funcname);

    elevel = (*edata).elevel;

    /*
     * Do processing in ErrorContext, which we hope has enough reserved space
     * to report an error.
     */
    oldcontext = MemoryContextSwitchTo(ErrorContext);

    /* Collect backtrace, if enabled and we didn't already */
    if (*edata).backtrace.is_null()
        && !(*edata).funcname.is_null()
        && !backtrace_functions.is_null()
        && matches_backtrace_functions((*edata).funcname)
    {
        set_backtrace(edata, 2);
    }

    /*
     * Call any context callback functions.  Errors occurring in callback
     * functions will be treated as recursive errors --- this ensures we will
     * avoid infinite recursion (see errstart).
     */
    econtext = error_context_stack;
    while !econtext.is_null() {
        (*econtext).callback.unwrap_unchecked()((*econtext).arg);
        econtext = (*econtext).previous;
    }

    /* The data about this error is now fully collected */
    *errordata_complete_ptr(errordata_stack_depth) = true;

    /*
     * If ERROR (not more nor less) we pass it off to the current handler.
     * Printing it and popping the stack is the responsibility of the handler.
     */
    if elevel == ERROR {
        /*
         * We do some minimal cleanup before longjmp'ing so that handlers can
         * execute in a reasonably sane state.
         *
         * Reset InterruptHoldoffCount in case we ereport'd from inside an
         * interrupt holdoff section.  (We assume here that no handler will
         * itself be inside a holdoff section.  If necessary, such a handler
         * could save and restore InterruptHoldoffCount for itself, but this
         * should make life easier for most.)
         */
        /* volatile uint32 in the C */
        (&raw mut InterruptHoldoffCount).write_volatile(0);
        (&raw mut QueryCancelHoldoffCount).write_volatile(0);

        (&raw mut CritSectionCount).write_volatile(0); /* should be unnecessary, but... */

        /*
         * Note that we leave CurrentMemoryContext set to ErrorContext. The
         * handler should reset it to something else soon.
         */

        recursion_depth -= 1;
        PG_RE_THROW();
    }

    /* Emit the message to the right places */
    EmitErrorReport();

    /*
     * If this is the outermost recursion level, we can clean up by resetting
     * ErrorContext altogether (compare FlushErrorState), which is good
     * because it cleans up any random leakages that might have occurred in
     * places such as context callback functions.  If we're nested, we can
     * only safely remove the subsidiary data of the current stack entry.
     */
    if errordata_stack_depth == 0 && recursion_depth == 1 {
        MemoryContextReset(ErrorContext);
    } else {
        FreeErrorDataContents(edata);
    }

    /* Release stack entry and exit error-handling context */
    errordata_stack_depth -= 1;
    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;

    /*
     * Perform error recovery action as specified by elevel.
     */
    if elevel == FATAL || elevel == FATAL_CLIENT_ONLY {
        /*
         * For a FATAL error, we let proc_exit clean up and exit.
         *
         * If we just reported a startup failure, the client will disconnect
         * on receiving it, so don't send any more to the client.
         */
        if PG_exception_stack.is_null() && whereToSendOutput == DestRemote {
            whereToSendOutput = DestNone;
        }

        /*
         * fflush here is just to improve the odds that we get to see the
         * error message, in case things are so hosed that proc_exit crashes.
         * Any other code you might be tempted to add here should probably be
         * in an on_proc_exit or on_shmem_exit callback instead.
         */
        fflush(null_mut());

        /*
         * Let the cumulative stats system know. Only mark the session as
         * terminated by fatal error if there is no other known cause.
         */
        if pgStatSessionEndCause == DISCONNECT_NORMAL {
            pgStatSessionEndCause = DISCONNECT_FATAL;
        }

        /*
         * Do normal process-exit cleanup, then return exit code 1 to indicate
         * FATAL termination.  The postmaster may or may not consider this
         * worthy of panic, depending on which subprocess returns it.
         */
        proc_exit(1);
    }

    if elevel >= PANIC {
        /*
         * Serious crash time. Postmaster will observe SIGABRT process exit
         * status and kill the other backends too.
         *
         * XXX: what if we are *in* the postmaster?  abort() won't kill our
         * children...
         */
        fflush(null_mut());
        abort();
    }

    /*
     * Check for cancel/die interrupt first --- this is so that the user can
     * stop a query emitting tons of notice or warning messages, even if it's
     * in a loop that otherwise fails to check for interrupts.
     */
    CHECK_FOR_INTERRUPTS();
}

/*
 * errsave_start --- begin a "soft" error-reporting cycle
 *
 * If "context" isn't an ErrorSaveContext node, this behaves as
 * errstart(ERROR, domain), and the errsave() macro ends up acting
 * exactly like ereport(ERROR, ...).
 *
 * If "context" is an ErrorSaveContext node, but the node creator only wants
 * notification of the fact of a soft error without any details, we just set
 * the error_occurred flag in the ErrorSaveContext node and return false,
 * which will cause us to skip the remaining error processing steps.
 *
 * Otherwise, create and initialize error stack entry and return true.
 * Subsequently, errmsg() and perhaps other routines will be called to further
 * populate the stack entry.  Finally, errsave_finish() will be called to
 * tidy up.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errsave_start(context: *mut Node, domain: *const c_char) -> bool {
    let escontext: *mut ErrorSaveContext;
    let edata: *mut ErrorData;

    /*
     * Do we have a context for soft error reporting?  If not, just punt to
     * errstart().
     */
    if context.is_null() || !IsA(context, T_ErrorSaveContext) {
        return errstart(ERROR, domain);
    }

    /* Report that a soft error was detected */
    escontext = context as *mut ErrorSaveContext;
    (*escontext).error_occurred = true;

    /* Nothing else to do if caller wants no further details */
    if !(*escontext).details_wanted {
        return false;
    }

    /*
     * Okay, crank up a stack entry to store the info in.
     */

    recursion_depth += 1;

    /* Initialize data for this error frame */
    edata = get_error_stack_entry();
    (*edata).elevel = LOG; /* signal all is well to errsave_finish */
    set_stack_entry_domain(edata, domain);
    /* Select default errcode based on the assumed elevel of ERROR */
    (*edata).sqlerrcode = ERRCODE_INTERNAL_ERROR;

    /*
     * Any allocations for this error state level should go into the caller's
     * context.  We don't need to pollute ErrorContext, or even require it to
     * exist, in this code path.
     */
    (*edata).assoc_context = CurrentMemoryContext;

    recursion_depth -= 1;
    true
}

/*
 * errsave_finish --- end a "soft" error-reporting cycle
 *
 * If errsave_start() decided this was a regular error, behave as
 * errfinish().  Otherwise, package up the error details and save
 * them in the ErrorSaveContext node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errsave_finish(
    context: *mut Node,
    filename: *const c_char,
    lineno: c_int,
    funcname: *const c_char,
) {
    pg_func!(errsave_finish);
    let escontext: *mut ErrorSaveContext = context as *mut ErrorSaveContext;
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* verify stack depth before accessing *edata */
    CHECK_STACK_DEPTH!();

    /*
     * If errsave_start punted to errstart, then elevel will be ERROR or
     * perhaps even PANIC.  Punt likewise to errfinish.
     */
    if (*edata).elevel >= ERROR {
        errfinish(filename, lineno, funcname);
        pg_unreachable();
    }

    /*
     * Else, we should package up the stack entry contents and deliver them to
     * the caller.
     */
    recursion_depth += 1;

    /* Save the last few bits of error state into the stack entry */
    set_stack_entry_location(edata, filename, lineno, funcname);

    /* Replace the LOG value that errsave_start inserted */
    (*edata).elevel = ERROR;

    /*
     * We skip calling backtrace and context functions, which are more likely
     * to cause trouble than provide useful context; they might act on the
     * assumption that a transaction abort is about to occur.
     */

    /*
     * Make a copy of the error info for the caller.  All the subsidiary
     * strings are already in the caller's context, so it's sufficient to
     * flat-copy the stack entry.
     */
    (*escontext).error_data = palloc_object::<ErrorData>();
    memcpy(
        (*escontext).error_data.cast::<c_void>(),
        edata.cast::<c_void>(),
        size_of::<ErrorData>(),
    );

    /* Exit error-handling context */
    errordata_stack_depth -= 1;
    recursion_depth -= 1;
}

/*
 * get_error_stack_entry --- allocate and initialize a new stack entry
 *
 * The entry should be freed, when we're done with it, by calling
 * FreeErrorDataContents() and then decrementing errordata_stack_depth.
 *
 * Returning the entry's address is just a notational convenience,
 * since it had better be errordata[errordata_stack_depth].
 *
 * Although the error stack is not large, we don't expect to run out of space.
 * Using more than one entry implies a new error report during error recovery,
 * which is possible but already suggests we're in trouble.  If we exhaust the
 * stack, almost certainly we are in an infinite loop of errors during error
 * recovery, so we give up and PANIC.
 *
 * (Note that this is distinct from the recursion_depth checks, which
 * guard against recursion while handling a single stack entry.)
 */
unsafe fn get_error_stack_entry() -> *mut ErrorData {
    pg_func!(get_error_stack_entry);
    let edata: *mut ErrorData;

    /* Allocate error frame */
    errordata_stack_depth += 1;
    if unlikely(errordata_stack_depth >= ERRORDATA_STACK_SIZE) {
        /* Wups, stack not big enough */
        errordata_stack_depth = -1; /* make room on stack */
        ereport!(PANIC, errmsg_internal!("ERRORDATA_STACK_SIZE exceeded"));
    }

    /* Initialize error frame to all zeroes/NULLs */
    edata = errordata_ptr(errordata_stack_depth);
    memset(edata.cast::<c_void>(), 0, size_of::<ErrorData>());
    *errordata_complete_ptr(errordata_stack_depth) = false;

    /* Save errno immediately to ensure error parameter eval can't change it */
    (*edata).saved_errno = *errno();

    edata
}

/*
 * set_stack_entry_domain --- fill in the internationalization domain
 */
unsafe fn set_stack_entry_domain(edata: *mut ErrorData, domain: *const c_char) {
    /* the default text domain is the backend's */
    (*edata).domain = if !domain.is_null() {
        domain
    } else {
        PG_TEXTDOMAIN_postgres.as_ptr()
    };
    /* initialize context_domain the same way (see set_errcontext_domain()) */
    (*edata).context_domain = (*edata).domain;
}

/*
 * set_stack_entry_location --- fill in code-location details
 *
 * Store the values of __FILE__, __LINE__, and __func__ from the call site.
 * We make an effort to normalize __FILE__, since compilers are inconsistent
 * about how much of the path they'll include, and we'd prefer that the
 * behavior not depend on that (especially, that it not vary with build path).
 */
unsafe fn set_stack_entry_location(
    edata: *mut ErrorData,
    mut filename: *const c_char,
    lineno: c_int,
    funcname: *const c_char,
) {
    if !filename.is_null() {
        let mut slash: *const c_char;

        /* keep only base name, useful especially for vpath builds */
        slash = strrchr(filename, b'/' as c_int);
        if !slash.is_null() {
            filename = slash.add(1);
        }
        /* Some Windows compilers use backslashes in __FILE__ strings */
        slash = strrchr(filename, b'\\' as c_int);
        if !slash.is_null() {
            filename = slash.add(1);
        }
    }

    (*edata).filename = filename;
    (*edata).lineno = lineno;
    (*edata).funcname = funcname;
}

/*
 * matches_backtrace_functions --- checks whether the given funcname matches
 * backtrace_functions
 *
 * See check_backtrace_functions.
 */
unsafe fn matches_backtrace_functions(funcname: *const c_char) -> bool {
    let mut p: *const c_char;

    if backtrace_function_list.is_null() || funcname.is_null() || *funcname.offset(0) == 0 {
        return false;
    }

    p = backtrace_function_list;
    loop {
        if *p == 0 {
            /* end of backtrace_function_list */
            break;
        }

        if strcmp(funcname, p) == 0 {
            return true;
        }
        p = p.add(strlen(p) + 1);
    }

    false
}

/*
 * errcode --- add SQLSTATE error code to the current error
 *
 * The code is expected to be represented as per MAKE_SQLSTATE().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errcode(sqlerrcode: c_int) -> c_int {
    pg_func!(errcode);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    (*edata).sqlerrcode = sqlerrcode;

    0 /* return value does not matter */
}

/*
 * errcode_for_file_access --- add SQLSTATE error code to the current error
 *
 * The SQLSTATE code is chosen based on the saved errno value.  We assume
 * that the failing operation was some type of disk file access.
 *
 * NOTE: the primary error message string should generally include %m
 * when this is used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errcode_for_file_access() -> c_int {
    pg_func!(errcode_for_file_access);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    match (*edata).saved_errno {
        /* Permission-denied failures */
        EPERM      /* Not super-user */
        | EACCES   /* Permission denied */
        /* #ifdef EROFS: defined on every supported platform */
        | EROFS    /* Read only file system */
        => {
            (*edata).sqlerrcode = ERRCODE_INSUFFICIENT_PRIVILEGE;
        }

        /* File not found */
        ENOENT /* No such file or directory */ => {
            (*edata).sqlerrcode = ERRCODE_UNDEFINED_FILE;
        }

        /* Duplicate file */
        EEXIST /* File exists */ => {
            (*edata).sqlerrcode = ERRCODE_DUPLICATE_FILE;
        }

        /* Wrong object type or state */
        ENOTDIR    /* Not a directory */
        | EISDIR   /* Is a directory */
        /*
         * #if defined(ENOTEMPTY) && (ENOTEMPTY != EEXIST): true on every
         * supported platform (same code on AIX); asserted below
         */
        | ENOTEMPTY /* Directory not empty */
        => {
            (*edata).sqlerrcode = ERRCODE_WRONG_OBJECT_TYPE;
        }

        /* Insufficient resources */
        ENOSPC /* No space left on device */ => {
            (*edata).sqlerrcode = ERRCODE_DISK_FULL;
        }

        ENOMEM /* Out of memory */ => {
            (*edata).sqlerrcode = ERRCODE_OUT_OF_MEMORY;
        }

        ENFILE     /* File table overflow */
        | EMFILE   /* Too many open files */
        => {
            (*edata).sqlerrcode = ERRCODE_INSUFFICIENT_RESOURCES;
        }

        /* Hardware failure */
        EIO /* I/O error */ => {
            (*edata).sqlerrcode = ERRCODE_IO_ERROR;
        }

        ENAMETOOLONG /* File name too long */ => {
            (*edata).sqlerrcode = ERRCODE_FILE_NAME_TOO_LONG;
        }

        /* All else is classified as internal errors */
        _ => {
            (*edata).sqlerrcode = ERRCODE_INTERNAL_ERROR;
        }
    }

    0 /* return value does not matter */
}

/* the #if around ENOTEMPTY's case label, which every supported platform takes */
const _: () = assert!(ENOTEMPTY != EEXIST);

/*
 * errcode_for_socket_access --- add SQLSTATE error code to the current error
 *
 * The SQLSTATE code is chosen based on the saved errno value.  We assume
 * that the failing operation was some type of socket access.
 *
 * NOTE: the primary error message string should generally include %m
 * when this is used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errcode_for_socket_access() -> c_int {
    pg_func!(errcode_for_socket_access);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    match (*edata).saved_errno {
        /* Loss of connection */
        /*
         * case ALL_CONNECTION_FAILURE_ERRNOS: port.h's macro, outside WIN32:
         *     EPIPE: case ECONNRESET: case ECONNABORTED: case EHOSTDOWN:
         *     case EHOSTUNREACH: case ENETDOWN: case ENETRESET:
         *     case ENETUNREACH: case ETIMEDOUT
         */
        EPIPE | ECONNRESET | ECONNABORTED | EHOSTDOWN | EHOSTUNREACH | ENETDOWN | ENETRESET
        | ENETUNREACH | ETIMEDOUT => {
            (*edata).sqlerrcode = ERRCODE_CONNECTION_FAILURE;
        }

        /* All else is classified as internal errors */
        _ => {
            (*edata).sqlerrcode = ERRCODE_INTERNAL_ERROR;
        }
    }

    0 /* return value does not matter */
}

/*
 * This macro handles expansion of a format string and associated parameters;
 * it's common code for errmsg(), errdetail(), etc.  Must be called inside
 * a routine that is declared like "const char *fmt, ..." and has an edata
 * pointer set up.  The message is assigned to edata->targetfield, or
 * appended to it if appendval is true.  The message is subject to translation
 * if translateit is true.
 *
 * Note: we pstrdup the buffer rather than just transferring its storage
 * to the edata field because the buffer might be considerably larger than
 * really necessary.
 *
 * (Port: the routine's edata, fmt and unread argument list, a
 * ManuallyDrop<VaList>, are passed before the semicolon; the C's four
 * arguments follow.  Each pass of the loop hands appendStringInfoVA() a
 * clone of the unread list: the C's va_start() there, which the callee
 * consumes; its va_end() has nothing left to do.)
 */
macro_rules! EVALUATE_MESSAGE {
    ($edata:ident, $fmt:ident, $args:ident;
     $domain:expr, $targetfield:ident, $appendval:expr, $translateit:expr) => {{
        let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
        /* Internationalize the error format string */
        if ($translateit) && !in_error_recursion_trouble() {
            $fmt = dgettext(($domain), $fmt);
        }
        initStringInfo(&raw mut buf);
        if ($appendval) && !(*$edata).$targetfield.is_null() {
            appendStringInfoString(&raw mut buf, (*$edata).$targetfield);
            appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        }
        /* Generate actual output --- have to use appendStringInfoVA */
        loop {
            /* va_list args: the clone below */
            let needed: c_int;
            *errno() = (*$edata).saved_errno;
            /* va_start(args, fmt); needed = appendStringInfoVA(&buf, fmt, args); va_end(args); */
            needed = appendStringInfoVA(&raw mut buf, $fmt, (*$args).clone());
            if needed == 0 {
                break;
            }
            enlargeStringInfo(&raw mut buf, needed);
        }
        /* Save the completed message into the stack item */
        if !(*$edata).$targetfield.is_null() {
            pfree((*$edata).$targetfield.cast::<c_void>());
        }
        (*$edata).$targetfield = pstrdup(buf.data);
        pfree(buf.data.cast::<c_void>());
    }};
}

/*
 * Same as above, except for pluralized error messages.  The calling routine
 * must be declared like "const char *fmt_singular, const char *fmt_plural,
 * unsigned long n, ...".  Translation is assumed always wanted.
 *
 * (Port: the routine's edata, fmt_singular, fmt_plural, n and unread
 * argument list are passed before the semicolon, as above.)
 */
macro_rules! EVALUATE_MESSAGE_PLURAL {
    ($edata:ident, $fmt_singular:ident, $fmt_plural:ident, $n:ident, $args:ident;
     $domain:expr, $targetfield:ident, $appendval:expr) => {{
        let fmt: *const c_char;
        let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
        /* Internationalize the error format string */
        if !in_error_recursion_trouble() {
            fmt = dngettext(($domain), $fmt_singular, $fmt_plural, $n);
        } else {
            fmt = if $n == 1 { $fmt_singular } else { $fmt_plural };
        }
        initStringInfo(&raw mut buf);
        if ($appendval) && !(*$edata).$targetfield.is_null() {
            appendStringInfoString(&raw mut buf, (*$edata).$targetfield);
            appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        }
        /* Generate actual output --- have to use appendStringInfoVA */
        loop {
            /* va_list args: the clone below */
            let needed: c_int;
            *errno() = (*$edata).saved_errno;
            /* va_start(args, n); needed = appendStringInfoVA(&buf, fmt, args); va_end(args); */
            needed = appendStringInfoVA(&raw mut buf, fmt, (*$args).clone());
            if needed == 0 {
                break;
            }
            enlargeStringInfo(&raw mut buf, needed);
        }
        /* Save the completed message into the stack item */
        if !(*$edata).$targetfield.is_null() {
            pfree((*$edata).$targetfield.cast::<c_void>());
        }
        (*$edata).$targetfield = pstrdup(buf.data);
        pfree(buf.data.cast::<c_void>());
    }};
}

/*
 * errmsg --- add a primary error message text to the current error
 *
 * In addition to the usual %-escapes recognized by printf, "%m" in
 * fmt is replaced by the error message for the caller's value of errno.
 *
 * Note: no newline is needed at the end of the fmt string, since
 * ereport will provide one for the output methods that need it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errmsg(mut fmt: *const c_char, args: ...) -> c_int {
    pg_func!(errmsg);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    (*edata).message_id = fmt;
    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).domain, message, false, true);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * Add a backtrace to the containing ereport() call.  This is intended to be
 * added temporarily during debugging.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errbacktrace() -> c_int {
    pg_func!(errbacktrace);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    set_backtrace(edata, 1);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;

    0
}

/*
 * Compute backtrace data and add it to the supplied ErrorData.  num_skip
 * specifies how many inner frames to skip.  Use this to avoid showing the
 * internal backtrace support functions in the backtrace.  This requires that
 * this and related functions are not inlined.
 *
 * The implementation is, unsurprisingly, platform-specific:
 * - GNU libc and copycats: Uses backtrace() and backtrace_symbols()
 * - Windows: Uses CaptureStackBackTrace() with DbgHelp for symbol resolution
 * 	 (requires PDB files; falls back to exported functions/raw addresses if
 * 	 unavailable)
 * - Others (musl libc): unsupported
 */
#[inline(never)] /* pg_noinline */
unsafe fn set_backtrace(edata: *mut ErrorData, num_skip: c_int) {
    let mut errtrace: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */

    initStringInfo(&raw mut errtrace);

    #[cfg(HAVE_BACKTRACE_SYMBOLS)]
    {
        let mut frames: [*mut c_void; 100] = [null_mut(); 100]; /* uninitialized in the C */
        let nframes: c_int;
        let strfrms: *mut *mut c_char;

        /*
         * lengthof(frames) is a size_t; backtrace() takes and returns an int
         * on macOS and in glibc, a size_t in FreeBSD's libexecinfo, and the
         * conversions are the C's implicit ones (as in assert.rs).
         */
        nframes = backtrace(frames.as_mut_ptr(), frames.len() as _) as _;
        strfrms = backtrace_symbols(frames.as_ptr(), nframes as _);
        if !strfrms.is_null() {
            let mut i: c_int = num_skip;
            while i < nframes {
                appendStringInfo!(&raw mut errtrace, "\n%s", *strfrms.add(i as usize));
                i += 1;
            }
            free(strfrms.cast::<c_void>());
        } else {
            appendStringInfoString(
                &raw mut errtrace,
                c"insufficient memory for backtrace generation".as_ptr(),
            );
        }
    }
    #[cfg(all(not(HAVE_BACKTRACE_SYMBOLS), target_env = "msvc"))]
    {
        let mut frames: [*mut c_void; 100] = [null_mut(); 100]; /* uninitialized in the C */
        let nframes: c_int;
        let mut buffer: [c_char;
            size_of::<SYMBOL_INFOW>() + MAX_SYM_NAME as usize * size_of::<wchar_t>()] =
            [0; size_of::<SYMBOL_INFOW>() + MAX_SYM_NAME as usize * size_of::<wchar_t>()]; /* uninitialized in the C */
        let psymbol: PSYMBOL_INFOW;

        /*
         * This is arranged so that we don't retry if we happen to fail to
         * initialize state on the first attempt in any one process.
         */
        if !backtrace_symbols_initialized {
            backtrace_symbols_initialized = true;

            if DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentProcess(),
                GetCurrentProcess(),
                &raw mut backtrace_process,
                0,
                FALSE,
                DUPLICATE_SAME_ACCESS,
            ) == 0
            {
                appendStringInfo!(
                    &raw mut errtrace,
                    "could not get process handle for backtrace: error code %lu",
                    GetLastError()
                );
                (*edata).backtrace = errtrace.data;
                return;
            }

            SymSetOptions(
                SYMOPT_DEFERRED_LOADS
                    | SYMOPT_FAIL_CRITICAL_ERRORS
                    | SYMOPT_LOAD_LINES
                    | SYMOPT_UNDNAME,
            );

            if SymInitialize(backtrace_process, null_mut(), TRUE) == 0 {
                CloseHandle(backtrace_process);
                backtrace_process = null_mut();
                appendStringInfo!(
                    &raw mut errtrace,
                    "could not initialize symbol handler: error code %lu",
                    GetLastError()
                );
                (*edata).backtrace = errtrace.data;
                return;
            }

            on_proc_exit(Some(backtrace_cleanup), 0 as Datum);
        }

        if backtrace_process.is_null() {
            return;
        }

        nframes = CaptureStackBackTrace(
            num_skip as _,
            frames.len() as _,
            frames.as_mut_ptr(),
            null_mut(),
        ) as c_int;

        if nframes == 0 {
            appendStringInfoString(&raw mut errtrace, c"zero stack frames captured".as_ptr());
            (*edata).backtrace = errtrace.data;
            return;
        }

        psymbol = buffer.as_mut_ptr() as PSYMBOL_INFOW;
        (*psymbol).MaxNameLen = MAX_SYM_NAME as _;
        (*psymbol).SizeOfStruct = size_of::<SYMBOL_INFOW>() as _;

        let mut i: c_int = 0;
        while i < nframes {
            let address: DWORD64 = frames[i as usize] as DWORD64;
            let mut displacement: DWORD64 = 0;
            let sym_result: BOOL;

            sym_result = SymFromAddrW(backtrace_process, address, &raw mut displacement, psymbol);
            if sym_result == TRUE {
                let mut symbol_name: [c_char; MAX_SYM_NAME as usize] = [0; MAX_SYM_NAME as usize]; /* uninitialized in the C */
                let mut result: usize;

                /*
                 * Convert symbol name from UTF-16 to database encoding using
                 * wchar2char(), which handles both UTF-8 and non-UTF-8
                 * databases correctly on Windows.
                 */
                result = wchar2char(
                    symbol_name.as_mut_ptr(),
                    (&raw const (*psymbol).Name).cast::<wchar_t>(),
                    symbol_name.len(),
                    null_mut(),
                );

                if result == usize::MAX || result == symbol_name.len() {
                    /* Conversion failed, use address only */
                    appendStringInfo!(&raw mut errtrace, "\n[0x%llx]", address as u64);
                } else {
                    let mut line: IMAGEHLP_LINEW64 = core::mem::zeroed(); /* uninitialized in the C */
                    let mut line_displacement: DWORD = 0;
                    let mut filename: [c_char; MAX_PATH as usize] = [0; MAX_PATH as usize]; /* uninitialized in the C */

                    line.SizeOfStruct = size_of::<IMAGEHLP_LINEW64>() as _;

                    /* Start with the common part: symbol+offset [address] */
                    appendStringInfo!(
                        &raw mut errtrace,
                        "\n%s+0x%llx [0x%llx]",
                        symbol_name.as_ptr(),
                        displacement as u64,
                        address as u64
                    );

                    /* Try to append line info if available */
                    if SymGetLineFromAddrW64(
                        backtrace_process,
                        address,
                        &raw mut line_displacement,
                        &raw mut line,
                    ) != 0
                    {
                        result = wchar2char(
                            filename.as_mut_ptr(),
                            line.FileName as *const wchar_t,
                            filename.len(),
                            null_mut(),
                        );

                        if result != usize::MAX && result != filename.len() {
                            appendStringInfo!(
                                &raw mut errtrace,
                                " [%s:%lu]",
                                filename.as_ptr(),
                                line.LineNumber as u64
                            );
                        }
                    }
                }
            } else {
                appendStringInfo!(
                    &raw mut errtrace,
                    "\n[0x%llx] (symbol lookup failed: error code %lu)",
                    address as u64,
                    GetLastError() as u64
                );
            }
            i += 1;
        }
    }
    #[cfg(all(not(HAVE_BACKTRACE_SYMBOLS), not(target_env = "msvc")))]
    {
        let _ = num_skip;
        appendStringInfoString(
            &raw mut errtrace,
            c"backtrace generation is not supported by this installation".as_ptr(),
        );
    }

    (*edata).backtrace = errtrace.data;
}

/*
 * Cleanup function for set_backtrace().
 */
/* pg_attribute_unused(): registered only by the _MSC_VER code above */
#[allow(dead_code)]
unsafe extern "C" fn backtrace_cleanup(_code: c_int, _arg: Datum) {
    #[cfg(target_env = "msvc")]
    {
        /*
         * Currently only used to clean up after SymInitialize.  We shouldn't ever
         * be called if backtrace_process is NULL, but better be safe.
         */
        if !backtrace_process.is_null() {
            SymCleanup(backtrace_process);
            backtrace_process = null_mut();
        }
    }
}

/*
 * errmsg_internal --- add a primary error message text to the current error
 *
 * This is exactly like errmsg() except that strings passed to errmsg_internal
 * are not translated, and are customarily left out of the
 * internationalization message dictionary.  This should be used for "can't
 * happen" cases that are probably not worth spending translation effort on.
 * We also use this for certain cases where we *must* not try to translate
 * the message because the translation would fail and result in infinite
 * error recursion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errmsg_internal(mut fmt: *const c_char, args: ...) -> c_int {
    pg_func!(errmsg_internal);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    (*edata).message_id = fmt;
    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).domain, message, false, false);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errmsg_plural --- add a primary error message text to the current error,
 * with support for pluralization of the message text
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errmsg_plural(
    fmt_singular: *const c_char,
    fmt_plural: *const c_char,
    n: c_ulong,
    args: ...
) -> c_int {
    pg_func!(errmsg_plural);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    (*edata).message_id = fmt_singular;
    EVALUATE_MESSAGE_PLURAL!(edata, fmt_singular, fmt_plural, n, args; (*edata).domain, message, false);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errdetail --- add a detail error message text to the current error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errdetail(mut fmt: *const c_char, args: ...) -> c_int {
    pg_func!(errdetail);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).domain, detail, false, true);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errdetail_internal --- add a detail error message text to the current error
 *
 * This is exactly like errdetail() except that strings passed to
 * errdetail_internal are not translated, and are customarily left out of the
 * internationalization message dictionary.  This should be used for detail
 * messages that seem not worth translating for one reason or another
 * (typically, that they don't seem to be useful to average users).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errdetail_internal(mut fmt: *const c_char, args: ...) -> c_int {
    pg_func!(errdetail_internal);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).domain, detail, false, false);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errdetail_log --- add a detail_log error message text to the current error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errdetail_log(mut fmt: *const c_char, args: ...) -> c_int {
    pg_func!(errdetail_log);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).domain, detail_log, false, true);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errdetail_log_plural --- add a detail_log error message text to the current error
 * with support for pluralization of the message text
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errdetail_log_plural(
    fmt_singular: *const c_char,
    fmt_plural: *const c_char,
    n: c_ulong,
    args: ...
) -> c_int {
    pg_func!(errdetail_log_plural);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE_PLURAL!(edata, fmt_singular, fmt_plural, n, args; (*edata).domain, detail_log, false);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errdetail_plural --- add a detail error message text to the current error,
 * with support for pluralization of the message text
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errdetail_plural(
    fmt_singular: *const c_char,
    fmt_plural: *const c_char,
    n: c_ulong,
    args: ...
) -> c_int {
    pg_func!(errdetail_plural);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE_PLURAL!(edata, fmt_singular, fmt_plural, n, args; (*edata).domain, detail, false);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errhint --- add a hint error message text to the current error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errhint(mut fmt: *const c_char, args: ...) -> c_int {
    pg_func!(errhint);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).domain, hint, false, true);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errhint_internal --- add a hint error message text to the current error
 *
 * Non-translated version of errhint(), see also errmsg_internal().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errhint_internal(mut fmt: *const c_char, args: ...) -> c_int {
    pg_func!(errhint_internal);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).domain, hint, false, false);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errhint_plural --- add a hint error message text to the current error,
 * with support for pluralization of the message text
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errhint_plural(
    fmt_singular: *const c_char,
    fmt_plural: *const c_char,
    n: c_ulong,
    args: ...
) -> c_int {
    pg_func!(errhint_plural);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE_PLURAL!(edata, fmt_singular, fmt_plural, n, args; (*edata).domain, hint, false);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * errcontext_msg --- add a context error message text to the current error
 *
 * Unlike other cases, multiple calls are allowed to build up a stack of
 * context information.  We assume earlier calls represent more-closely-nested
 * states.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errcontext_msg(mut fmt: *const c_char, args: ...) -> c_int {
    pg_func!(errcontext_msg);
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).context_domain, context, true, true);

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
    0 /* return value does not matter */
}

/*
 * set_errcontext_domain --- set message domain to be used by errcontext()
 *
 * errcontext_msg() can be called from a different module than the original
 * ereport(), so we cannot use the message domain passed in errstart() to
 * translate it.  Instead, each errcontext_msg() call should be preceded by
 * a set_errcontext_domain() call to specify the domain.  This is usually
 * done transparently by the errcontext() macro.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_errcontext_domain(domain: *const c_char) -> c_int {
    pg_func!(set_errcontext_domain);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    /* the default text domain is the backend's */
    (*edata).context_domain = if !domain.is_null() {
        domain
    } else {
        PG_TEXTDOMAIN_postgres.as_ptr()
    };

    0 /* return value does not matter */
}

/*
 * errhidestmt --- optionally suppress STATEMENT: field of log entry
 *
 * This should be called if the message text already includes the statement.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errhidestmt(hide_stmt: bool) -> c_int {
    pg_func!(errhidestmt);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    (*edata).hide_stmt = hide_stmt;

    0 /* return value does not matter */
}

/*
 * errhidecontext --- optionally suppress CONTEXT: field of log entry
 *
 * This should only be used for verbose debugging messages where the repeated
 * inclusion of context would bloat the log volume too much.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errhidecontext(hide_ctx: bool) -> c_int {
    pg_func!(errhidecontext);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    (*edata).hide_ctx = hide_ctx;

    0 /* return value does not matter */
}

/*
 * errposition --- add cursor position to the current error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn errposition(cursorpos: c_int) -> c_int {
    pg_func!(errposition);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    (*edata).cursorpos = cursorpos;

    0 /* return value does not matter */
}

/*
 * internalerrposition --- add internal cursor position to the current error
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn internalerrposition(cursorpos: c_int) -> c_int {
    pg_func!(internalerrposition);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    (*edata).internalpos = cursorpos;

    0 /* return value does not matter */
}

/*
 * internalerrquery --- add internal query text to the current error
 *
 * Can also pass NULL to drop the internal query text entry.  This case
 * is intended for use in error callback subroutines that are editorializing
 * on the layout of the error report.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn internalerrquery(query: *const c_char) -> c_int {
    pg_func!(internalerrquery);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    if !(*edata).internalquery.is_null() {
        pfree((*edata).internalquery.cast::<c_void>());
        (*edata).internalquery = null_mut();
    }

    if !query.is_null() {
        (*edata).internalquery = MemoryContextStrdup((*edata).assoc_context, query);
    }

    0 /* return value does not matter */
}

/*
 * err_generic_string -- used to set individual ErrorData string fields
 * identified by PG_DIAG_xxx codes.
 *
 * This intentionally only supports fields that don't use localized strings,
 * so that there are no translation considerations.
 *
 * Most potential callers should not use this directly, but instead prefer
 * higher-level abstractions, such as errtablecol() (see relcache.c).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn err_generic_string(field: c_int, str: *const c_char) -> c_int {
    pg_func!(err_generic_string);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    /* the PG_DIAG_ codes are char literals: the switch compares ints */
    match field {
        f if f == PG_DIAG_SCHEMA_NAME as c_int => {
            set_errdata_field((*edata).assoc_context, &raw mut (*edata).schema_name, str);
        }
        f if f == PG_DIAG_TABLE_NAME as c_int => {
            set_errdata_field((*edata).assoc_context, &raw mut (*edata).table_name, str);
        }
        f if f == PG_DIAG_COLUMN_NAME as c_int => {
            set_errdata_field((*edata).assoc_context, &raw mut (*edata).column_name, str);
        }
        f if f == PG_DIAG_DATATYPE_NAME as c_int => {
            set_errdata_field((*edata).assoc_context, &raw mut (*edata).datatype_name, str);
        }
        f if f == PG_DIAG_CONSTRAINT_NAME as c_int => {
            set_errdata_field(
                (*edata).assoc_context,
                &raw mut (*edata).constraint_name,
                str,
            );
        }
        _ => {
            elog!(ERROR, "unsupported ErrorData field id: %d", field);
        }
    }

    0 /* return value does not matter */
}

/*
 * set_errdata_field --- set an ErrorData string field
 */
unsafe fn set_errdata_field(
    cxt: *mut MemoryContextData,
    ptr: *mut *mut c_char,
    str: *const c_char,
) {
    Assert!((*ptr).is_null());
    *ptr = MemoryContextStrdup(cxt, str);
}

/*
 * geterrcode --- return the currently set SQLSTATE error code
 *
 * This is only intended for use in error callback subroutines, since there
 * is no other place outside elog.c where the concept is meaningful.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn geterrcode() -> c_int {
    pg_func!(geterrcode);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    (*edata).sqlerrcode
}

/*
 * geterrposition --- return the currently set error position (0 if none)
 *
 * This is only intended for use in error callback subroutines, since there
 * is no other place outside elog.c where the concept is meaningful.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn geterrposition() -> c_int {
    pg_func!(geterrposition);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    (*edata).cursorpos
}

/*
 * getinternalerrposition --- same for internal error position
 *
 * This is only intended for use in error callback subroutines, since there
 * is no other place outside elog.c where the concept is meaningful.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getinternalerrposition() -> c_int {
    pg_func!(getinternalerrposition);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

    /* we don't bother incrementing recursion_depth */
    CHECK_STACK_DEPTH!();

    (*edata).internalpos
}

/*
 * Functions to allow construction of error message strings separately from
 * the ereport() call itself.
 *
 * The expected calling convention is
 *
 *	pre_format_elog_string(errno, domain), var = format_elog_string(format,...)
 *
 * which can be hidden behind a macro such as GUC_check_errdetail().  We
 * assume that any functions called in the arguments of format_elog_string()
 * cannot result in re-entrant use of these functions --- otherwise the wrong
 * text domain might be used, or the wrong errno substituted for %m.  This is
 * okay for the current usage with GUC check hooks, but might need further
 * effort someday.
 *
 * The result of format_elog_string() is stored in ErrorContext, and will
 * therefore survive until FlushErrorState() is called.
 */
static mut save_format_errnumber: c_int = 0; /* no initializer in the C */
static mut save_format_domain: *const c_char = null(); /* no initializer in the C */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pre_format_elog_string(errnumber: c_int, domain: *const c_char) {
    /* Save errno before evaluation of argument functions can change it */
    save_format_errnumber = errnumber;
    /* Save caller's text domain */
    save_format_domain = domain;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn format_elog_string(mut fmt: *const c_char, args: ...) -> *mut c_char {
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let mut errdata: ErrorData = core::mem::zeroed(); /* uninitialized in the C; MemSet below */
    let edata: *mut ErrorData;
    let oldcontext: MemoryContext;

    /* Initialize a mostly-dummy error frame */
    edata = &raw mut errdata;
    MemSet(edata, 0, size_of::<ErrorData>());
    /* the default text domain is the backend's */
    (*edata).domain = if !save_format_domain.is_null() {
        save_format_domain
    } else {
        PG_TEXTDOMAIN_postgres.as_ptr()
    };
    /* set the errno to be used to interpret %m */
    (*edata).saved_errno = save_format_errnumber;

    oldcontext = MemoryContextSwitchTo(ErrorContext);

    (*edata).message_id = fmt;
    EVALUATE_MESSAGE!(edata, fmt, args; (*edata).domain, message, false, true);

    MemoryContextSwitchTo(oldcontext);

    (*edata).message
}

/*
 * Actual output of the top-of-stack error message
 *
 * In the ereport(ERROR) case this is called from PostgresMain (or not at all,
 * if the error is caught by somebody).  For all other severity levels this
 * is called by errfinish.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EmitErrorReport() {
    pg_func!(EmitErrorReport);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let oldcontext: MemoryContext;

    recursion_depth += 1;
    CHECK_STACK_DEPTH!();
    oldcontext = MemoryContextSwitchTo((*edata).assoc_context);

    /*
     * Reset the formatted timestamp fields before emitting any logs.  This
     * includes all the log destinations and emit_log_hook, as the latter
     * could use log_line_prefix or the formatted timestamps.
     */
    saved_timeval_set = false;
    *(&raw mut formatted_log_time).cast::<c_char>() = 0;

    /*
     * Call hook before sending message to log.  The hook function is allowed
     * to turn off edata->output_to_server, so we must recheck that afterward.
     * Making any other change in the content of edata is not considered
     * supported.
     *
     * Note: the reason why the hook can only turn off output_to_server, and
     * not turn it on, is that it'd be unreliable: we will never get here at
     * all if errstart() deems the message uninteresting.  A hook that could
     * make decisions in that direction would have to hook into errstart(),
     * where it would have much less information available.  emit_log_hook is
     * intended for custom log filtering and custom log message transmission
     * mechanisms.
     *
     * The log hook has access to both the translated and original English
     * error message text, which is passed through to allow it to be used as a
     * message identifier. Note that the original text is not available for
     * detail, detail_log, hint and context text elements.
     */
    if (*edata).output_to_server {
        if let Some(hook) = emit_log_hook {
            /* (*emit_log_hook) (edata) */
            hook(edata);
        }
    }

    /* Send to server log, if enabled */
    if (*edata).output_to_server {
        send_message_to_server_log(edata);
    }

    /* Send to client, if enabled */
    if (*edata).output_to_client {
        send_message_to_frontend(edata);
    }

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;
}

/*
 * CopyErrorData --- obtain a copy of the topmost error stack entry
 *
 * This is only for use in error handler code.  The data is copied into the
 * current memory context, so callers should always switch away from
 * ErrorContext first; otherwise it will be lost when FlushErrorState is done.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyErrorData() -> *mut ErrorData {
    pg_func!(CopyErrorData);
    let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);
    let newedata: *mut ErrorData;

    /*
     * we don't increment recursion_depth because out-of-memory here does not
     * indicate a problem within the error subsystem.
     */
    CHECK_STACK_DEPTH!();

    Assert!(CurrentMemoryContext != ErrorContext);

    /* Copy the struct itself */
    newedata = palloc_object::<ErrorData>();
    memcpy(
        newedata.cast::<c_void>(),
        edata.cast::<c_void>(),
        size_of::<ErrorData>(),
    );

    /*
     * Make copies of separately-allocated strings.  Note that we copy even
     * theoretically-constant strings such as filename.  This is because those
     * could point into JIT-created code segments that might get unloaded at
     * transaction cleanup.  In some cases we need the copied ErrorData to
     * survive transaction boundaries, so we'd better copy those strings too.
     */
    if !(*newedata).filename.is_null() {
        (*newedata).filename = pstrdup((*newedata).filename);
    }
    if !(*newedata).funcname.is_null() {
        (*newedata).funcname = pstrdup((*newedata).funcname);
    }
    if !(*newedata).domain.is_null() {
        (*newedata).domain = pstrdup((*newedata).domain);
    }
    if !(*newedata).context_domain.is_null() {
        (*newedata).context_domain = pstrdup((*newedata).context_domain);
    }
    if !(*newedata).message.is_null() {
        (*newedata).message = pstrdup((*newedata).message);
    }
    if !(*newedata).detail.is_null() {
        (*newedata).detail = pstrdup((*newedata).detail);
    }
    if !(*newedata).detail_log.is_null() {
        (*newedata).detail_log = pstrdup((*newedata).detail_log);
    }
    if !(*newedata).hint.is_null() {
        (*newedata).hint = pstrdup((*newedata).hint);
    }
    if !(*newedata).context.is_null() {
        (*newedata).context = pstrdup((*newedata).context);
    }
    if !(*newedata).backtrace.is_null() {
        (*newedata).backtrace = pstrdup((*newedata).backtrace);
    }
    if !(*newedata).message_id.is_null() {
        (*newedata).message_id = pstrdup((*newedata).message_id);
    }
    if !(*newedata).schema_name.is_null() {
        (*newedata).schema_name = pstrdup((*newedata).schema_name);
    }
    if !(*newedata).table_name.is_null() {
        (*newedata).table_name = pstrdup((*newedata).table_name);
    }
    if !(*newedata).column_name.is_null() {
        (*newedata).column_name = pstrdup((*newedata).column_name);
    }
    if !(*newedata).datatype_name.is_null() {
        (*newedata).datatype_name = pstrdup((*newedata).datatype_name);
    }
    if !(*newedata).constraint_name.is_null() {
        (*newedata).constraint_name = pstrdup((*newedata).constraint_name);
    }
    if !(*newedata).internalquery.is_null() {
        (*newedata).internalquery = pstrdup((*newedata).internalquery);
    }

    /* Use the calling context for string allocation */
    (*newedata).assoc_context = CurrentMemoryContext;

    newedata
}

/*
 * FreeErrorData --- free the structure returned by CopyErrorData.
 *
 * Error handlers should use this in preference to assuming they know all
 * the separately-allocated fields.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeErrorData(edata: *mut ErrorData) {
    FreeErrorDataContents(edata);
    pfree(edata.cast::<c_void>());
}

/*
 * FreeErrorDataContents --- free the subsidiary data of an ErrorData.
 *
 * This can be used on either an error stack entry or a copied ErrorData.
 */
unsafe fn FreeErrorDataContents(edata: *mut ErrorData) {
    if !(*edata).message.is_null() {
        pfree((*edata).message.cast::<c_void>());
    }
    if !(*edata).detail.is_null() {
        pfree((*edata).detail.cast::<c_void>());
    }
    if !(*edata).detail_log.is_null() {
        pfree((*edata).detail_log.cast::<c_void>());
    }
    if !(*edata).hint.is_null() {
        pfree((*edata).hint.cast::<c_void>());
    }
    if !(*edata).context.is_null() {
        pfree((*edata).context.cast::<c_void>());
    }
    if !(*edata).backtrace.is_null() {
        pfree((*edata).backtrace.cast::<c_void>());
    }
    if !(*edata).schema_name.is_null() {
        pfree((*edata).schema_name.cast::<c_void>());
    }
    if !(*edata).table_name.is_null() {
        pfree((*edata).table_name.cast::<c_void>());
    }
    if !(*edata).column_name.is_null() {
        pfree((*edata).column_name.cast::<c_void>());
    }
    if !(*edata).datatype_name.is_null() {
        pfree((*edata).datatype_name.cast::<c_void>());
    }
    if !(*edata).constraint_name.is_null() {
        pfree((*edata).constraint_name.cast::<c_void>());
    }
    if !(*edata).internalquery.is_null() {
        pfree((*edata).internalquery.cast::<c_void>());
    }
}

/*
 * FlushErrorState --- flush the error state after error recovery
 *
 * This should be called by an error handler after it's done processing
 * the error; or as soon as it's done CopyErrorData, if it intends to
 * do stuff that is likely to provoke another error.  You are not "out" of
 * the error subsystem until you have done this.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FlushErrorState() {
    /*
     * Reset stack to empty.  The only case where it would be more than one
     * deep is if we serviced an error that interrupted construction of
     * another message.  We assume control escaped out of that message
     * construction and won't ever go back.
     */
    errordata_stack_depth = -1;
    recursion_depth = 0;
    /* Delete all data in ErrorContext */
    MemoryContextReset(ErrorContext);
}

/*
 * ThrowErrorData --- report an error described by an ErrorData structure
 *
 * This function should be called on an ErrorData structure that isn't stored
 * on the errordata stack and hasn't been processed yet. It will call
 * errstart() and errfinish() as needed, so those should not have already been
 * called.
 *
 * ThrowErrorData() is useful for handling soft errors. It's also useful for
 * re-reporting errors originally reported by background worker processes and
 * then propagated (with or without modification) to the backend responsible
 * for them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ThrowErrorData(edata: *mut ErrorData) {
    let newedata: *mut ErrorData;
    let oldcontext: MemoryContext;

    if !errstart((*edata).elevel, (*edata).domain) {
        return; /* error is not to be reported at all */
    }

    newedata = errordata_ptr(errordata_stack_depth);
    recursion_depth += 1;
    oldcontext = MemoryContextSwitchTo((*newedata).assoc_context);

    /* Copy the supplied fields to the error stack entry. */
    if (*edata).sqlerrcode != 0 {
        (*newedata).sqlerrcode = (*edata).sqlerrcode;
    }
    if !(*edata).message.is_null() {
        (*newedata).message = pstrdup((*edata).message);
    }
    if !(*edata).detail.is_null() {
        (*newedata).detail = pstrdup((*edata).detail);
    }
    if !(*edata).detail_log.is_null() {
        (*newedata).detail_log = pstrdup((*edata).detail_log);
    }
    if !(*edata).hint.is_null() {
        (*newedata).hint = pstrdup((*edata).hint);
    }
    if !(*edata).context.is_null() {
        (*newedata).context = pstrdup((*edata).context);
    }
    if !(*edata).backtrace.is_null() {
        (*newedata).backtrace = pstrdup((*edata).backtrace);
    }
    /* assume message_id is not available */
    if !(*edata).schema_name.is_null() {
        (*newedata).schema_name = pstrdup((*edata).schema_name);
    }
    if !(*edata).table_name.is_null() {
        (*newedata).table_name = pstrdup((*edata).table_name);
    }
    if !(*edata).column_name.is_null() {
        (*newedata).column_name = pstrdup((*edata).column_name);
    }
    if !(*edata).datatype_name.is_null() {
        (*newedata).datatype_name = pstrdup((*edata).datatype_name);
    }
    if !(*edata).constraint_name.is_null() {
        (*newedata).constraint_name = pstrdup((*edata).constraint_name);
    }
    (*newedata).cursorpos = (*edata).cursorpos;
    (*newedata).internalpos = (*edata).internalpos;
    if !(*edata).internalquery.is_null() {
        (*newedata).internalquery = pstrdup((*edata).internalquery);
    }

    MemoryContextSwitchTo(oldcontext);
    recursion_depth -= 1;

    /* Process the error. */
    errfinish((*edata).filename, (*edata).lineno, (*edata).funcname);
}

/*
 * ReThrowError --- re-throw a previously copied error
 *
 * A handler can do CopyErrorData/FlushErrorState to get out of the error
 * subsystem, then do some processing, and finally ReThrowError to re-throw
 * the original error.  This is slower than just PG_RE_THROW() but should
 * be used if the "some processing" is likely to incur another error.
 */
/* pg_noreturn in elog.h; see the port notes at the top for the `()` */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReThrowError(edata: *mut ErrorData) {
    let newedata: *mut ErrorData;

    Assert!((*edata).elevel == ERROR);

    /* Push the data back into the error context */
    recursion_depth += 1;
    MemoryContextSwitchTo(ErrorContext);

    newedata = get_error_stack_entry();
    memcpy(
        newedata.cast::<c_void>(),
        edata.cast::<c_void>(),
        size_of::<ErrorData>(),
    );

    /* Make copies of separately-allocated fields */
    if !(*newedata).message.is_null() {
        (*newedata).message = pstrdup((*newedata).message);
    }
    if !(*newedata).detail.is_null() {
        (*newedata).detail = pstrdup((*newedata).detail);
    }
    if !(*newedata).detail_log.is_null() {
        (*newedata).detail_log = pstrdup((*newedata).detail_log);
    }
    if !(*newedata).hint.is_null() {
        (*newedata).hint = pstrdup((*newedata).hint);
    }
    if !(*newedata).context.is_null() {
        (*newedata).context = pstrdup((*newedata).context);
    }
    if !(*newedata).backtrace.is_null() {
        (*newedata).backtrace = pstrdup((*newedata).backtrace);
    }
    if !(*newedata).schema_name.is_null() {
        (*newedata).schema_name = pstrdup((*newedata).schema_name);
    }
    if !(*newedata).table_name.is_null() {
        (*newedata).table_name = pstrdup((*newedata).table_name);
    }
    if !(*newedata).column_name.is_null() {
        (*newedata).column_name = pstrdup((*newedata).column_name);
    }
    if !(*newedata).datatype_name.is_null() {
        (*newedata).datatype_name = pstrdup((*newedata).datatype_name);
    }
    if !(*newedata).constraint_name.is_null() {
        (*newedata).constraint_name = pstrdup((*newedata).constraint_name);
    }
    if !(*newedata).internalquery.is_null() {
        (*newedata).internalquery = pstrdup((*newedata).internalquery);
    }

    /* Reset the assoc_context to be ErrorContext */
    (*newedata).assoc_context = ErrorContext;

    /* Mark the entry finished, assuming that it was so before throwing */
    *errordata_complete_ptr(errordata_stack_depth) = true;

    recursion_depth -= 1;
    PG_RE_THROW();
}

/*
 * pg_re_throw --- out-of-line implementation of PG_RE_THROW() macro
 */
/* pg_noreturn in elog.h; see the port notes at the top for the `()` */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_re_throw() {
    /* If possible, throw the error to the next outer setjmp handler */
    if !PG_exception_stack.is_null() {
        /*
         * siglongjmp(*PG_exception_stack, 1): the sigjmp_buf array decays to
         * a pointer to its first element (an int on macOS, a struct
         * __jmp_buf_tag in glibc), which the cast gives.
         */
        siglongjmp(PG_exception_stack.cast(), 1);
    } else {
        /*
         * If we get here, elog(ERROR) was thrown inside a PG_TRY block, which
         * we have now exited only to discover that there is no outer setjmp
         * handler to pass the error to.  Had the error been thrown outside
         * the block to begin with, we'd have promoted the error to FATAL, so
         * the correct behavior is to make it FATAL now; that is, emit it and
         * then call proc_exit.
         */
        let edata: *mut ErrorData = errordata_ptr(errordata_stack_depth);

        Assert!(errordata_stack_depth >= 0);
        Assert!((*edata).elevel == ERROR);
        (*edata).elevel = FATAL;

        /*
         * At least in principle, the increase in severity could have changed
         * where-to-output decisions, so recalculate.
         */
        (*edata).output_to_server = should_output_to_server(FATAL);
        (*edata).output_to_client = should_output_to_client(FATAL);

        /*
         * We can use errfinish() for the rest, but we don't want it to call
         * any error context routines a second time.  Since we know we are
         * about to exit, it should be OK to just clear the context stack.
         */
        error_context_stack = null_mut();

        errfinish((*edata).filename, (*edata).lineno, (*edata).funcname);
    }

    /* Doesn't return ... */
    ExceptionalCondition(
        c"pg_re_throw tried to return".as_ptr(),
        __pg_file!(),
        line!() as c_int,
    );
}

/*
 * GetErrorContextStack - Return the context stack, for display/diags
 *
 * Returns a pstrdup'd string in the caller's context which includes the PG
 * error call stack.  It is the caller's responsibility to ensure this string
 * is pfree'd (or its context cleaned up) when done.
 *
 * This information is collected by traversing the error contexts and calling
 * each context's callback function, each of which is expected to call
 * errcontext() to return a string which can be presented to the user.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetErrorContextStack() -> *mut c_char {
    let edata: *mut ErrorData;
    let mut econtext: *mut ErrorContextCallback;

    /*
     * Crank up a stack entry to store the info in.
     */
    recursion_depth += 1;

    edata = get_error_stack_entry();

    /*
     * Set up assoc_context to be the caller's context, so any allocations
     * done (which will include edata->context) will use their context.
     */
    (*edata).assoc_context = CurrentMemoryContext;

    /*
     * Call any context callback functions to collect the context information
     * into edata->context.
     *
     * Errors occurring in callback functions should go through the regular
     * error handling code which should handle any recursive errors, though we
     * double-check above, just in case.
     */
    econtext = error_context_stack;
    while !econtext.is_null() {
        (*econtext).callback.unwrap_unchecked()((*econtext).arg);
        econtext = (*econtext).previous;
    }

    /*
     * Clean ourselves off the stack, any allocations done should have been
     * using edata->assoc_context, which we set up earlier to be the caller's
     * context, so we're free to just remove our entry off the stack and
     * decrement recursion depth and exit.
     */
    errordata_stack_depth -= 1;
    recursion_depth -= 1;

    /*
     * Return a pointer to the string the caller asked for, which should have
     * been allocated in their context.
     */
    (*edata).context
}

/*
 * HaveCompleteError --- do we have a complete error that's being reported?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HaveCompleteError() -> bool {
    if errordata_stack_depth >= 0 {
        return *errordata_complete_ptr(errordata_stack_depth);
    }
    false
}

/*
 * Initialization of error output file
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DebugFileOpen() {
    pg_func!(DebugFileOpen);
    let fd: c_int;
    let istty: c_int;
    /* char OutputFileName[MAXPGPATH], declared with no length in miscadmin.h */
    let OutputFileName_: *const c_char = (&raw const OutputFileName).cast::<c_char>();

    if *OutputFileName_.offset(0) != 0 {
        /*
         * A debug-output file name was given.
         *
         * Make sure we can write the file, and find out if it's a tty.
         */
        fd = open(
            OutputFileName_,
            O_CREAT | O_APPEND | O_WRONLY,
            0o666 as c_int,
        );
        if fd < 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", OutputFileName_)
            );
        }
        istty = isatty(fd);
        close(fd);

        /*
         * Redirect our stderr to the debug output file.
         */
        if freopen(OutputFileName_, c"a".as_ptr(), stderr).is_null() {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!(
                    "could not reopen file \"%s\" as stderr: %m",
                    OutputFileName_
                )
            );
        }

        /*
         * If the file is a tty and we're running under the postmaster, try to
         * send stdout there as well (if it isn't a tty then stderr will block
         * out stdout, so we may as well let stdout go wherever it was going
         * before).
         */
        if istty != 0 && IsUnderPostmaster {
            if freopen(OutputFileName_, c"a".as_ptr(), stdout).is_null() {
                ereport!(
                    FATAL,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not reopen file \"%s\" as stdout: %m",
                        OutputFileName_
                    )
                );
            }
        }
    }
}

/*
 * GUC check_hook for log_min_messages
 *
 * This value is parsed as a comma-separated list of zero or more TYPE:LEVEL
 * elements.  For each element, TYPE corresponds to a bkcategory value (see
 * postmaster/proctypelist.h); LEVEL is one of server_message_level_options.
 *
 * In addition, there must be a single LEVEL element (with no TYPE part)
 * which sets the default level for process types that aren't specified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_log_min_messages(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    let rawstring: *mut c_char;
    let mut elemlist: *mut List = null_mut(); /* uninitialized in the C; set by SplitGUCList */
    let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
    let result: *mut c_char;
    let mut newlevel: [c_int; BACKEND_NUM_TYPES as usize] = [0; BACKEND_NUM_TYPES as usize]; /* uninitialized in the C */
    let mut assigned: [bool; BACKEND_NUM_TYPES as usize] = [false; BACKEND_NUM_TYPES as usize];
    let mut defaultlevel: c_int = -1; /* -1 means not assigned */

    /*
     * const char *const process_types[] = {
     * #define PG_PROCTYPE(bktype, bkcategory, description, main_func, shmem_attach) \
     *     [bktype] = bkcategory,
     * #include "postmaster/proctypelist.h"
     * #undef PG_PROCTYPE
     * };
     *
     * The rows of postmaster/proctypelist.h, in its order, each stored at
     * its bktype.  The highest bktype, B_LOGGER, is BACKEND_NUM_TYPES - 1,
     * so the array has BACKEND_NUM_TYPES elements, and every one is set
     * (checked when this constant is evaluated).
     */
    const process_types: [*const c_char; BACKEND_NUM_TYPES as usize] = {
        let mut a: [*const c_char; BACKEND_NUM_TYPES as usize] =
            [null(); BACKEND_NUM_TYPES as usize];
        a[B_ARCHIVER as usize] = c"archiver".as_ptr();
        a[B_AUTOVAC_LAUNCHER as usize] = c"autovacuum".as_ptr();
        a[B_AUTOVAC_WORKER as usize] = c"autovacuum".as_ptr();
        a[B_BACKEND as usize] = c"backend".as_ptr();
        a[B_BG_WORKER as usize] = c"bgworker".as_ptr();
        a[B_BG_WRITER as usize] = c"bgwriter".as_ptr();
        a[B_CHECKPOINTER as usize] = c"checkpointer".as_ptr();
        a[B_DEAD_END_BACKEND as usize] = c"backend".as_ptr();
        a[B_INVALID as usize] = c"postmaster".as_ptr();
        a[B_IO_WORKER as usize] = c"ioworker".as_ptr();
        a[B_LOGGER as usize] = c"syslogger".as_ptr();
        a[B_SLOTSYNC_WORKER as usize] = c"slotsyncworker".as_ptr();
        a[B_STANDALONE_BACKEND as usize] = c"backend".as_ptr();
        a[B_STARTUP as usize] = c"startup".as_ptr();
        a[B_WAL_RECEIVER as usize] = c"walreceiver".as_ptr();
        a[B_WAL_SENDER as usize] = c"walsender".as_ptr();
        a[B_WAL_SUMMARIZER as usize] = c"walsummarizer".as_ptr();
        a[B_WAL_WRITER as usize] = c"walwriter".as_ptr();
        let mut k = 0;
        while k < a.len() {
            assert!(!a[k].is_null());
            k += 1;
        }
        a
    };
    const _: () = assert!(B_LOGGER as c_int + 1 == BACKEND_NUM_TYPES);

    /* Need a modifiable copy of string. */
    rawstring = guc_strdup(LOG, *newval);
    if rawstring.is_null() {
        return false;
    }

    /* Parse the string into a list. */
    if !SplitGUCList(rawstring, b',' as c_char, &raw mut elemlist) {
        /* syntax error in list */
        GUC_check_errdetail!("List syntax is invalid.");
        list_free(elemlist);
        guc_free(rawstring.cast::<c_void>());
        return false;
    }

    /* Validate and assign log level and process type. */
    foreach_ptr!(c_char, elem, elem__state, elemlist, {
        /*
         * The body is this block: leaving it by `break 'all_good` is the C's
         * `continue` (an unlabeled continue may not leave a labeled block,
         * and the macro's loop has no label).
         */
        'all_good: {
            'lmm_fail: {
                let sep: *mut c_char = strchr(elem, b':' as c_int);

                /*
                 * If there's no ':' separator in the entry, this is the default log
                 * level.  Otherwise it's a process type-specific entry.
                 */
                if sep.is_null() {
                    let mut entry: *const config_enum_entry;
                    let mut found: bool;

                    /* Reject duplicates for default log level. */
                    if defaultlevel != -1 {
                        GUC_check_errdetail!("Redundant specification of default log level.");
                        break 'lmm_fail;
                    }

                    /* Validate the log level */
                    found = false;
                    entry = (&raw const server_message_level_options).cast::<config_enum_entry>();
                    while !entry.is_null() && !(*entry).name.is_null() {
                        if pg_strcasecmp((*entry).name, elem) == 0 {
                            defaultlevel = (*entry).val;
                            found = true;
                            break;
                        }
                        entry = entry.add(1);
                    }

                    if !found {
                        GUC_check_errdetail!("Unrecognized log level: \"%s\".", elem);
                        break 'lmm_fail;
                    }
                } else {
                    let loglevel: *mut c_char = sep.add(1);
                    let ptype: *mut c_char = elem;
                    let mut found: bool;
                    let mut level: c_int = 0; /* uninitialized in the C; set where found */
                    let mut entry: *const config_enum_entry;

                    /*
                     * Temporarily clobber the ':' with a string terminator, so that
                     * we can validate it.  We restore this at the bottom.
                     */
                    *sep = 0;

                    /* Validate the log level */
                    found = false;
                    entry = (&raw const server_message_level_options).cast::<config_enum_entry>();
                    while !entry.is_null() && !(*entry).name.is_null() {
                        if pg_strcasecmp((*entry).name, loglevel) == 0 {
                            level = (*entry).val;
                            found = true;
                            break;
                        }
                        entry = entry.add(1);
                    }

                    if !found {
                        GUC_check_errdetail!(
                            "Unrecognized log level for process type \"%s\": \"%s\".",
                            ptype,
                            loglevel
                        );
                        break 'lmm_fail;
                    }

                    /* Is the process type name valid and unique? */
                    found = false;
                    let mut i: c_int = 0;
                    while i < BACKEND_NUM_TYPES {
                        if pg_strcasecmp(process_types[i as usize], ptype) == 0 {
                            /* Reject duplicates for a process type. */
                            if assigned[i as usize] {
                                GUC_check_errdetail!(
                                    "Redundant log level specification for process type \"%s\".",
                                    ptype
                                );
                                break 'lmm_fail;
                            }

                            newlevel[i as usize] = level;
                            assigned[i as usize] = true;
                            found = true;

                            /*
                             * note: we must keep looking! some process types appear
                             * multiple times in proctypelist.h.
                             */
                        }
                        i += 1;
                    }

                    if !found {
                        GUC_check_errdetail!("Unrecognized process type \"%s\".", ptype);
                        break 'lmm_fail;
                    }

                    /* Put the separator back in place */
                    *sep = b':' as c_char;
                }

                /* all good */
                break 'all_good; /* continue; */
            }

            /* lmm_fail: */
            guc_free(rawstring.cast::<c_void>());
            list_free(elemlist);
            return false;
        }
    });

    /*
     * The default log level must be specified. It is the fallback value.
     */
    if defaultlevel == -1 {
        GUC_check_errdetail!("Default log level was not defined.");
        guc_free(rawstring.cast::<c_void>());
        list_free(elemlist);
        return false;
    }

    /* Apply the default log level to all processes not listed. */
    let mut i: c_int = 0;
    while i < BACKEND_NUM_TYPES {
        if !assigned[i as usize] {
            newlevel[i as usize] = defaultlevel;
        }
        i += 1;
    }

    /*
     * Save an ordered representation of the user-specified string, for the
     * show_hook.
     */
    list_sort(elemlist, Some(log_min_messages_cmp));

    /* strlen() + 1, a size_t, converted to initStringInfoExt()'s int */
    initStringInfoExt(&raw mut buf, (strlen(rawstring) + 1) as c_int);
    foreach_ptr!(c_char, elem, elem__state, elemlist, {
        if foreach_current_index!(elem__state) == 0 {
            appendStringInfoString(&raw mut buf, elem);
        } else {
            appendStringInfo!(&raw mut buf, ", %s", elem);
        }
    });

    result = guc_strdup(LOG, buf.data);
    if result.is_null() {
        pfree(buf.data.cast::<c_void>());
        return false;
    }

    guc_free((*newval).cast::<c_void>());
    *newval = result;

    guc_free(rawstring.cast::<c_void>());
    list_free(elemlist);
    pfree(buf.data.cast::<c_void>());

    /*
     * Pass back data for assign_log_min_messages to use.
     */
    /* BACKEND_NUM_TYPES * sizeof(int): the int converted to size_t */
    *extra = guc_malloc(LOG, BACKEND_NUM_TYPES as usize * size_of::<c_int>());
    if (*extra).is_null() {
        return false;
    }
    memcpy(
        *extra,
        newlevel.as_ptr().cast::<c_void>(),
        BACKEND_NUM_TYPES as usize * size_of::<c_int>(),
    );

    true
}

/*
 * list_sort() callback for check_log_min_messages.  The default element
 * goes first; the rest are ordered by strcmp() of the process type.
 */
unsafe extern "C" fn log_min_messages_cmp(a: *const ListCell, b: *const ListCell) -> c_int {
    let s: *const c_char = *lfirst(a) as *const c_char;
    let t: *const c_char = *lfirst(b) as *const c_char;

    if strchr(s, b':' as c_int).is_null() {
        -1
    } else if strchr(t, b':' as c_int).is_null() {
        1
    } else {
        strcmp(s, t)
    }
}

/*
 * GUC assign_hook for log_min_messages
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_log_min_messages(_newval: *const c_char, extra: *mut c_void) {
    let mut i: c_int = 0;
    while i < BACKEND_NUM_TYPES {
        /* log_min_messages[i] = ((int *) extra)[i]; */
        *(&raw mut log_min_messages).cast::<c_int>().add(i as usize) =
            *extra.cast::<c_int>().add(i as usize);
        i += 1;
    }
}

/*
 * GUC check_hook for backtrace_functions
 *
 * We split the input string, where commas separate function names
 * and certain whitespace chars are ignored, into a \0-separated (and
 * \0\0-terminated) list of function names.  This formulation allows
 * easy scanning when an error is thrown while avoiding the use of
 * non-reentrant strtok(), as well as keeping the output data in a
 * single palloc() chunk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_backtrace_functions(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    /* strlen(), a size_t, stored in an int */
    let newvallen: c_int = strlen(*newval) as c_int;
    let someval: *mut c_char;
    let validlen: c_int;
    let mut i: c_int;
    let mut j: c_int;

    /*
     * Allow characters that can be C identifiers and commas as separators, as
     * well as some whitespace for readability.
     */
    /* the C's four literals, pasted together */
    validlen = strspn(
        *newval,
        c"0123456789_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ, \n\t".as_ptr(),
    ) as c_int;
    if validlen != newvallen {
        GUC_check_errdetail!("Invalid character.");
        return false;
    }

    if *(*newval).offset(0) == 0 {
        *extra = null_mut();
        return true;
    }

    /*
     * Allocate space for the output and create the copy.  We could discount
     * whitespace chars to save some memory, but it doesn't seem worth the
     * trouble.
     */
    /* newvallen + 1 + 1, an int, converted to guc_malloc()'s size_t */
    someval = guc_malloc(LOG, newvallen.wrapping_add(1).wrapping_add(1) as usize).cast::<c_char>();
    if someval.is_null() {
        return false;
    }
    i = 0;
    j = 0;
    while i < newvallen {
        if *(*newval).offset(i as isize) == b',' as c_char {
            *someval.offset(j as isize) = 0; /* next item */
            j += 1;
        } else if *(*newval).offset(i as isize) == b' ' as c_char
            || *(*newval).offset(i as isize) == b'\n' as c_char
            || *(*newval).offset(i as isize) == b'\t' as c_char
        {
            /* ignore these */
        } else {
            *someval.offset(j as isize) = *(*newval).offset(i as isize); /* copy anything else */
            j += 1;
        }
        i += 1;
    }

    /* two \0s end the setting */
    *someval.offset(j as isize) = 0;
    *someval.offset(j as isize + 1) = 0;

    *extra = someval.cast::<c_void>();
    true
}

/*
 * GUC assign_hook for backtrace_functions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_backtrace_functions(_newval: *const c_char, extra: *mut c_void) {
    backtrace_function_list = extra as *mut c_char;
}

/*
 * GUC check_hook for log_destination
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_log_destination(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    let rawstring: *mut c_char;
    let mut elemlist: *mut List = null_mut(); /* uninitialized in the C; set by SplitIdentifierString */
    let mut l: *mut ListCell;
    let mut newlogdest: c_int = 0;
    let myextra: *mut c_int;

    /* Need a modifiable copy of string */
    rawstring = pstrdup(*newval);

    /* Parse string into list of identifiers */
    if !SplitIdentifierString(rawstring, b',' as c_char, &raw mut elemlist) {
        /* syntax error in list */
        GUC_check_errdetail!("List syntax is invalid.");
        pfree(rawstring.cast::<c_void>());
        list_free(elemlist);
        return false;
    }

    foreach!(l, elemlist, {
        let tok: *mut c_char = *lfirst(l) as *mut c_char;

        if pg_strcasecmp(tok, c"stderr".as_ptr()) == 0 {
            newlogdest |= LOG_DESTINATION_STDERR;
        } else if pg_strcasecmp(tok, c"csvlog".as_ptr()) == 0 {
            newlogdest |= LOG_DESTINATION_CSVLOG;
        } else if pg_strcasecmp(tok, c"jsonlog".as_ptr()) == 0 {
            newlogdest |= LOG_DESTINATION_JSONLOG;
        }
        /* #ifdef HAVE_SYSLOG: the arm is there only in such a build */
        else if cfg!(HAVE_SYSLOG) && pg_strcasecmp(tok, c"syslog".as_ptr()) == 0 {
            newlogdest |= LOG_DESTINATION_SYSLOG;
        }
        /* #ifdef WIN32 */
        else if cfg!(windows) && pg_strcasecmp(tok, c"eventlog".as_ptr()) == 0 {
            newlogdest |= LOG_DESTINATION_EVENTLOG;
        } else {
            GUC_check_errdetail!("Unrecognized key word: \"%s\".", tok);
            pfree(rawstring.cast::<c_void>());
            list_free(elemlist);
            return false;
        }
    });

    pfree(rawstring.cast::<c_void>());
    list_free(elemlist);

    myextra = guc_malloc(LOG, size_of::<c_int>()).cast::<c_int>();
    if myextra.is_null() {
        return false;
    }
    *myextra = newlogdest;
    *extra = myextra.cast::<c_void>();

    true
}

/*
 * GUC assign_hook for log_destination
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_log_destination(_newval: *const c_char, extra: *mut c_void) {
    Log_destination = *(extra as *mut c_int);
}

/*
 * GUC assign_hook for syslog_ident
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_syslog_ident(newval: *const c_char, _extra: *mut c_void) {
    #[cfg(HAVE_SYSLOG)]
    {
        /*
         * guc.c is likely to call us repeatedly with same parameters, so don't
         * thrash the syslog connection unnecessarily.  Also, we do not re-open
         * the connection until needed, since this routine will get called whether
         * or not Log_destination actually mentions syslog.
         *
         * Note that we make our own copy of the ident string rather than relying
         * on guc.c's.  This may be overly paranoid, but it ensures that we cannot
         * accidentally free a string that syslog is still using.
         */
        if syslog_ident.is_null() || strcmp(syslog_ident, newval) != 0 {
            if openlog_done {
                closelog();
                openlog_done = false;
            }
            free(syslog_ident.cast::<c_void>());
            syslog_ident = strdup(newval);
            /* if the strdup fails, we will cope in write_syslog() */
        }
    }
    #[cfg(not(HAVE_SYSLOG))]
    let _ = newval;
    /* Without syslog support, just ignore it */
}

/*
 * GUC assign_hook for syslog_facility
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_syslog_facility(newval: c_int, _extra: *mut c_void) {
    #[cfg(HAVE_SYSLOG)]
    {
        /*
         * As above, don't thrash the syslog connection unnecessarily.
         */
        if syslog_facility != newval {
            if openlog_done {
                closelog();
                openlog_done = false;
            }
            syslog_facility = newval;
        }
    }
    #[cfg(not(HAVE_SYSLOG))]
    let _ = newval;
    /* Without syslog support, just ignore it */
}

/*
 * Write a message line to syslog
 */
#[cfg(HAVE_SYSLOG)]
unsafe fn write_syslog(level: c_int, mut line: *const c_char) {
    static mut seq: c_ulong = 0;

    let mut len: c_int;
    let mut nlpos: *const c_char;

    /* Open syslog connection if not done yet */
    if !openlog_done {
        openlog(
            if !syslog_ident.is_null() {
                syslog_ident
            } else {
                c"postgres".as_ptr()
            },
            LOG_PID | LOG_NDELAY | LOG_NOWAIT,
            syslog_facility,
        );
        openlog_done = true;
    }

    /*
     * We add a sequence number to each log message to suppress "same"
     * messages.
     */
    seq = seq.wrapping_add(1);

    /*
     * Our problem here is that many syslog implementations don't handle long
     * messages in an acceptable manner. While this function doesn't help that
     * fact, it does work around by splitting up messages into smaller pieces.
     *
     * We divide into multiple syslog() calls if message is too long or if the
     * message contains embedded newline(s).
     */
    /* strlen(), a size_t, stored in an int */
    len = strlen(line) as c_int;
    nlpos = strchr(line, b'\n' as c_int);
    if syslog_split_messages && (len > PG_SYSLOG_LIMIT || !nlpos.is_null()) {
        let mut chunk_nr: c_int = 0;

        while len > 0 {
            let mut buf: [c_char; PG_SYSLOG_LIMIT as usize + 1] = [0; PG_SYSLOG_LIMIT as usize + 1]; /* uninitialized in the C */
            let mut buflen: c_int;
            let mut i: c_int;

            /* if we start at a newline, move ahead one char */
            if *line.offset(0) == b'\n' as c_char {
                line = line.add(1);
                len -= 1;
                /* we need to recompute the next newline's position, too */
                nlpos = strchr(line, b'\n' as c_int);
                continue;
            }

            /* copy one line, or as much as will fit, to buf */
            if !nlpos.is_null() {
                /* a ptrdiff_t stored in an int */
                buflen = nlpos.offset_from(line) as c_int;
            } else {
                buflen = len;
            }
            buflen = Min(buflen, PG_SYSLOG_LIMIT);
            memcpy(
                buf.as_mut_ptr().cast::<c_void>(),
                line.cast::<c_void>(),
                buflen as usize,
            );
            *buf.as_mut_ptr().offset(buflen as isize) = 0;

            /* trim to multibyte letter boundary */
            buflen = pg_mbcliplen(buf.as_ptr(), buflen, buflen);
            if buflen <= 0 {
                return;
            }
            *buf.as_mut_ptr().offset(buflen as isize) = 0;

            /* already word boundary? */
            if *line.offset(buflen as isize) != 0
                && isspace(*line.offset(buflen as isize) as u8 as c_int) == 0
            {
                /* try to divide at word boundary */
                i = buflen - 1;
                while i > 0 && isspace(*buf.as_ptr().offset(i as isize) as u8 as c_int) == 0 {
                    i -= 1;
                }

                if i > 0 {
                    /* else couldn't divide word boundary */
                    buflen = i;
                    *buf.as_mut_ptr().offset(i as isize) = 0;
                }
            }

            chunk_nr += 1;

            if syslog_sequence_numbers {
                syslog(level, c"[%lu-%d] %s".as_ptr(), seq, chunk_nr, buf.as_ptr());
            } else {
                syslog(level, c"[%d] %s".as_ptr(), chunk_nr, buf.as_ptr());
            }

            line = line.offset(buflen as isize);
            len -= buflen;
        }
    } else {
        /* message short enough */
        if syslog_sequence_numbers {
            syslog(level, c"[%lu] %s".as_ptr(), seq, line);
        } else {
            syslog(level, c"%s".as_ptr(), line);
        }
    }
}

/*
 * Get the PostgreSQL equivalent of the Windows ANSI code page.  "ANSI" system
 * interfaces (e.g. CreateFileA()) expect string arguments in this encoding.
 * Every process in a given system will find the same value at all times.
 */
#[cfg(windows)]
unsafe fn GetACPEncoding() -> c_int {
    static mut encoding: c_int = -2;

    if encoding == -2 {
        encoding = pg_codepage_to_encoding(GetACP());
    }

    encoding
}

/*
 * Write a message line to the windows event log
 */
#[cfg(windows)]
unsafe fn write_eventlog(level: c_int, line: *const c_char, len: c_int) {
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut eventlevel: c_int =
        EVENTLOG_ERROR_TYPE as c_int;
    static mut evtHandle: HANDLE = INVALID_HANDLE_VALUE;

    if evtHandle == INVALID_HANDLE_VALUE {
        evtHandle = RegisterEventSource(
            null(),
            if !event_source.is_null() {
                event_source
            } else {
                DEFAULT_EVENT_SOURCE.as_ptr()
            },
        );
        if evtHandle.is_null() {
            evtHandle = INVALID_HANDLE_VALUE;
            return;
        }
    }

    match level {
        DEBUG5 | DEBUG4 | DEBUG3 | DEBUG2 | DEBUG1 | LOG | LOG_SERVER_ONLY | INFO | NOTICE => {
            eventlevel = EVENTLOG_INFORMATION_TYPE as c_int;
        }
        WARNING | WARNING_CLIENT_ONLY => {
            eventlevel = EVENTLOG_WARNING_TYPE as c_int;
        }
        /* ERROR, FATAL, FATAL_CLIENT_ONLY, PANIC and default */
        _ => {
            eventlevel = EVENTLOG_ERROR_TYPE as c_int;
        }
    }

    /*
     * If message character encoding matches the encoding expected by
     * ReportEventA(), call it to avoid the hazards of conversion.  Otherwise,
     * try to convert the message to UTF16 and write it with ReportEventW().
     * Fall back on ReportEventA() if conversion failed.
     *
     * Since we palloc the structure required for conversion, also fall
     * through to writing unconverted if we have not yet set up
     * CurrentMemoryContext.
     *
     * Also verify that we are not on our way into error recursion trouble due
     * to error messages thrown deep inside pgwin32_message_to_UTF16().
     */
    if !in_error_recursion_trouble()
        && !CurrentMemoryContext.is_null()
        && GetMessageEncoding() != GetACPEncoding()
    {
        let utf16: *mut WCHAR;

        utf16 = pgwin32_message_to_UTF16(line, len, null_mut());
        if !utf16.is_null() {
            let mut utf16_const: *const WCHAR = utf16;

            ReportEventW(
                evtHandle,
                eventlevel as _,
                0,
                0, /* All events are Id 0 */
                null_mut(),
                1,
                0,
                &raw mut utf16_const,
                null_mut(),
            );
            /* XXX Try ReportEventA() when ReportEventW() fails? */

            pfree(utf16.cast::<c_void>());
            return;
        }
    }
    let mut line_: *const c_char = line;
    ReportEventA(
        evtHandle,
        eventlevel as _,
        0,
        0, /* All events are Id 0 */
        null_mut(),
        1,
        0,
        &raw mut line_,
        null_mut(),
    );
}

unsafe fn write_console(line: *const c_char, len: c_int) {
    let rc: isize;

    #[cfg(windows)]
    {
        /*
         * Try to convert the message to UTF16 and write it with WriteConsoleW().
         * Fall back on write() if anything fails.
         *
         * In contrast to write_eventlog(), don't skip straight to write() based
         * on the applicable encodings.  Unlike WriteConsoleW(), write() depends
         * on the suitability of the console output code page.  Since we put
         * stderr into binary mode in SubPostmasterMain(), write() skips the
         * necessary translation anyway.
         *
         * WriteConsoleW() will fail if stderr is redirected, so just fall through
         * to writing unconverted to the logfile in this case.
         *
         * Since we palloc the structure required for conversion, also fall
         * through to writing unconverted if we have not yet set up
         * CurrentMemoryContext.
         */
        if !in_error_recursion_trouble() && !redirection_done && !CurrentMemoryContext.is_null() {
            let utf16: *mut WCHAR;
            let mut utf16len: c_int = 0; /* uninitialized in the C */

            utf16 = pgwin32_message_to_UTF16(line, len, &raw mut utf16len);
            if !utf16.is_null() {
                let stdHandle: HANDLE;
                let mut written: DWORD = 0; /* uninitialized in the C */

                stdHandle = GetStdHandle(STD_ERROR_HANDLE);
                if WriteConsoleW(
                    stdHandle,
                    utf16.cast(),
                    utf16len as _,
                    &raw mut written,
                    null_mut(),
                ) != 0
                {
                    pfree(utf16.cast::<c_void>());
                    return;
                }

                /*
                 * In case WriteConsoleW() failed, fall back to writing the
                 * message unconverted.
                 */
                pfree(utf16.cast::<c_void>());
            }
        }
    }
    #[cfg(not(windows))]
    {
        /*
         * Conversion on non-win32 platforms is not implemented yet. It requires
         * non-throw version of pg_do_encoding_conversion(), that converts
         * unconvertible characters to '?' without errors.
         *
         * XXX: We have a no-throw version now. It doesn't convert to '?' though.
         */
    }

    /*
     * We ignore any error from write() here.  We have no useful way to report
     * it ... certainly whining on stderr isn't likely to be productive.
     */
    /* len, an int, converted to write()'s size_t */
    rc = write(fileno(stderr), line.cast::<c_void>(), len as usize) as isize;
    let _ = rc;
}

/*
 * get_formatted_log_time -- compute and get the log timestamp.
 *
 * The timestamp is computed if not set yet, so as it is kept consistent
 * among all the log destinations that require it to be consistent.  Note
 * that the computed timestamp is returned in a static buffer, not
 * palloc()'d.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_formatted_log_time() -> *mut c_char {
    let stamp_time: pg_time_t;
    let mut msbuf: [c_char; 13] = [0; 13]; /* uninitialized in the C */
    let formatted_log_time_: *mut c_char = (&raw mut formatted_log_time).cast::<c_char>();

    /* leave if already computed */
    if *formatted_log_time_.offset(0) != 0 {
        return formatted_log_time_;
    }

    if !saved_timeval_set {
        gettimeofday(&raw mut saved_timeval, null_mut());
        saved_timeval_set = true;
    }

    stamp_time = saved_timeval.tv_sec as pg_time_t;

    /*
     * Note: we expect that guc.c will ensure that log_timezone is set up (at
     * least with a minimal GMT value) before Log_line_prefix can become
     * nonempty or CSV/JSON mode can be selected.
     */
    pg_strftime(
        formatted_log_time_,
        FORMATTED_TS_LEN,
        /* leave room for milliseconds... */
        c"%Y-%m-%d %H:%M:%S     %Z".as_ptr(),
        pg_localtime(&raw const stamp_time, log_timezone),
    );

    /* 'paste' milliseconds into place... */
    sprintf!(
        msbuf.as_mut_ptr(),
        ".%03d",
        (saved_timeval.tv_usec / 1000) as c_int
    );
    memcpy(
        formatted_log_time_.add(19).cast::<c_void>(),
        msbuf.as_ptr().cast::<c_void>(),
        4,
    );

    formatted_log_time_
}

/*
 * reset_formatted_start_time -- reset the start timestamp
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reset_formatted_start_time() {
    *(&raw mut formatted_start_time).cast::<c_char>() = 0;
}

/*
 * get_formatted_start_time -- compute and get the start timestamp.
 *
 * The timestamp is computed if not set yet.  Note that the computed
 * timestamp is returned in a static buffer, not palloc()'d.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_formatted_start_time() -> *mut c_char {
    let stamp_time: pg_time_t = MyStartTime as pg_time_t;
    let formatted_start_time_: *mut c_char = (&raw mut formatted_start_time).cast::<c_char>();

    /* leave if already computed */
    if *formatted_start_time_.offset(0) != 0 {
        return formatted_start_time_;
    }

    /*
     * Note: we expect that guc.c will ensure that log_timezone is set up (at
     * least with a minimal GMT value) before Log_line_prefix can become
     * nonempty or CSV/JSON mode can be selected.
     */
    pg_strftime(
        formatted_start_time_,
        FORMATTED_TS_LEN,
        c"%Y-%m-%d %H:%M:%S %Z".as_ptr(),
        pg_localtime(&raw const stamp_time, log_timezone),
    );

    formatted_start_time_
}

/*
 * check_log_of_query -- check if a query can be logged
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_log_of_query(edata: *mut ErrorData) -> bool {
    /* log required? */
    if !is_log_level_output((*edata).elevel, log_min_error_statement) {
        return false;
    }

    /* query log wanted? */
    if (*edata).hide_stmt {
        return false;
    }

    /* query string available? */
    if debug_query_string.is_null() {
        return false;
    }

    true
}

/*
 * get_backend_type_for_log -- backend type for log entries
 *
 * Returns a pointer to a static buffer, not palloc()'d.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_backend_type_for_log() -> *const c_char {
    let backend_type_str: *const c_char;

    if MyProcPid == PostmasterPid {
        backend_type_str = c"postmaster".as_ptr();
    } else if MyBackendType == B_BG_WORKER {
        if !MyBgworkerEntry.is_null() {
            backend_type_str = (&raw const (*MyBgworkerEntry).bgw_type).cast::<c_char>();
        } else {
            backend_type_str = c"early bgworker".as_ptr();
        }
    } else {
        backend_type_str = GetBackendTypeDesc(MyBackendType);
    }

    backend_type_str
}

/*
 * process_log_prefix_padding --- helper function for processing the format
 * string in log_line_prefix
 *
 * Note: This function returns NULL if it finds something which
 * it deems invalid in the format string.
 */
unsafe fn process_log_prefix_padding(mut p: *const c_char, ppadding: *mut c_int) -> *const c_char {
    let mut paddingsign: c_int = 1;
    let mut padding: c_int = 0;

    if *p == b'-' as c_char {
        p = p.add(1);

        if *p == 0 {
            /* Did the buf end in %- ? */
            return null();
        }
        paddingsign = -1;
    }

    /* generate an int version of the numerical string */
    while *p >= b'0' as c_char && *p <= b'9' as c_char {
        /* padding * 10 + (*p++ - '0'), in int, wrapping as the C does */
        padding = padding
            .wrapping_mul(10)
            .wrapping_add(*p as c_int - b'0' as c_int);
        p = p.add(1);
    }

    /* format is invalid if it ends with the padding number */
    if *p == 0 {
        return null();
    }

    padding = padding.wrapping_mul(paddingsign);
    *ppadding = padding;
    p
}

/*
 * Format log status information using Log_line_prefix.
 */
unsafe fn log_line_prefix(buf: StringInfo, edata: *mut ErrorData) {
    log_status_format(buf, Log_line_prefix, edata);
}

/*
 * Format log status info; append to the provided buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn log_status_format(
    buf: StringInfo,
    format: *const c_char,
    edata: *mut ErrorData,
) {
    /* static counter for line numbers */
    static mut log_line_number: c_long = 0;

    /* has counter been reset in current process? */
    static mut log_my_pid: c_int = 0;
    let mut padding: c_int = 0; /* uninitialized in the C; set before every use */
    let mut p: *const c_char;

    /*
     * This is one of the few places where we'd rather not inherit a static
     * variable's value from the postmaster.  But since we will, reset it when
     * MyProcPid changes. MyStartTime also changes when MyProcPid does, so
     * reset the formatted start timestamp too.
     */
    if log_my_pid != MyProcPid {
        log_line_number = 0;
        log_my_pid = MyProcPid;
        reset_formatted_start_time();
    }
    log_line_number = log_line_number.wrapping_add(1);

    if format.is_null() {
        return; /* in case guc hasn't run yet */
    }

    p = format;
    while *p != 0 {
        if *p != b'%' as c_char {
            /* literal char, just copy */
            appendStringInfoChar(buf, *p);
            p = p.add(1);
            continue;
        }

        /* must be a '%', so skip to the next char */
        p = p.add(1);
        if *p == 0 {
            break; /* format error - ignore it */
        } else if *p == b'%' as c_char {
            /* string contains %% */
            appendStringInfoChar(buf, b'%' as c_char);
            p = p.add(1);
            continue;
        }

        /*
         * Process any formatting which may exist after the '%'.  Note that
         * process_log_prefix_padding moves p past the padding number if it
         * exists.
         *
         * Note: Since only '-', '0' to '9' are valid formatting characters we
         * can do a quick check here to pre-check for formatting. If the char
         * is not formatting then we can skip a useless function call.
         *
         * Further note: At least on some platforms, passing %*s rather than
         * %s to appendStringInfo() is substantially slower, so many of the
         * cases below avoid doing that unless non-zero padding is in fact
         * specified.
         */
        if *p > b'9' as c_char {
            padding = 0;
        } else {
            p = process_log_prefix_padding(p, &raw mut padding);
            if p.is_null() {
                break;
            }
        }

        /* process the option */
        match *p as u8 {
            b'a' => {
                if !MyProcPort.is_null() {
                    let mut appname: *const c_char = application_name;

                    if appname.is_null() || *appname == 0 {
                        appname = err_gettext(c"[unknown]".as_ptr());
                    }
                    if padding != 0 {
                        appendStringInfo!(buf, "%*s", padding, appname);
                    } else {
                        appendStringInfoString(buf, appname);
                    }
                } else if padding != 0 {
                    appendStringInfoSpaces(
                        buf,
                        if padding > 0 {
                            padding
                        } else {
                            padding.wrapping_neg()
                        },
                    );
                }
            }
            b'b' => {
                let backend_type_str: *const c_char = get_backend_type_for_log();

                if padding != 0 {
                    appendStringInfo!(buf, "%*s", padding, backend_type_str);
                } else {
                    appendStringInfoString(buf, backend_type_str);
                }
            }
            b'u' => {
                if !MyProcPort.is_null() {
                    let mut username: *const c_char = (*MyProcPort).user_name;

                    if username.is_null() || *username == 0 {
                        username = err_gettext(c"[unknown]".as_ptr());
                    }
                    if padding != 0 {
                        appendStringInfo!(buf, "%*s", padding, username);
                    } else {
                        appendStringInfoString(buf, username);
                    }
                } else if padding != 0 {
                    appendStringInfoSpaces(
                        buf,
                        if padding > 0 {
                            padding
                        } else {
                            padding.wrapping_neg()
                        },
                    );
                }
            }
            b'd' => {
                if !MyProcPort.is_null() {
                    let mut dbname: *const c_char = (*MyProcPort).database_name;

                    if dbname.is_null() || *dbname == 0 {
                        dbname = err_gettext(c"[unknown]".as_ptr());
                    }
                    if padding != 0 {
                        appendStringInfo!(buf, "%*s", padding, dbname);
                    } else {
                        appendStringInfoString(buf, dbname);
                    }
                } else if padding != 0 {
                    appendStringInfoSpaces(
                        buf,
                        if padding > 0 {
                            padding
                        } else {
                            padding.wrapping_neg()
                        },
                    );
                }
            }
            b'c' => {
                /*
                 * "%" PRIx64 ".%x": PRIx64 is "llx" on macOS and "lx" in
                 * glibc, the same conversion of a 64-bit value; the int64
                 * MyStartTime and the int MyProcPid are passed as the
                 * unsigned values the conversions read.
                 */
                if padding != 0 {
                    let mut strfbuf: [c_char; 128] = [0; 128]; /* uninitialized in the C */

                    snprintf!(
                        strfbuf.as_mut_ptr(),
                        size_of::<[c_char; 128]>() - 1,
                        "%llx.%x",
                        MyStartTime as u64,
                        MyProcPid as c_uint
                    );
                    appendStringInfo!(buf, "%*s", padding, strfbuf.as_ptr());
                } else {
                    appendStringInfo!(buf, "%llx.%x", MyStartTime as u64, MyProcPid as c_uint);
                }
            }
            b'p' => {
                if padding != 0 {
                    appendStringInfo!(buf, "%*d", padding, MyProcPid);
                } else {
                    appendStringInfo!(buf, "%d", MyProcPid);
                }
            }

            b'P' => {
                if !MyProc.is_null() {
                    let leader: *mut PGPROC = (*MyProc).lockGroupLeader;

                    /*
                     * Show the leader only for active parallel workers. This
                     * leaves out the leader of a parallel group.
                     */
                    if leader.is_null() || (*leader).pid == MyProcPid {
                        appendStringInfoSpaces(
                            buf,
                            if padding > 0 {
                                padding
                            } else {
                                padding.wrapping_neg()
                            },
                        );
                    } else if padding != 0 {
                        appendStringInfo!(buf, "%*d", padding, (*leader).pid);
                    } else {
                        appendStringInfo!(buf, "%d", (*leader).pid);
                    }
                } else if padding != 0 {
                    appendStringInfoSpaces(
                        buf,
                        if padding > 0 {
                            padding
                        } else {
                            padding.wrapping_neg()
                        },
                    );
                }
            }

            b'l' => {
                if padding != 0 {
                    appendStringInfo!(buf, "%*ld", padding, log_line_number);
                } else {
                    appendStringInfo!(buf, "%ld", log_line_number);
                }
            }
            b'm' => {
                let formatted_log_time_: *mut c_char =
                    (&raw mut formatted_log_time).cast::<c_char>();

                /* force a log timestamp reset */
                *formatted_log_time_.offset(0) = 0;
                let _ = get_formatted_log_time();

                if padding != 0 {
                    appendStringInfo!(buf, "%*s", padding, formatted_log_time_);
                } else {
                    appendStringInfoString(buf, formatted_log_time_);
                }
            }
            b't' => {
                let stamp_time: pg_time_t = time(null_mut()) as pg_time_t;
                let mut strfbuf: [c_char; 128] = [0; 128]; /* uninitialized in the C */

                pg_strftime(
                    strfbuf.as_mut_ptr(),
                    size_of::<[c_char; 128]>(),
                    c"%Y-%m-%d %H:%M:%S %Z".as_ptr(),
                    pg_localtime(&raw const stamp_time, log_timezone),
                );
                if padding != 0 {
                    appendStringInfo!(buf, "%*s", padding, strfbuf.as_ptr());
                } else {
                    appendStringInfoString(buf, strfbuf.as_ptr());
                }
            }
            b'n' => {
                let mut strfbuf: [c_char; 128] = [0; 128]; /* uninitialized in the C */

                if !saved_timeval_set {
                    gettimeofday(&raw mut saved_timeval, null_mut());
                    saved_timeval_set = true;
                }

                snprintf!(
                    strfbuf.as_mut_ptr(),
                    size_of::<[c_char; 128]>(),
                    "%ld.%03d",
                    saved_timeval.tv_sec as c_long,
                    (saved_timeval.tv_usec / 1000) as c_int
                );

                if padding != 0 {
                    appendStringInfo!(buf, "%*s", padding, strfbuf.as_ptr());
                } else {
                    appendStringInfoString(buf, strfbuf.as_ptr());
                }
            }
            b's' => {
                let start_time: *mut c_char = get_formatted_start_time();

                if padding != 0 {
                    appendStringInfo!(buf, "%*s", padding, start_time);
                } else {
                    appendStringInfoString(buf, start_time);
                }
            }
            b'i' => {
                if !MyProcPort.is_null() {
                    let psdisp: *const c_char;
                    let mut displen: c_int = 0; /* uninitialized in the C; set by get_ps_display */

                    psdisp = get_ps_display(&raw mut displen);
                    if padding != 0 {
                        appendStringInfo!(buf, "%*s", padding, psdisp);
                    } else {
                        appendBinaryStringInfo(buf, psdisp.cast::<c_void>(), displen);
                    }
                } else if padding != 0 {
                    appendStringInfoSpaces(
                        buf,
                        if padding > 0 {
                            padding
                        } else {
                            padding.wrapping_neg()
                        },
                    );
                }
            }
            b'L' => {
                let local_host: *const c_char;

                if !MyProcPort.is_null() {
                    if (*MyProcPort).local_host[0] == 0 {
                        /*
                         * First time through: cache the lookup, since it
                         * might not have trivial cost.
                         */
                        let _ = pg_getnameinfo_all(
                            &raw const (*MyProcPort).laddr.addr,
                            (*MyProcPort).laddr.salen as c_int,
                            (&raw mut (*MyProcPort).local_host).cast::<c_char>(),
                            /* sizeof(MyProcPort->local_host), converted to int */
                            size_of::<[c_char; 64]>() as c_int,
                            null_mut(),
                            0,
                            NI_NUMERICHOST | NI_NUMERICSERV,
                        );
                    }
                    local_host = (&raw const (*MyProcPort).local_host).cast::<c_char>();
                } else {
                    /* Background process, or connection not yet made */
                    local_host = c"[none]".as_ptr();
                }
                if padding != 0 {
                    appendStringInfo!(buf, "%*s", padding, local_host);
                } else {
                    appendStringInfoString(buf, local_host);
                }
            }
            b'r' => {
                if !MyProcPort.is_null() && !(*MyProcPort).remote_host.is_null() {
                    if padding != 0 {
                        if !(*MyProcPort).remote_port.is_null()
                            && *(*MyProcPort).remote_port.offset(0) != 0
                        {
                            /*
                             * This option is slightly special as the port
                             * number may be appended onto the end. Here we
                             * need to build 1 string which contains the
                             * remote_host and optionally the remote_port (if
                             * set) so we can properly align the string.
                             */

                            let hostport: *mut c_char;

                            hostport = psprintf!(
                                "%s(%s)",
                                (*MyProcPort).remote_host,
                                (*MyProcPort).remote_port
                            );
                            appendStringInfo!(buf, "%*s", padding, hostport);
                            pfree(hostport.cast::<c_void>());
                        } else {
                            appendStringInfo!(buf, "%*s", padding, (*MyProcPort).remote_host);
                        }
                    } else {
                        /* padding is 0, so we don't need a temp buffer */
                        appendStringInfoString(buf, (*MyProcPort).remote_host);
                        if !(*MyProcPort).remote_port.is_null()
                            && *(*MyProcPort).remote_port.offset(0) != 0
                        {
                            appendStringInfo!(buf, "(%s)", (*MyProcPort).remote_port);
                        }
                    }
                } else if padding != 0 {
                    appendStringInfoSpaces(
                        buf,
                        if padding > 0 {
                            padding
                        } else {
                            padding.wrapping_neg()
                        },
                    );
                }
            }
            b'h' => {
                if !MyProcPort.is_null() && !(*MyProcPort).remote_host.is_null() {
                    if padding != 0 {
                        appendStringInfo!(buf, "%*s", padding, (*MyProcPort).remote_host);
                    } else {
                        appendStringInfoString(buf, (*MyProcPort).remote_host);
                    }
                } else if padding != 0 {
                    appendStringInfoSpaces(
                        buf,
                        if padding > 0 {
                            padding
                        } else {
                            padding.wrapping_neg()
                        },
                    );
                }
            }
            b'q' => {
                /* in postmaster and friends, stop if %q is seen */
                /* in a backend, just ignore */
                if MyProcPort.is_null() {
                    return;
                }
            }
            b'v' => {
                /* keep VXID format in sync with lockfuncs.c */
                if !MyProc.is_null() && (*MyProc).vxid.procNumber != INVALID_PROC_NUMBER {
                    if padding != 0 {
                        let mut strfbuf: [c_char; 128] = [0; 128]; /* uninitialized in the C */

                        snprintf!(
                            strfbuf.as_mut_ptr(),
                            size_of::<[c_char; 128]>() - 1,
                            "%d/%u",
                            (*MyProc).vxid.procNumber,
                            (*MyProc).vxid.lxid
                        );
                        appendStringInfo!(buf, "%*s", padding, strfbuf.as_ptr());
                    } else {
                        appendStringInfo!(
                            buf,
                            "%d/%u",
                            (*MyProc).vxid.procNumber,
                            (*MyProc).vxid.lxid
                        );
                    }
                } else if padding != 0 {
                    appendStringInfoSpaces(
                        buf,
                        if padding > 0 {
                            padding
                        } else {
                            padding.wrapping_neg()
                        },
                    );
                }
            }
            b'x' => {
                if padding != 0 {
                    appendStringInfo!(buf, "%*u", padding, GetTopTransactionIdIfAny());
                } else {
                    appendStringInfo!(buf, "%u", GetTopTransactionIdIfAny());
                }
            }
            b'e' => {
                if padding != 0 {
                    appendStringInfo!(buf, "%*s", padding, unpack_sql_state((*edata).sqlerrcode));
                } else {
                    appendStringInfoString(buf, unpack_sql_state((*edata).sqlerrcode));
                }
            }
            b'Q' => {
                /* "%*" PRId64 and "%" PRId64: an int64 */
                if padding != 0 {
                    appendStringInfo!(buf, "%*lld", padding, pgstat_get_my_query_id());
                } else {
                    appendStringInfo!(buf, "%lld", pgstat_get_my_query_id());
                }
            }
            _ => { /* format error - ignore it */ }
        }
        p = p.add(1);
    }
}

/*
 * Unpack MAKE_SQLSTATE code. Note that this returns a pointer to a
 * static buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unpack_sql_state(mut sql_state: c_int) -> *mut c_char {
    static mut buf: [c_char; 12] = [0; 12];
    let buf_: *mut c_char = (&raw mut buf).cast::<c_char>();
    let mut i: c_int;

    i = 0;
    while i < 5 {
        /* PGUNSIXBIT() is an int, stored in a char */
        *buf_.offset(i as isize) = PGUNSIXBIT(sql_state) as c_char;
        sql_state >>= 6;
        i += 1;
    }

    *buf_.offset(i as isize) = 0;
    buf_
}

/*
 * Write error report to server's log
 */
unsafe fn send_message_to_server_log(edata: *mut ErrorData) {
    let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */
    let mut fallback_to_stderr: bool = false;

    initStringInfo(&raw mut buf);

    log_line_prefix(&raw mut buf, edata);
    appendStringInfo!(
        &raw mut buf,
        "%s:  ",
        err_gettext(error_severity((*edata).elevel))
    );

    if Log_error_verbosity >= PGERROR_VERBOSE as c_int {
        appendStringInfo!(&raw mut buf, "%s: ", unpack_sql_state((*edata).sqlerrcode));
    }

    if !(*edata).message.is_null() {
        append_with_tabs(&raw mut buf, (*edata).message);
    } else {
        append_with_tabs(&raw mut buf, err_gettext(c"missing error text".as_ptr()));
    }

    if (*edata).cursorpos > 0 {
        appendStringInfo_err_gettext!(&raw mut buf, " at character %d", (*edata).cursorpos);
    } else if (*edata).internalpos > 0 {
        appendStringInfo_err_gettext!(&raw mut buf, " at character %d", (*edata).internalpos);
    }

    appendStringInfoChar(&raw mut buf, b'\n' as c_char);

    if Log_error_verbosity >= PGERROR_DEFAULT as c_int {
        if !(*edata).detail_log.is_null() {
            log_line_prefix(&raw mut buf, edata);
            appendStringInfoString(&raw mut buf, err_gettext(c"DETAIL:  ".as_ptr()));
            append_with_tabs(&raw mut buf, (*edata).detail_log);
            appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        } else if !(*edata).detail.is_null() {
            log_line_prefix(&raw mut buf, edata);
            appendStringInfoString(&raw mut buf, err_gettext(c"DETAIL:  ".as_ptr()));
            append_with_tabs(&raw mut buf, (*edata).detail);
            appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        }
        if !(*edata).hint.is_null() {
            log_line_prefix(&raw mut buf, edata);
            appendStringInfoString(&raw mut buf, err_gettext(c"HINT:  ".as_ptr()));
            append_with_tabs(&raw mut buf, (*edata).hint);
            appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        }
        if !(*edata).internalquery.is_null() {
            log_line_prefix(&raw mut buf, edata);
            appendStringInfoString(&raw mut buf, err_gettext(c"QUERY:  ".as_ptr()));
            append_with_tabs(&raw mut buf, (*edata).internalquery);
            appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        }
        if !(*edata).context.is_null() && !(*edata).hide_ctx {
            log_line_prefix(&raw mut buf, edata);
            appendStringInfoString(&raw mut buf, err_gettext(c"CONTEXT:  ".as_ptr()));
            append_with_tabs(&raw mut buf, (*edata).context);
            appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        }
        if Log_error_verbosity >= PGERROR_VERBOSE as c_int {
            /* assume no newlines in funcname or filename... */
            if !(*edata).funcname.is_null() && !(*edata).filename.is_null() {
                log_line_prefix(&raw mut buf, edata);
                appendStringInfo_err_gettext!(
                    &raw mut buf,
                    "LOCATION:  %s, %s:%d\n",
                    (*edata).funcname,
                    (*edata).filename,
                    (*edata).lineno
                );
            } else if !(*edata).filename.is_null() {
                log_line_prefix(&raw mut buf, edata);
                appendStringInfo_err_gettext!(
                    &raw mut buf,
                    "LOCATION:  %s:%d\n",
                    (*edata).filename,
                    (*edata).lineno
                );
            }
        }
        if !(*edata).backtrace.is_null() {
            log_line_prefix(&raw mut buf, edata);
            appendStringInfoString(&raw mut buf, err_gettext(c"BACKTRACE:  ".as_ptr()));
            append_with_tabs(&raw mut buf, (*edata).backtrace);
            appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        }
    }

    /*
     * If the user wants the query that generated this error logged, do it.
     */
    if check_log_of_query(edata) {
        log_line_prefix(&raw mut buf, edata);
        appendStringInfoString(&raw mut buf, err_gettext(c"STATEMENT:  ".as_ptr()));
        append_with_tabs(&raw mut buf, debug_query_string);
        appendStringInfoChar(&raw mut buf, b'\n' as c_char);
    }

    /* Write to syslog, if enabled */
    #[cfg(HAVE_SYSLOG)]
    if (Log_destination & LOG_DESTINATION_SYSLOG) != 0 {
        let syslog_level: c_int;

        match (*edata).elevel {
            DEBUG5 | DEBUG4 | DEBUG3 | DEBUG2 | DEBUG1 => {
                syslog_level = LOG_DEBUG;
            }
            LOG | LOG_SERVER_ONLY | INFO => {
                syslog_level = LOG_INFO;
            }
            NOTICE | WARNING | WARNING_CLIENT_ONLY => {
                syslog_level = LOG_NOTICE;
            }
            ERROR => {
                syslog_level = LOG_WARNING;
            }
            FATAL | FATAL_CLIENT_ONLY => {
                syslog_level = LOG_ERR;
            }
            /* PANIC and default */
            _ => {
                syslog_level = LOG_CRIT;
            }
        }

        write_syslog(syslog_level, buf.data);
    }

    /* Write to eventlog, if enabled */
    #[cfg(windows)]
    if (Log_destination & LOG_DESTINATION_EVENTLOG) != 0 {
        write_eventlog((*edata).elevel, buf.data, buf.len);
    }

    /* Write to csvlog, if enabled */
    if (Log_destination & LOG_DESTINATION_CSVLOG) != 0 {
        /*
         * Send CSV data if it's safe to do so (syslogger doesn't need the
         * pipe).  If this is not possible, fallback to an entry written to
         * stderr.
         */
        if redirection_done || syslogger_setup_done {
            write_csvlog(edata);
        } else {
            fallback_to_stderr = true;
        }
    }

    /* Write to JSON log, if enabled */
    if (Log_destination & LOG_DESTINATION_JSONLOG) != 0 {
        /*
         * Send JSON data if it's safe to do so (syslogger doesn't need the
         * pipe).  If this is not possible, fallback to an entry written to
         * stderr.
         */
        if redirection_done || syslogger_setup_done {
            write_jsonlog(edata);
        } else {
            fallback_to_stderr = true;
        }
    }

    /*
     * Write to stderr, if enabled or if required because of a previous
     * limitation.
     */
    if (Log_destination & LOG_DESTINATION_STDERR) != 0
        || whereToSendOutput == DestDebug
        || fallback_to_stderr
    {
        /*
         * Use the chunking protocol if we know the syslogger should be
         * catching stderr output, and we are not ourselves the syslogger.
         * Otherwise, just do a vanilla write to stderr.
         */
        if redirection_done && MyBackendType != B_LOGGER {
            write_pipe_chunks(buf.data, buf.len, LOG_DESTINATION_STDERR);
        }
        /*
         * #ifdef WIN32: in a win32 service environment, there is no usable
         * stderr. Capture anything going there and write it to the eventlog
         * instead.
         *
         * If stderr redirection is active, it was OK to write to stderr above
         * because that's really a pipe to the syslogger process.
         */
        else if is_win32_service() {
            #[cfg(windows)]
            write_eventlog((*edata).elevel, buf.data, buf.len);
        } else {
            write_console(buf.data, buf.len);
        }
    }

    /* If in the syslogger process, try to write messages direct to file */
    if syslogger_setup_done {
        write_syslogger_file(buf.data, buf.len, LOG_DESTINATION_STDERR);
    }

    /* No more need of the message formatted for stderr */
    pfree(buf.data.cast::<c_void>());
}

/// The `else if (pgwin32_is_service())` arm of send_message_to_server_log(),
/// which only a WIN32 build has: false elsewhere, where the C has no such
/// arm and goes on to write_console().
#[inline(always)]
unsafe fn is_win32_service() -> bool {
    #[cfg(windows)]
    {
        pgwin32_is_service() != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/*
 * Send data to the syslogger using the chunked protocol
 *
 * Note: when there are multiple backends writing into the syslogger pipe,
 * it's critical that each write go into the pipe indivisibly, and not
 * get interleaved with data from other processes.  Fortunately, the POSIX
 * spec requires that writes to pipes be atomic so long as they are not
 * more than PIPE_BUF bytes long.  So we divide long messages into chunks
 * that are no more than that length, and send one chunk per write() call.
 * The collector process knows how to reassemble the chunks.
 *
 * Because of the atomic write requirement, there are only two possible
 * results from write() here: -1 for failure, or the requested number of
 * bytes.  There is not really anything we can do about a failure; retry would
 * probably be an infinite loop, and we can't even report the error usefully.
 * (There is noplace else we could send it!)  So we might as well just ignore
 * the result from write().  However, on some platforms you get a compiler
 * warning from ignoring write()'s result, so do a little dance with casting
 * rc to void to shut up the compiler.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn write_pipe_chunks(mut data: *mut c_char, mut len: c_int, dest: c_int) {
    /*
     * PipeProtoChunk p, uninitialized in the C: only the header fields set
     * below and the payload copied in are written to the pipe.  p.proto is
     * the union's member at offset 0.
     */
    let mut p: core::mem::MaybeUninit<PipeProtoChunk> = core::mem::MaybeUninit::uninit();
    let proto: *mut PipeProtoHeader = p.as_mut_ptr().cast::<PipeProtoHeader>();
    let fd: c_int = fileno(stderr);
    let mut rc: isize;

    Assert!(len > 0);

    (*proto).nuls[1] = 0;
    (*proto).nuls[0] = (*proto).nuls[1];
    (*proto).pid = MyProcPid;
    (*proto).flags = 0;
    if dest == LOG_DESTINATION_STDERR {
        (*proto).flags |= PIPE_PROTO_DEST_STDERR as uint8;
    } else if dest == LOG_DESTINATION_CSVLOG {
        (*proto).flags |= PIPE_PROTO_DEST_CSVLOG as uint8;
    } else if dest == LOG_DESTINATION_JSONLOG {
        (*proto).flags |= PIPE_PROTO_DEST_JSONLOG as uint8;
    }

    /* write all but the last chunk */
    while len > PIPE_MAX_PAYLOAD {
        /* no need to set PIPE_PROTO_IS_LAST yet */
        (*proto).len = PIPE_MAX_PAYLOAD as uint16;
        memcpy(
            (*proto).data.as_mut_ptr().cast::<c_void>(),
            data.cast::<c_void>(),
            PIPE_MAX_PAYLOAD as usize,
        );
        rc = write(
            fd,
            p.as_ptr().cast::<c_void>(),
            PIPE_HEADER_SIZE + PIPE_MAX_PAYLOAD as usize,
        ) as isize;
        let _ = rc;
        data = data.offset(PIPE_MAX_PAYLOAD as isize);
        len -= PIPE_MAX_PAYLOAD;
    }

    /* write the last chunk */
    (*proto).flags |= PIPE_PROTO_IS_LAST as uint8;
    (*proto).len = len as uint16;
    memcpy(
        (*proto).data.as_mut_ptr().cast::<c_void>(),
        data.cast::<c_void>(),
        len as usize,
    );
    rc = write(
        fd,
        p.as_ptr().cast::<c_void>(),
        PIPE_HEADER_SIZE + len as usize,
    ) as isize;
    let _ = rc;
}

/*
 * Append a text string to the error report being built for the client.
 *
 * This is ordinarily identical to pq_sendstring(), but if we are in
 * error recursion trouble we skip encoding conversion, because of the
 * possibility that the problem is a failure in the encoding conversion
 * subsystem itself.  Code elsewhere should ensure that the passed-in
 * strings will be plain 7-bit ASCII, and thus not in need of conversion,
 * in such cases.  (In particular, we disable localization of error messages
 * to help ensure that's true.)
 */
unsafe fn err_sendstring(buf: StringInfo, str: *const c_char) {
    if in_error_recursion_trouble() {
        pq_send_ascii_string(buf, str);
    } else {
        pq_sendstring(buf, str);
    }
}

/*
 * Write error report to client
 */
unsafe fn send_message_to_frontend(edata: *mut ErrorData) {
    let mut msgbuf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */

    /*
     * We no longer support pre-3.0 FE/BE protocol, except here.  If a client
     * tries to connect using an older protocol version, it's nice to send the
     * "protocol version not supported" error in a format the client
     * understands.  If protocol hasn't been set yet, early in backend
     * startup, assume modern protocol.
     */
    if PG_PROTOCOL_MAJOR(FrontendProtocol) >= 3 || FrontendProtocol == 0 {
        /* New style with separate fields */
        let sev: *const c_char;
        let mut tbuf: [c_char; 12] = [0; 12]; /* uninitialized in the C */

        /* 'N' (Notice) is for nonfatal conditions, 'E' is for errors */
        if (*edata).elevel < ERROR {
            pq_beginmessage(&raw mut msgbuf, PqMsg_NoticeResponse as c_char);
        } else {
            pq_beginmessage(&raw mut msgbuf, PqMsg_ErrorResponse as c_char);
        }

        sev = error_severity((*edata).elevel);
        pq_sendbyte(&raw mut msgbuf, PG_DIAG_SEVERITY);
        err_sendstring(&raw mut msgbuf, err_gettext(sev));
        pq_sendbyte(&raw mut msgbuf, PG_DIAG_SEVERITY_NONLOCALIZED);
        err_sendstring(&raw mut msgbuf, sev);

        pq_sendbyte(&raw mut msgbuf, PG_DIAG_SQLSTATE);
        err_sendstring(&raw mut msgbuf, unpack_sql_state((*edata).sqlerrcode));

        /* M field is required per protocol, so always send something */
        pq_sendbyte(&raw mut msgbuf, PG_DIAG_MESSAGE_PRIMARY);
        if !(*edata).message.is_null() {
            err_sendstring(&raw mut msgbuf, (*edata).message);
        } else {
            err_sendstring(&raw mut msgbuf, err_gettext(c"missing error text".as_ptr()));
        }

        if !(*edata).detail.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_MESSAGE_DETAIL);
            err_sendstring(&raw mut msgbuf, (*edata).detail);
        }

        /* detail_log is intentionally not used here */

        if !(*edata).hint.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_MESSAGE_HINT);
            err_sendstring(&raw mut msgbuf, (*edata).hint);
        }

        if !(*edata).context.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_CONTEXT);
            err_sendstring(&raw mut msgbuf, (*edata).context);
        }

        if !(*edata).schema_name.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_SCHEMA_NAME);
            err_sendstring(&raw mut msgbuf, (*edata).schema_name);
        }

        if !(*edata).table_name.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_TABLE_NAME);
            err_sendstring(&raw mut msgbuf, (*edata).table_name);
        }

        if !(*edata).column_name.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_COLUMN_NAME);
            err_sendstring(&raw mut msgbuf, (*edata).column_name);
        }

        if !(*edata).datatype_name.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_DATATYPE_NAME);
            err_sendstring(&raw mut msgbuf, (*edata).datatype_name);
        }

        if !(*edata).constraint_name.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_CONSTRAINT_NAME);
            err_sendstring(&raw mut msgbuf, (*edata).constraint_name);
        }

        if (*edata).cursorpos > 0 {
            snprintf!(
                tbuf.as_mut_ptr(),
                size_of::<[c_char; 12]>(),
                "%d",
                (*edata).cursorpos
            );
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_STATEMENT_POSITION);
            err_sendstring(&raw mut msgbuf, tbuf.as_ptr());
        }

        if (*edata).internalpos > 0 {
            snprintf!(
                tbuf.as_mut_ptr(),
                size_of::<[c_char; 12]>(),
                "%d",
                (*edata).internalpos
            );
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_INTERNAL_POSITION);
            err_sendstring(&raw mut msgbuf, tbuf.as_ptr());
        }

        if !(*edata).internalquery.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_INTERNAL_QUERY);
            err_sendstring(&raw mut msgbuf, (*edata).internalquery);
        }

        if !(*edata).filename.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_SOURCE_FILE);
            err_sendstring(&raw mut msgbuf, (*edata).filename);
        }

        if (*edata).lineno > 0 {
            snprintf!(
                tbuf.as_mut_ptr(),
                size_of::<[c_char; 12]>(),
                "%d",
                (*edata).lineno
            );
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_SOURCE_LINE);
            err_sendstring(&raw mut msgbuf, tbuf.as_ptr());
        }

        if !(*edata).funcname.is_null() {
            pq_sendbyte(&raw mut msgbuf, PG_DIAG_SOURCE_FUNCTION);
            err_sendstring(&raw mut msgbuf, (*edata).funcname);
        }

        pq_sendbyte(&raw mut msgbuf, b'\0'); /* terminator */

        pq_endmessage(&raw mut msgbuf);
    } else {
        /* Old style --- gin up a backwards-compatible message */
        let mut buf: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */

        initStringInfo(&raw mut buf);

        appendStringInfo!(
            &raw mut buf,
            "%s:  ",
            err_gettext(error_severity((*edata).elevel))
        );

        if !(*edata).message.is_null() {
            appendStringInfoString(&raw mut buf, (*edata).message);
        } else {
            appendStringInfoString(&raw mut buf, err_gettext(c"missing error text".as_ptr()));
        }

        appendStringInfoChar(&raw mut buf, b'\n' as c_char);

        /* 'N' (Notice) is for nonfatal conditions, 'E' is for errors */
        /* buf.len + 1, an int, converted to pq_putmessage_v2()'s size_t */
        pq_putmessage_v2(
            if (*edata).elevel < ERROR {
                b'N' as c_char
            } else {
                b'E' as c_char
            },
            buf.data,
            (buf.len + 1) as usize,
        );

        pfree(buf.data.cast::<c_void>());
    }

    /*
     * This flush is normally not necessary, since postgres.c will flush out
     * waiting data when control returns to the main loop. But it seems best
     * to leave it here, so that the client has some clue what happened if the
     * backend dies before getting back to the main loop ... error/notice
     * messages should not be a performance-critical path anyway, so an extra
     * flush won't hurt much ...
     */
    pq_flush();
}

/*
 * Support routines for formatting error messages.
 */

/*
 * error_severity --- get string representing elevel
 *
 * The string is not localized here, but we mark the strings for translation
 * so that callers can invoke _() on the result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn error_severity(elevel: c_int) -> *const c_char {
    let prefix: *const c_char;

    match elevel {
        DEBUG1 | DEBUG2 | DEBUG3 | DEBUG4 | DEBUG5 => {
            prefix = c"DEBUG".as_ptr(); /* gettext_noop("DEBUG") */
        }
        LOG | LOG_SERVER_ONLY => {
            prefix = c"LOG".as_ptr(); /* gettext_noop("LOG") */
        }
        INFO => {
            prefix = c"INFO".as_ptr(); /* gettext_noop("INFO") */
        }
        NOTICE => {
            prefix = c"NOTICE".as_ptr(); /* gettext_noop("NOTICE") */
        }
        WARNING | WARNING_CLIENT_ONLY => {
            prefix = c"WARNING".as_ptr(); /* gettext_noop("WARNING") */
        }
        ERROR => {
            prefix = c"ERROR".as_ptr(); /* gettext_noop("ERROR") */
        }
        FATAL | FATAL_CLIENT_ONLY => {
            prefix = c"FATAL".as_ptr(); /* gettext_noop("FATAL") */
        }
        PANIC => {
            prefix = c"PANIC".as_ptr(); /* gettext_noop("PANIC") */
        }
        _ => {
            prefix = c"???".as_ptr();
        }
    }

    prefix
}

/*
 *	append_with_tabs
 *
 *	Append the string to the StringInfo buffer, inserting a tab after any
 *	newline.
 */
unsafe fn append_with_tabs(buf: StringInfo, mut str: *const c_char) {
    let mut ch: c_char;

    loop {
        ch = *str;
        str = str.add(1);
        if ch == 0 {
            break;
        }
        appendStringInfoCharMacro(buf, ch);
        if ch == b'\n' as c_char {
            appendStringInfoCharMacro(buf, b'\t' as c_char);
        }
    }
}

/*
 * Write errors to stderr (or by equal means when stderr is
 * not available). Used before ereport/elog can be used
 * safely (memory context, GUC load etc)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn write_stderr(fmt: *const c_char, ap: ...) {
    let mut ap: ManuallyDrop<VaList> = ManuallyDrop::new(ap);

    /* va_start(ap, fmt); vwrite_stderr(fmt, ap): a clone of the unread list */
    vwrite_stderr(fmt, (*ap).clone());
    /* va_end(ap); */
    ManuallyDrop::drop(&mut ap);
}

/*
 * Write errors to stderr (or by equal means when stderr is
 * not available) - va_list version
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vwrite_stderr(mut fmt: *const c_char, ap: VaList<'_>) {
    #[cfg(windows)]
    let mut errbuf: [c_char; 2048] = [0; 2048]; /* Arbitrary size? (uninitialized in the C) */

    fmt = err_gettext(fmt);
    #[cfg(not(windows))]
    {
        /* On Unix, we just fprintf to stderr */
        /* vfprintf(stderr, fmt, ap): port.h's #define makes it pg_vfprintf */
        pg_vfprintf(stderr, fmt, ap);
        fflush(stderr);
    }
    #[cfg(windows)]
    {
        pg_vsnprintf(errbuf.as_mut_ptr(), size_of::<[c_char; 2048]>(), fmt, ap);

        /*
         * On Win32, we print to stderr if running on a console, or write to
         * eventlog if running as a service
         */
        if pgwin32_is_service() != 0 {
            /* Running as a service */
            write_eventlog(ERROR, errbuf.as_ptr(), strlen(errbuf.as_ptr()) as c_int);
        } else {
            /* Not running as service, write to stderr */
            write_console(errbuf.as_ptr(), strlen(errbuf.as_ptr()) as c_int);
            fflush(stderr);
        }
    }
}

/*
 * Each exported variable against its declaration in the headers, which
 * reach Rust as the bindings' extern statics: the two addresses must have
 * the same type.  log_min_messages[] is guc.c's, not this file's.
 */
const _: () = {
    #[allow(dead_code)]
    unsafe fn check() {
        let _: [*mut *mut ErrorContextCallback; 2] = [
            &raw mut pg_sys::error_context_stack,
            &raw mut error_context_stack,
        ];
        let _: [*mut *mut sigjmp_buf; 2] = [
            &raw mut pg_sys::PG_exception_stack,
            &raw mut PG_exception_stack,
        ];
        let _: [*mut emit_log_hook_type; 2] =
            [&raw mut pg_sys::emit_log_hook, &raw mut emit_log_hook];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::Log_error_verbosity,
            &raw mut Log_error_verbosity,
        ];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::Log_line_prefix, &raw mut Log_line_prefix];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::Log_destination, &raw mut Log_destination];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::Log_destination_string,
            &raw mut Log_destination_string,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::syslog_sequence_numbers,
            &raw mut syslog_sequence_numbers,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::syslog_split_messages,
            &raw mut syslog_split_messages,
        ];
    }
};
