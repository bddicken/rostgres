/*-------------------------------------------------------------------------
 *
 * postgres.rs
 *	  POSTGRES C Backend Interface
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/tcop/postgres.rs
 *
 * NOTES
 *	  this is the "main" module of the postgres backend and
 *	  hence the main module of the "traffic cop".
 *
 * Ported from postgres.c.
 *
 * The probes of pg_trace.h (TRACE_POSTGRESQL_QUERY_START() and the rest),
 * like every probe in a build without dtrace, expand to "do {} while (0)"
 * and evaluate none of their arguments; they are kept below as comments,
 * in place.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case, non_upper_case_globals)]

use core::ffi::{c_char, c_int, c_long, c_uint, c_void};
use core::mem::{MaybeUninit, zeroed};
use core::ptr::{null, null_mut, read_volatile, write_volatile};

use pg_sys::libc::{
    atoi, errno, fflush, memcpy, ru_inblock, ru_majflt, ru_maxrss, ru_minflt, ru_msgrcv, ru_msgsnd,
    ru_nivcsw, ru_nsignals, ru_nswap, ru_nvcsw, ru_oublock, sigaddset, stdin, stdout, strcmp,
};
use pg_sys::*;

pg_check_decl!(ProcessClientReadInterrupt(_));
pg_check_decl!(ProcessClientWriteInterrupt(_));
pg_check_decl!(pg_parse_query(_));
pg_check_decl!(pg_analyze_and_rewrite_fixedparams(_, _, _, _, _));
pg_check_decl!(pg_analyze_and_rewrite_varparams(_, _, _, _, _));
pg_check_decl!(pg_analyze_and_rewrite_withcb(_, _, _, _, _));
pg_check_decl!(pg_rewrite_query(_));
pg_check_decl!(pg_plan_query(_, _, _, _, _));
pg_check_decl!(pg_plan_queries(_, _, _, _));
pg_check_decl!(check_log_duration(_, _));
pg_check_decl!(quickdie(_, _));
pg_check_decl!(die(_, _));
pg_check_decl!(StatementCancelHandler(_, _));
pg_check_decl!(FloatExceptionHandler(_, _));
pg_check_decl!(HandleRecoveryConflictInterrupt());
pg_check_decl!(ProcessInterrupts());
pg_check_decl!(check_client_connection_check_interval(_, _, _));
pg_check_decl!(check_stage_log_stats(_, _, _));
pg_check_decl!(check_log_stats(_, _, _));
pg_check_decl!(assign_transaction_timeout(_, _));
pg_check_decl!(check_restrict_nonsystem_relation_kind(_, _, _));
pg_check_decl!(assign_restrict_nonsystem_relation_kind(_, _));
pg_check_decl!(set_debug_options(_, _, _));
pg_check_decl!(set_plan_disabling_options(_, _, _));
pg_check_decl!(get_stats_option_name(_));
pg_check_decl!(process_postgres_switches(_, _, _, _));
pg_check_decl!(PostgresSingleUserMain(_, _, _));
pg_check_decl!(PostgresMain(_, _));
pg_check_decl!(ResetUsage());
pg_check_decl!(ShowUsage(_));

/* ----------------
 *		global variables
 * ----------------
 */
#[unsafe(no_mangle)]
pub static mut debug_query_string: *const c_char = null(); /* client-supplied query string */

/* Note: whereToSendOutput is initialized for the bootstrap/standalone case */
#[unsafe(no_mangle)]
pub static mut whereToSendOutput: CommandDest = DestDebug;

/* flag for logging end of session */
#[unsafe(no_mangle)]
pub static mut Log_disconnections: bool = false;

#[unsafe(no_mangle)]
pub static mut log_statement: c_int = LOGSTMT_NONE as c_int;

/* wait N seconds to allow attach from a debugger */
#[unsafe(no_mangle)]
pub static mut PostAuthDelay: c_int = 0;

/* Time between checks that the client is still connected. */
#[unsafe(no_mangle)]
pub static mut client_connection_check_interval: c_int = 0;

/* flags for non-system relation kinds to restrict use */
#[unsafe(no_mangle)]
pub static mut restrict_nonsystem_relation_kind: c_int = 0; /* no initializer in the C */

/* Each exported variable has the type its header declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *const c_char; 2] = [
            &raw mut pg_sys::debug_query_string,
            &raw mut debug_query_string,
        ];
        let _: [*mut CommandDest; 2] = [
            &raw mut pg_sys::whereToSendOutput,
            &raw mut whereToSendOutput,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::Log_disconnections,
            &raw mut Log_disconnections,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::log_statement, &raw mut log_statement];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::PostAuthDelay, &raw mut PostAuthDelay];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::client_connection_check_interval,
            &raw mut client_connection_check_interval,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::restrict_nonsystem_relation_kind,
            &raw mut restrict_nonsystem_relation_kind,
        ];
    }
};

/*
 * Include signal sender PID/UID in the server log when available
 * (SA_SIGINFO). The caller must supply the already-captured pid and uid
 * values.
 *
 * #define ERRDETAIL_SIGNAL_SENDER(pid, uid) \
 *	((pid) == 0 ? 0 : \
 *	 errdetail_log("Signal sent by PID %d, UID %d.", (int) (pid), (int) (uid)))
 *
 * Its only callers (ProcessInterrupts) pass two ints.
 */
#[inline(always)]
unsafe fn ERRDETAIL_SIGNAL_SENDER(pid: c_int, uid: c_int) -> c_int {
    if pid == 0 {
        0
    } else {
        errdetail_log!("Signal sent by PID %d, UID %d.", pid as c_int, uid as c_int)
    }
}

/* ----------------
 *		private typedefs etc
 * ----------------
 */

/* type of argument for bind_param_error_callback */
#[repr(C)]
struct BindParamCbData {
    portalName: *const c_char,
    paramno: c_int,          /* zero-based param number, or -1 initially */
    paramval: *const c_char, /* textual input string, if available */
}

/* sizeof and offsetof as the C compiler gives them (64-bit targets) */
const _: () = assert!(size_of::<BindParamCbData>() == 24);
const _: () = assert!(align_of::<BindParamCbData>() == 8);
const _: () = assert!(core::mem::offset_of!(BindParamCbData, portalName) == 0);
const _: () = assert!(core::mem::offset_of!(BindParamCbData, paramno) == 8);
const _: () = assert!(core::mem::offset_of!(BindParamCbData, paramval) == 16);

/* ----------------
 *		private variables
 * ----------------
 */

/*
 * Flag to keep track of whether we have started a transaction.
 * For extended query protocol this has to be remembered across messages.
 */
static mut xact_started: bool = false;

/*
 * Flag to indicate that we are doing the outer loop's read-from-client,
 * as opposed to any random read from client that might happen within
 * commands like COPY FROM STDIN.
 */
static mut DoingCommandRead: bool = false;

/*
 * Flags to implement skip-till-Sync-after-error behavior for messages of
 * the extended query protocol.
 */
static mut doing_extended_query_message: bool = false;
static mut ignore_till_sync: bool = false;

/*
 * If an unnamed prepared statement exists, it's stored here.
 * We keep it separate from the hashtable kept by commands/prepare.c
 * in order to reduce overhead for short-lived queries.
 */
static mut unnamed_stmt_psrc: *mut CachedPlanSource = null_mut();

/* assorted command-line switches */
static mut userDoption: *const c_char = null(); /* -D switch */
static mut EchoQuery: bool = false; /* -E switch */
static mut UseSemiNewlineNewline: bool = false; /* -j switch */

/* reused buffer to pass to SendRowDescriptionMessage() */
static mut row_description_context: MemoryContext = null_mut();
static mut row_description_buf: StringInfoData = StringInfoData {
    data: null_mut(),
    len: 0,
    maxlen: 0,
    cursor: 0,
};

/* ----------------------------------------------------------------
 *		decls for routines only used in this file
 * ----------------------------------------------------------------
 */
/* (the C's prototypes of the static functions; Rust needs none) */

/* ----------------------------------------------------------------
 *		infrastructure for valgrind debugging
 * ----------------------------------------------------------------
 */
/*
 * USE_VALGRIND is a developer-only symbol of pg_config_manual.h (commented
 * out there).  Valgrind's client requests (VALGRIND_COUNT_ERRORS,
 * VALGRIND_PRINTF) are magic instruction sequences with no twin yet (see
 * utils/memdebug.rs in pg_sys), so a build with `--cfg USE_VALGRIND` fails
 * to compile here instead of silently losing them.
 */
/* This variable should be set at the top of the main loop. */
#[cfg(USE_VALGRIND)]
static mut old_valgrind_error_count: c_uint = 0;

/*
 * If Valgrind detected any errors since old_valgrind_error_count was updated,
 * report the current query as the cause.  This should be called at the end
 * of message processing.
 */
#[cfg(USE_VALGRIND)]
unsafe fn valgrind_report_error_query(query: *const c_char) {
    let valgrind_error_count: c_uint = VALGRIND_COUNT_ERRORS();

    if unlikely(valgrind_error_count != old_valgrind_error_count) && !query.is_null() {
        VALGRIND_PRINTF!(
            "Valgrind detected %u error(s) during execution of \"%s\"\n",
            valgrind_error_count.wrapping_sub(old_valgrind_error_count),
            query
        );
    }
}

/* !USE_VALGRIND */
/* #define valgrind_report_error_query(query) ((void) 0) */
#[cfg(not(USE_VALGRIND))]
#[inline(always)]
fn valgrind_report_error_query(_query: *const c_char) {}
/* USE_VALGRIND */

/* ----------------------------------------------------------------
 *		routines to obtain user input
 * ----------------------------------------------------------------
 */

/* ----------------
 *	InteractiveBackend() is called for user interactive connections
 *
 *	the string entered by the user is placed in its parameter inBuf,
 *	and we act like a Q message was received.
 *
 *	EOF is returned if end-of-file input is seen; time to shut down.
 * ----------------
 */

/* inlined into PostgresMain in the C object; kept so for its stack use */
#[inline(always)]
unsafe fn InteractiveBackend(inBuf: StringInfo) -> c_int {
    let mut c: c_int; /* character read from getc() */

    /*
     * display a prompt and obtain input from the user
     */
    printf!("backend> ");
    fflush(stdout);

    resetStringInfo(inBuf);

    /*
     * Read characters until EOF or the appropriate delimiter is seen.
     */
    loop {
        c = interactive_getc();
        if c == EOF {
            break;
        }

        if c == b'\n' as c_int {
            if UseSemiNewlineNewline {
                /*
                 * In -j mode, semicolon followed by two newlines ends the
                 * command; otherwise treat newline as regular character.
                 */
                /* len > 1 bounds the two subtractions */
                if (*inBuf).len > 1
                    && *(*inBuf).data.offset(((*inBuf).len - 1) as isize) == b'\n' as c_char
                    && *(*inBuf).data.offset(((*inBuf).len - 2) as isize) == b';' as c_char
                {
                    /* might as well drop the second newline */
                    break;
                }
            } else {
                /*
                 * In plain mode, newline ends the command unless preceded by
                 * backslash.
                 */
                /* len > 0 bounds the two subtractions */
                if (*inBuf).len > 0
                    && *(*inBuf).data.offset(((*inBuf).len - 1) as isize) == b'\\' as c_char
                {
                    /* discard backslash from inBuf */
                    (*inBuf).len -= 1;
                    *(*inBuf).data.offset((*inBuf).len as isize) = b'\0' as c_char;
                    /* discard newline too */
                    continue;
                } else {
                    /* keep the newline character, but end the command */
                    appendStringInfoChar(inBuf, b'\n' as c_char);
                    break;
                }
            }
        }

        /* Not newline, or newline treated as regular character */
        appendStringInfoChar(inBuf, c as c_char);
    }

    /* No input before EOF signal means time to quit. */
    if c == EOF && (*inBuf).len == 0 {
        return EOF;
    }

    /*
     * otherwise we have a user query so process it.
     */

    /* Add '\0' to make it look the same as message case. */
    appendStringInfoChar(inBuf, b'\0' as c_char);

    /*
     * if the query echo flag was given, print the query..
     */
    if EchoQuery {
        printf!("statement: %s\n", (*inBuf).data);
    }
    fflush(stdout);

    return PqMsg_Query as c_int;
}

/*
 * interactive_getc -- collect one character from stdin
 *
 * Even though we are not reading from a "client" process, we still want to
 * respond to signals, particularly SIGTERM/SIGQUIT.
 */
/* inlined into PostgresMain in the C object; kept so for its stack use */
#[inline(always)]
unsafe fn interactive_getc() -> c_int {
    let c: c_int;

    /*
     * This will not process catchup interrupts or notifications while
     * reading. But those can't really be relevant for a standalone backend
     * anyway. To properly handle SIGTERM there's a hack in die() that
     * directly processes interrupts at this stage...
     */
    CHECK_FOR_INTERRUPTS();

    c = getc(stdin);

    ProcessClientReadInterrupt(false);

    return c;
}

/* ----------------
 *	SocketBackend()		Is called for frontend-backend connections
 *
 *	Returns the message type code, and loads message body data into inBuf.
 *
 *	EOF is returned if the connection is lost.
 * ----------------
 */
/* inlined into PostgresMain in the C object; kept so for its stack use */
#[inline(always)]
unsafe fn SocketBackend(inBuf: StringInfo) -> c_int {
    pg_func!(SocketBackend);
    let qtype: c_int;
    let maxmsglen: c_int;

    /*
     * Get message type code from the frontend.
     */
    HOLD_CANCEL_INTERRUPTS();
    pq_startmsgread();
    qtype = pq_getbyte();

    if qtype == EOF
    /* frontend disconnected */
    {
        if IsTransactionState() {
            ereport!(
                COMMERROR as c_int,
                errcode(ERRCODE_CONNECTION_FAILURE),
                errmsg!("unexpected EOF on client connection with an open transaction")
            );
        } else {
            /*
             * Can't send DEBUG log messages to client at this point. Since
             * we're disconnecting right away, we don't need to restore
             * whereToSendOutput.
             */
            whereToSendOutput = DestNone;
            ereport!(
                DEBUG1 as c_int,
                errcode(ERRCODE_CONNECTION_DOES_NOT_EXIST),
                errmsg_internal!("unexpected EOF on client connection")
            );
        }
        return qtype;
    }

    /*
     * Validate message type code before trying to read body; if we have lost
     * sync, better to say "command unknown" than to run out of memory because
     * we used garbage as a length word.  We can also select a type-dependent
     * limit on what a sane length word could be.  (The limit could be chosen
     * more granularly, but it's not clear it's worth fussing over.)
     *
     * This also gives us a place to set the doing_extended_query_message flag
     * as soon as possible.
     */
    match qtype {
        q if q == PqMsg_Query as c_int => {
            maxmsglen = PQ_LARGE_MESSAGE_LIMIT as c_int;
            doing_extended_query_message = false;
        }

        q if q == PqMsg_FunctionCall as c_int => {
            maxmsglen = PQ_LARGE_MESSAGE_LIMIT as c_int;
            doing_extended_query_message = false;
        }

        q if q == PqMsg_Terminate as c_int => {
            maxmsglen = PQ_SMALL_MESSAGE_LIMIT;
            doing_extended_query_message = false;
            ignore_till_sync = false;
        }

        q if q == PqMsg_Bind as c_int || q == PqMsg_Parse as c_int => {
            maxmsglen = PQ_LARGE_MESSAGE_LIMIT as c_int;
            doing_extended_query_message = true;
        }

        q if q == PqMsg_Close as c_int
            || q == PqMsg_Describe as c_int
            || q == PqMsg_Execute as c_int
            || q == PqMsg_Flush as c_int =>
        {
            maxmsglen = PQ_SMALL_MESSAGE_LIMIT;
            doing_extended_query_message = true;
        }

        q if q == PqMsg_Sync as c_int => {
            maxmsglen = PQ_SMALL_MESSAGE_LIMIT;
            /* stop any active skip-till-Sync */
            ignore_till_sync = false;
            /* mark not-extended, so that a new error doesn't begin skip */
            doing_extended_query_message = false;
        }

        q if q == PqMsg_CopyData as c_int => {
            maxmsglen = PQ_LARGE_MESSAGE_LIMIT as c_int;
            doing_extended_query_message = false;
        }

        q if q == PqMsg_CopyDone as c_int || q == PqMsg_CopyFail as c_int => {
            maxmsglen = PQ_SMALL_MESSAGE_LIMIT;
            doing_extended_query_message = false;
        }

        _ => {
            /*
             * Otherwise we got garbage from the frontend.  We treat this as
             * fatal because we have probably lost message boundary sync, and
             * there's no good way to recover.
             */
            ereport!(
                FATAL,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("invalid frontend message type %d", qtype)
            );
            /* maxmsglen = 0;	keep compiler quiet */
        }
    }

    /*
     * In protocol version 3, all frontend messages have a length word next
     * after the type code; we can read the message contents independently of
     * the type.
     */
    if pq_getmessage(inBuf, maxmsglen) != 0 {
        return EOF; /* suitable message already logged */
    }
    RESUME_CANCEL_INTERRUPTS();

    return qtype;
}

/* ----------------
 *		ReadCommand reads a command from either the frontend or
 *		standard input, places it in inBuf, and returns the
 *		message type code (first byte of the message).
 *		EOF is returned if end of file.
 * ----------------
 */
/* inlined into PostgresMain in the C object; kept so for its stack use */
#[inline(always)]
unsafe fn ReadCommand(inBuf: StringInfo) -> c_int {
    let result: c_int;

    if whereToSendOutput == DestRemote {
        result = SocketBackend(inBuf);
    } else {
        result = InteractiveBackend(inBuf);
    }
    return result;
}

/*
 * ProcessClientReadInterrupt() - Process interrupts specific to client reads
 *
 * This is called just before and after low-level reads.
 * 'blocked' is true if no data was available to read and we plan to retry,
 * false if about to read or done reading.
 *
 * Must preserve errno!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessClientReadInterrupt(blocked: bool) {
    let save_errno: c_int = *errno();

    if DoingCommandRead {
        /* Check for general interrupts that arrived before/while reading */
        CHECK_FOR_INTERRUPTS();

        /* Process sinval catchup interrupts, if any */
        /* catchupInterruptPending is volatile sig_atomic_t */
        if read_volatile(&raw const catchupInterruptPending) != 0 {
            ProcessCatchupInterrupt();
        }

        /* Process notify interrupts, if any */
        /* notifyInterruptPending is volatile sig_atomic_t */
        if read_volatile(&raw const notifyInterruptPending) != 0 {
            ProcessNotifyInterrupt(true);
        }
    } else if read_volatile(&raw const ProcDiePending) != 0 {
        /*
         * We're dying.  If there is no data available to read, then it's safe
         * (and sane) to handle that now.  If we haven't tried to read yet,
         * make sure the process latch is set, so that if there is no data
         * then we'll come back here and die.  If we're done reading, also
         * make sure the process latch is set, as we might've undesirably
         * cleared it while reading.
         */
        if blocked {
            CHECK_FOR_INTERRUPTS();
        } else {
            SetLatch(MyLatch);
        }
    }

    *errno() = save_errno;
}

/*
 * ProcessClientWriteInterrupt() - Process interrupts specific to client writes
 *
 * This is called just before and after low-level writes.
 * 'blocked' is true if no data could be written and we plan to retry,
 * false if about to write or done writing.
 *
 * Must preserve errno!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessClientWriteInterrupt(blocked: bool) {
    let save_errno: c_int = *errno();

    /* ProcDiePending is volatile sig_atomic_t */
    if read_volatile(&raw const ProcDiePending) != 0 {
        /*
         * We're dying.  If it's not possible to write, then we should handle
         * that immediately, else a stuck client could indefinitely delay our
         * response to the signal.  If we haven't tried to write yet, make
         * sure the process latch is set, so that if the write would block
         * then we'll come back here and die.  If we're done writing, also
         * make sure the process latch is set, as we might've undesirably
         * cleared it while writing.
         */
        if blocked {
            /*
             * Don't mess with whereToSendOutput if ProcessInterrupts wouldn't
             * service ProcDiePending.
             */
            /* both counters are volatile uint32 */
            if read_volatile(&raw const InterruptHoldoffCount) == 0
                && read_volatile(&raw const CritSectionCount) == 0
            {
                /*
                 * We don't want to send the client the error message, as a)
                 * that would possibly block again, and b) it would likely
                 * lead to loss of protocol sync because we may have already
                 * sent a partial protocol message.
                 */
                if whereToSendOutput == DestRemote {
                    whereToSendOutput = DestNone;
                }

                CHECK_FOR_INTERRUPTS();
            }
        } else {
            SetLatch(MyLatch);
        }
    }

    *errno() = save_errno;
}

/*
 * Do raw parsing (only).
 *
 * A list of parsetrees (RawStmt nodes) is returned, since there might be
 * multiple commands in the given string.
 *
 * NOTE: for interactive queries, it is important to keep this routine
 * separate from the analysis & rewrite stages.  Analysis and rewriting
 * cannot be done in an aborted transaction, since they require access to
 * database tables.  So, we rely on the raw parser to determine whether
 * we've seen a COMMIT or ABORT command; when we are in abort state, other
 * commands are not processed any further than the raw parse stage.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_parse_query(query_string: *const c_char) -> *mut List {
    pg_func!(pg_parse_query);
    #[allow(unused_mut)]
    let mut raw_parsetree_list: *mut List;

    /* TRACE_POSTGRESQL_QUERY_PARSE_START(query_string); */

    if log_parser_stats {
        ResetUsage();
    }

    raw_parsetree_list = raw_parser(query_string, RAW_PARSE_DEFAULT);

    if log_parser_stats {
        ShowUsage(c"PARSER STATISTICS".as_ptr());
    }

    #[cfg(DEBUG_NODE_TESTS_ENABLED)]
    {
        /* Optional debugging check: pass raw parsetrees through copyObject() */
        if Debug_copy_parse_plan_trees {
            let new_list: *mut List = copyObject(raw_parsetree_list);

            /* This checks both copyObject() and the equal() routines... */
            if !equal(
                new_list as *const c_void,
                raw_parsetree_list as *const c_void,
            ) {
                elog!(
                    WARNING as c_int,
                    "copyObject() failed to produce an equal raw parse tree"
                );
            } else {
                raw_parsetree_list = new_list;
            }
        }

        /*
         * Optional debugging check: pass raw parsetrees through
         * outfuncs/readfuncs
         */
        if Debug_write_read_parse_plan_trees {
            let str: *mut c_char = nodeToStringWithLocations(raw_parsetree_list as *const c_void);
            let new_list: *mut List = stringToNodeWithLocations(str) as *mut List;

            pfree(str as *mut c_void);
            /* This checks both outfuncs/readfuncs and the equal() routines... */
            if !equal(
                new_list as *const c_void,
                raw_parsetree_list as *const c_void,
            ) {
                elog!(
                    WARNING as c_int,
                    "outfuncs/readfuncs failed to produce an equal raw parse tree"
                );
            } else {
                raw_parsetree_list = new_list;
            }
        }
    } /* DEBUG_NODE_TESTS_ENABLED */

    /* TRACE_POSTGRESQL_QUERY_PARSE_DONE(query_string); */

    if Debug_print_raw_parse {
        elog_node_display(
            LOG as c_int,
            c"raw parse tree".as_ptr(),
            raw_parsetree_list as *const c_void,
            Debug_pretty_print,
        );
    }

    return raw_parsetree_list;
}

/*
 * Given a raw parsetree (gram.y output), and optionally information about
 * types of parameter symbols ($n), perform parse analysis and rule rewriting.
 *
 * A list of Query nodes is returned, since either the analyzer or the
 * rewriter might expand one query to several.
 *
 * NOTE: for reasons mentioned above, this must be separate from raw parsing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_analyze_and_rewrite_fixedparams(
    parsetree: *mut RawStmt,
    query_string: *const c_char,
    paramTypes: *const Oid,
    numParams: c_int,
    queryEnv: *mut QueryEnvironment,
) -> *mut List {
    let query: *mut Query;
    let querytree_list: *mut List;

    /* TRACE_POSTGRESQL_QUERY_REWRITE_START(query_string); */

    /*
     * (1) Perform parse analysis.
     */
    if log_parser_stats {
        ResetUsage();
    }

    query = parse_analyze_fixedparams(parsetree, query_string, paramTypes, numParams, queryEnv);

    if log_parser_stats {
        ShowUsage(c"PARSE ANALYSIS STATISTICS".as_ptr());
    }

    /*
     * (2) Rewrite the queries, as necessary
     */
    querytree_list = pg_rewrite_query(query);

    /* TRACE_POSTGRESQL_QUERY_REWRITE_DONE(query_string); */

    return querytree_list;
}

/*
 * Do parse analysis and rewriting.  This is the same as
 * pg_analyze_and_rewrite_fixedparams except that it's okay to deduce
 * information about $n symbol datatypes from context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_analyze_and_rewrite_varparams(
    parsetree: *mut RawStmt,
    query_string: *const c_char,
    paramTypes: *mut *mut Oid,
    numParams: *mut c_int,
    queryEnv: *mut QueryEnvironment,
) -> *mut List {
    pg_func!(pg_analyze_and_rewrite_varparams);
    let query: *mut Query;
    let querytree_list: *mut List;

    /* TRACE_POSTGRESQL_QUERY_REWRITE_START(query_string); */

    /*
     * (1) Perform parse analysis.
     */
    if log_parser_stats {
        ResetUsage();
    }

    query = parse_analyze_varparams(parsetree, query_string, paramTypes, numParams, queryEnv);

    /*
     * Check all parameter types got determined.
     */
    let mut i: c_int = 0;
    while i < *numParams {
        let ptype: Oid = *(*paramTypes).offset(i as isize);

        if ptype == InvalidOid || ptype == UNKNOWNOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_INDETERMINATE_DATATYPE),
                errmsg!("could not determine data type of parameter $%d", i + 1)
            );
        }
        i += 1;
    }

    if log_parser_stats {
        ShowUsage(c"PARSE ANALYSIS STATISTICS".as_ptr());
    }

    /*
     * (2) Rewrite the queries, as necessary
     */
    querytree_list = pg_rewrite_query(query);

    /* TRACE_POSTGRESQL_QUERY_REWRITE_DONE(query_string); */

    return querytree_list;
}

/*
 * Do parse analysis and rewriting.  This is the same as
 * pg_analyze_and_rewrite_fixedparams except that, instead of a fixed list of
 * parameter datatypes, a parser callback is supplied that can do
 * external-parameter resolution and possibly other things.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_analyze_and_rewrite_withcb(
    parsetree: *mut RawStmt,
    query_string: *const c_char,
    parserSetup: ParserSetupHook,
    parserSetupArg: *mut c_void,
    queryEnv: *mut QueryEnvironment,
) -> *mut List {
    let query: *mut Query;
    let querytree_list: *mut List;

    /* TRACE_POSTGRESQL_QUERY_REWRITE_START(query_string); */

    /*
     * (1) Perform parse analysis.
     */
    if log_parser_stats {
        ResetUsage();
    }

    query = parse_analyze_withcb(
        parsetree,
        query_string,
        parserSetup,
        parserSetupArg,
        queryEnv,
    );

    if log_parser_stats {
        ShowUsage(c"PARSE ANALYSIS STATISTICS".as_ptr());
    }

    /*
     * (2) Rewrite the queries, as necessary
     */
    querytree_list = pg_rewrite_query(query);

    /* TRACE_POSTGRESQL_QUERY_REWRITE_DONE(query_string); */

    return querytree_list;
}

/*
 * Perform rewriting of a query produced by parse analysis.
 *
 * Note: query must just have come from the parser, because we do not do
 * AcquireRewriteLocks() on it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_rewrite_query(query: *mut Query) -> *mut List {
    pg_func!(pg_rewrite_query);
    /* reassigned only under DEBUG_NODE_TESTS_ENABLED */
    #[allow(unused_mut)]
    let mut querytree_list: *mut List;

    if Debug_print_parse {
        elog_node_display(
            LOG as c_int,
            c"parse tree".as_ptr(),
            query as *const c_void,
            Debug_pretty_print,
        );
    }

    if log_parser_stats {
        ResetUsage();
    }

    if (*query).commandType == CMD_UTILITY {
        /* don't rewrite utilities, just dump 'em into result list */
        querytree_list = list_make1(query);
    } else {
        /* rewrite regular queries */
        querytree_list = QueryRewrite(query);
    }

    if log_parser_stats {
        ShowUsage(c"REWRITER STATISTICS".as_ptr());
    }

    #[cfg(DEBUG_NODE_TESTS_ENABLED)]
    {
        /* Optional debugging check: pass querytree through copyObject() */
        if Debug_copy_parse_plan_trees {
            let new_list: *mut List;

            new_list = copyObject(querytree_list);
            /* This checks both copyObject() and the equal() routines... */
            if !equal(new_list as *const c_void, querytree_list as *const c_void) {
                elog!(
                    WARNING as c_int,
                    "copyObject() failed to produce an equal rewritten parse tree"
                );
            } else {
                querytree_list = new_list;
            }
        }

        /* Optional debugging check: pass querytree through outfuncs/readfuncs */
        if Debug_write_read_parse_plan_trees {
            let mut new_list: *mut List = NIL;
            let mut lc: *mut ListCell;

            foreach!(lc, querytree_list, {
                let curr_query: *mut Query = lfirst_node::<Query>(T_Query, lc);
                let str: *mut c_char = nodeToStringWithLocations(curr_query as *const c_void);
                let new_query: *mut Query = stringToNodeWithLocations(str) as *mut Query;

                /*
                 * queryId is not saved in stored rules, but we must preserve it
                 * here to avoid breaking pg_stat_statements.
                 */
                (*new_query).queryId = (*curr_query).queryId;

                new_list = lappend(new_list, new_query as *mut c_void);
                pfree(str as *mut c_void);
            });

            /* This checks both outfuncs/readfuncs and the equal() routines... */
            if !equal(new_list as *const c_void, querytree_list as *const c_void) {
                elog!(
                    WARNING as c_int,
                    "outfuncs/readfuncs failed to produce an equal rewritten parse tree"
                );
            } else {
                querytree_list = new_list;
            }
        }
    } /* DEBUG_NODE_TESTS_ENABLED */

    if Debug_print_rewritten {
        elog_node_display(
            LOG as c_int,
            c"rewritten parse tree".as_ptr(),
            querytree_list as *const c_void,
            Debug_pretty_print,
        );
    }

    return querytree_list;
}

/*
 * Generate a plan for a single already-rewritten query.
 * This is a thin wrapper around planner() and takes the same parameters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_plan_query(
    querytree: *mut Query,
    query_string: *const c_char,
    cursorOptions: c_int,
    boundParams: ParamListInfo,
    es: *mut ExplainState,
) -> *mut PlannedStmt {
    pg_func!(pg_plan_query); /* the elog!s under cfg(NOT_USED) name it */
    #[allow(unused_mut)]
    let mut plan: *mut PlannedStmt;

    /* Utility commands have no plans. */
    if (*querytree).commandType == CMD_UTILITY {
        return null_mut();
    }

    /* Planner must have a snapshot in case it calls user-defined functions. */
    Assert!(ActiveSnapshotSet());

    /* TRACE_POSTGRESQL_QUERY_PLAN_START(); */

    if log_planner_stats {
        ResetUsage();
    }

    /* call the optimizer */
    plan = planner(querytree, query_string, cursorOptions, boundParams, es);

    if log_planner_stats {
        ShowUsage(c"PLANNER STATISTICS".as_ptr());
    }

    #[cfg(DEBUG_NODE_TESTS_ENABLED)]
    {
        /* Optional debugging check: pass plan tree through copyObject() */
        if Debug_copy_parse_plan_trees {
            let new_plan: *mut PlannedStmt = copyObject(plan);

            /*
             * equal() currently does not have routines to compare Plan nodes, so
             * don't try to test equality here.  Perhaps fix someday?
             */
            #[cfg(NOT_USED)]
            {
                /* This checks both copyObject() and the equal() routines... */
                if !equal(new_plan as *const c_void, plan as *const c_void) {
                    elog!(
                        WARNING as c_int,
                        "copyObject() failed to produce an equal plan tree"
                    );
                } else {
                    plan = new_plan;
                }
            }
            #[cfg(not(NOT_USED))]
            {
                plan = new_plan;
            }
        }

        /* Optional debugging check: pass plan tree through outfuncs/readfuncs */
        if Debug_write_read_parse_plan_trees {
            let str: *mut c_char;
            let new_plan: *mut PlannedStmt;

            str = nodeToStringWithLocations(plan as *const c_void);
            new_plan = stringToNodeWithLocations(str) as *mut PlannedStmt;
            pfree(str as *mut c_void);

            /*
             * equal() currently does not have routines to compare Plan nodes, so
             * don't try to test equality here.  Perhaps fix someday?
             */
            #[cfg(NOT_USED)]
            {
                /* This checks both outfuncs/readfuncs and the equal() routines... */
                if !equal(new_plan as *const c_void, plan as *const c_void) {
                    elog!(
                        WARNING as c_int,
                        "outfuncs/readfuncs failed to produce an equal plan tree"
                    );
                } else {
                    plan = new_plan;
                }
            }
            #[cfg(not(NOT_USED))]
            {
                plan = new_plan;
            }
        }
    } /* DEBUG_NODE_TESTS_ENABLED */

    /*
     * Print plan if debugging.
     */
    if Debug_print_plan {
        elog_node_display(
            LOG as c_int,
            c"plan".as_ptr(),
            plan as *const c_void,
            Debug_pretty_print,
        );
    }

    /* TRACE_POSTGRESQL_QUERY_PLAN_DONE(); */

    return plan;
}

/*
 * Generate plans for a list of already-rewritten queries.
 *
 * For normal optimizable statements, invoke the planner.  For utility
 * statements, just make a wrapper PlannedStmt node.
 *
 * The result is a list of PlannedStmt nodes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_plan_queries(
    querytrees: *mut List,
    query_string: *const c_char,
    cursorOptions: c_int,
    boundParams: ParamListInfo,
) -> *mut List {
    let mut stmt_list: *mut List = NIL;
    let mut query_list: *mut ListCell;

    foreach!(query_list, querytrees, {
        let query: *mut Query = lfirst_node::<Query>(T_Query, query_list);
        let stmt: *mut PlannedStmt;

        if (*query).commandType == CMD_UTILITY {
            /* Utility commands require no planning. */
            stmt = makeNode::<PlannedStmt>(T_PlannedStmt);
            (*stmt).commandType = CMD_UTILITY;
            (*stmt).canSetTag = (*query).canSetTag;
            (*stmt).utilityStmt = (*query).utilityStmt;
            (*stmt).stmt_location = (*query).stmt_location;
            (*stmt).stmt_len = (*query).stmt_len;
            (*stmt).queryId = (*query).queryId;
            (*stmt).planOrigin = PLAN_STMT_INTERNAL;
        } else {
            stmt = pg_plan_query(query, query_string, cursorOptions, boundParams, null_mut());
        }

        stmt_list = lappend(stmt_list, stmt as *mut c_void);
    });

    return stmt_list;
}

/*
 * exec_simple_query
 *
 * Execute a "simple Query" protocol message.
 */
/* a function of its own in the C object, not inlined into PostgresMain */
#[inline(never)]
unsafe fn exec_simple_query(query_string: *const c_char) {
    pg_func!(exec_simple_query);
    let dest: CommandDest = whereToSendOutput;
    let mut oldcontext: MemoryContext;
    let parsetree_list: *mut List;
    let mut parsetree_item: *mut ListCell;
    let save_log_statement_stats: bool = log_statement_stats;
    let mut was_logged: bool = false;
    let use_implicit_block: bool;
    let mut msec_str: [c_char; 32] = [0; 32]; /* uninitialized in the C */

    /*
     * Report query to various monitoring facilities.
     */
    debug_query_string = query_string;

    pgstat_report_activity(STATE_RUNNING, query_string);

    /* TRACE_POSTGRESQL_QUERY_START(query_string); */

    /*
     * We use save_log_statement_stats so ShowUsage doesn't report incorrect
     * results because ResetUsage wasn't called.
     */
    if save_log_statement_stats {
        ResetUsage();
    }

    /*
     * Start up a transaction command.  All queries generated by the
     * query_string will be in this same command block, *unless* we find a
     * BEGIN/COMMIT/ABORT statement; we have to force a new xact command after
     * one of those, else bad things will happen in xact.c. (Note that this
     * will normally change current memory context.)
     */
    start_xact_command();

    /*
     * Zap any pre-existing unnamed statement.  (While not strictly necessary,
     * it seems best to define simple-Query mode as if it used the unnamed
     * statement and portal; this ensures we recover any storage used by prior
     * unnamed operations.)
     */
    drop_unnamed_stmt();

    /*
     * Switch to appropriate context for constructing parsetrees.
     */
    oldcontext = MemoryContextSwitchTo(MessageContext);

    /*
     * Do basic parsing of the query or queries (this should be safe even if
     * we are in aborted transaction state!)
     */
    parsetree_list = pg_parse_query(query_string);

    /* Log immediately if dictated by log_statement */
    if check_log_statement(parsetree_list) {
        ereport!(
            LOG as c_int,
            errmsg!("statement: %s", query_string),
            errhidestmt(true),
            errdetail_execute(parsetree_list)
        );
        was_logged = true;
    }

    /*
     * Switch back to transaction context to enter the loop.
     */
    MemoryContextSwitchTo(oldcontext);

    /*
     * For historical reasons, if multiple SQL statements are given in a
     * single "simple Query" message, we execute them as a single transaction,
     * unless explicit transaction control commands are included to make
     * portions of the list be separate transactions.  To represent this
     * behavior properly in the transaction machinery, we use an "implicit"
     * transaction block.
     */
    use_implicit_block = list_length(parsetree_list) > 1;

    /*
     * Run through the raw parsetree(s) and process each one.
     */
    foreach!(parsetree_item, parsetree_list, {
        let parsetree: *mut RawStmt = lfirst_node::<RawStmt>(T_RawStmt, parsetree_item);
        let mut snapshot_set: bool = false;
        let commandTag: CommandTag;
        let mut qc: MaybeUninit<QueryCompletion> = MaybeUninit::uninit();
        let mut per_parsetree_context: MemoryContext = null_mut();
        let querytree_list: *mut List;
        let plantree_list: *mut List;
        let portal: Portal;
        let receiver: *mut DestReceiver;
        let mut format: int16;
        let cmdtagname: *const c_char;
        let mut cmdtaglen: usize = 0; /* uninitialized in the C */

        pgstat_report_query_id(0, true);
        pgstat_report_plan_id(0, true);

        /*
         * Get the command name for use in status display (it also becomes the
         * default completion tag, in PortalDefineQuery).  Set ps_status and
         * do any special start-of-SQL-command processing needed by the
         * destination.
         */
        commandTag = CreateCommandTag((*parsetree).stmt);
        cmdtagname = GetCommandTagNameAndLen(commandTag, &raw mut cmdtaglen);

        set_ps_display_with_len(cmdtagname, cmdtaglen);

        BeginCommand(commandTag, dest);

        /*
         * If we are in an aborted transaction, reject all commands except
         * COMMIT/ABORT.  It is important that this test occur before we try
         * to do parse analysis, rewrite, or planning, since all those phases
         * try to do database accesses, which may fail in abort state. (It
         * might be safe to allow some additional utility commands in this
         * state, but not many...)
         */
        if IsAbortedTransactionBlockState() && !IsTransactionExitStmt((*parsetree).stmt) {
            ereport!(
                ERROR,
                errcode(ERRCODE_IN_FAILED_SQL_TRANSACTION),
                errmsg!(
                    "current transaction is aborted, commands ignored until end of transaction block"
                )
            );
        }

        /* Make sure we are in a transaction command */
        start_xact_command();

        /*
         * If using an implicit transaction block, and we're not already in a
         * transaction block, start an implicit block to force this statement
         * to be grouped together with any following ones.  (We must do this
         * each time through the loop; otherwise, a COMMIT/ROLLBACK in the
         * list would cause later statements to not be grouped.)
         */
        if use_implicit_block {
            BeginImplicitTransactionBlock();
        }

        /* If we got a cancel signal in parsing or prior command, quit */
        CHECK_FOR_INTERRUPTS();

        /*
         * Set up a snapshot if parse analysis/planning will need one.
         */
        if analyze_requires_snapshot(parsetree) {
            PushActiveSnapshot(GetTransactionSnapshot());
            snapshot_set = true;
        }

        /*
         * OK to analyze, rewrite, and plan this query.
         *
         * Switch to appropriate context for constructing query and plan trees
         * (these can't be in the transaction context, as that will get reset
         * when the command is COMMIT/ROLLBACK).  If we have multiple
         * parsetrees, we use a separate context for each one, so that we can
         * free that memory before moving on to the next one.  But for the
         * last (or only) parsetree, just use MessageContext, which will be
         * reset shortly after completion anyway.  In event of an error, the
         * per_parsetree_context will be deleted when MessageContext is reset.
         */
        if !lnext(parsetree_list, parsetree_item).is_null() {
            per_parsetree_context = AllocSetContextCreate(
                MessageContext,
                c"per-parsetree message context",
                /* ALLOCSET_DEFAULT_SIZES */
                ALLOCSET_DEFAULT_MINSIZE as Size,
                ALLOCSET_DEFAULT_INITSIZE as Size,
                ALLOCSET_DEFAULT_MAXSIZE as Size,
            );
            oldcontext = MemoryContextSwitchTo(per_parsetree_context);
        } else {
            oldcontext = MemoryContextSwitchTo(MessageContext);
        }

        querytree_list =
            pg_analyze_and_rewrite_fixedparams(parsetree, query_string, null(), 0, null_mut());

        plantree_list = pg_plan_queries(
            querytree_list,
            query_string,
            CURSOR_OPT_PARALLEL_OK,
            null_mut(),
        );

        /*
         * Done with the snapshot used for parsing/planning.
         *
         * While it looks promising to reuse the same snapshot for query
         * execution (at least for simple protocol), unfortunately it causes
         * execution to use a snapshot that has been acquired before locking
         * any of the tables mentioned in the query.  This creates user-
         * visible anomalies, so refrain.  Refer to
         * https://postgr.es/m/flat/5075D8DF.6050500@fuzzy.cz for details.
         */
        if snapshot_set {
            PopActiveSnapshot();
        }

        /* If we got a cancel signal in analysis or planning, quit */
        CHECK_FOR_INTERRUPTS();

        /*
         * Create unnamed portal to run the query or queries in. If there
         * already is one, silently drop it.
         */
        portal = CreatePortal(c"".as_ptr(), true, true);
        /* Don't display the portal in pg_cursors */
        (*portal).visible = false;

        /*
         * We don't have to copy anything into the portal, because everything
         * we are passing here is in MessageContext or the
         * per_parsetree_context, and so will outlive the portal anyway.
         */
        PortalDefineQuery(
            portal,
            null(),
            query_string,
            commandTag,
            plantree_list,
            null_mut(),
        );

        /*
         * Start the portal.  No parameters here.
         */
        PortalStart(portal, null_mut(), 0, InvalidSnapshot);

        /*
         * Select the appropriate output format: text unless we are doing a
         * FETCH from a binary cursor.  (Pretty grotty to have to do this here
         * --- but it avoids grottiness in other places.  Ah, the joys of
         * backward compatibility...)
         */
        format = 0; /* TEXT is default */
        if IsA((*parsetree).stmt, T_FetchStmt) {
            let stmt: *mut FetchStmt = (*parsetree).stmt as *mut FetchStmt;

            if !(*stmt).ismove {
                let fportal: Portal = GetPortalByName((*stmt).portalname);

                if PortalIsValid(fportal) && ((*fportal).cursorOptions & CURSOR_OPT_BINARY) != 0 {
                    format = 1; /* BINARY */
                }
            }
        }
        PortalSetResultFormat(portal, 1, &raw mut format);

        /*
         * Now we can create the destination receiver object.
         */
        receiver = CreateDestReceiver(dest);
        if dest == DestRemote {
            SetRemoteDestReceiverParams(receiver, portal);
        }

        /*
         * Switch back to transaction context for execution.
         */
        MemoryContextSwitchTo(oldcontext);

        /*
         * Run the portal to completion, and then drop it (and the receiver).
         */
        let _ = PortalRun(
            portal,
            FETCH_ALL as c_long,
            true, /* always top level */
            receiver,
            receiver,
            qc.as_mut_ptr(),
        );

        (*receiver).rDestroy.unwrap_unchecked()(receiver);

        PortalDrop(portal, false);

        if lnext(parsetree_list, parsetree_item).is_null() {
            /*
             * If this is the last parsetree of the query string, close down
             * transaction statement before reporting command-complete.  This
             * is so that any end-of-transaction errors are reported before
             * the command-complete message is issued, to avoid confusing
             * clients who will expect either a command-complete message or an
             * error, not one and then the other.  Also, if we're using an
             * implicit transaction block, we must close that out first.
             */
            if use_implicit_block {
                EndImplicitTransactionBlock();
            }
            finish_xact_command();
        } else if IsA((*parsetree).stmt, T_TransactionStmt) {
            /*
             * If this was a transaction control statement, commit it. We will
             * start a new xact command for the next command.
             */
            finish_xact_command();
        } else {
            /*
             * We had better not see XACT_FLAGS_NEEDIMMEDIATECOMMIT set if
             * we're not calling finish_xact_command().  (The implicit
             * transaction block should have prevented it from getting set.)
             */
            Assert!((MyXactFlags as c_uint & XACT_FLAGS_NEEDIMMEDIATECOMMIT) == 0);

            /*
             * We need a CommandCounterIncrement after every query, except
             * those that start or end a transaction block.
             */
            CommandCounterIncrement();

            /*
             * Disable statement timeout between queries of a multi-query
             * string, so that the timeout applies separately to each query.
             * (Our next loop iteration will start a fresh timeout.)
             */
            disable_statement_timeout();
        }

        /*
         * Tell client that we're done with this query.  Note we emit exactly
         * one EndCommand report for each raw parsetree, thus one for each SQL
         * command the client sent, regardless of rewriting. (But a command
         * aborted by error will not send an EndCommand report at all.)
         */
        EndCommand(qc.as_ptr(), dest, false);

        /* Now we may drop the per-parsetree context, if one was created. */
        if !per_parsetree_context.is_null() {
            MemoryContextDelete(per_parsetree_context);
        }
    }); /* end loop over parsetrees */

    /*
     * Close down transaction statement, if one is open.  (This will only do
     * something if the parsetree list was empty; otherwise the last loop
     * iteration already did it.)
     */
    finish_xact_command();

    /*
     * If there were no parsetrees, return EmptyQueryResponse message.
     */
    if parsetree_list.is_null() {
        NullCommand(dest);
    }

    /*
     * Emit duration logging if appropriate.
     */
    match check_log_duration(msec_str.as_mut_ptr(), was_logged) {
        1 => {
            ereport!(
                LOG as c_int,
                errmsg!("duration: %s ms", msec_str.as_ptr()),
                errhidestmt(true)
            );
        }
        2 => {
            ereport!(
                LOG as c_int,
                errmsg!(
                    "duration: %s ms  statement: %s",
                    msec_str.as_ptr(),
                    query_string
                ),
                errhidestmt(true),
                errdetail_execute(parsetree_list)
            );
        }
        _ => {}
    }

    if save_log_statement_stats {
        ShowUsage(c"QUERY STATISTICS".as_ptr());
    }

    /* TRACE_POSTGRESQL_QUERY_DONE(query_string); */

    debug_query_string = null();
}

/*
 * exec_parse_message
 *
 * Execute a "Parse" protocol message.
 */
/* inlined into PostgresMain in the C object, but not here: inlined, it
 * deepens the frame under exec_simple_query (stack depth, see pg2 report) */
#[inline(never)]
unsafe fn exec_parse_message(
    query_string: *const c_char, /* string to execute */
    stmt_name: *const c_char,    /* name for prepared stmt */
    mut paramTypes: *mut Oid,    /* parameter types */
    mut numParams: c_int,        /* number of parameters */
) {
    pg_func!(exec_parse_message);
    let mut unnamed_stmt_context: MemoryContext = null_mut();
    let oldcontext: MemoryContext;
    let parsetree_list: *mut List;
    let raw_parse_tree: *mut RawStmt;
    let querytree_list: *mut List;
    let psrc: *mut CachedPlanSource;
    let is_named: bool;
    let save_log_statement_stats: bool = log_statement_stats;
    let mut msec_str: [c_char; 32] = [0; 32]; /* uninitialized in the C */

    /*
     * Report query to various monitoring facilities.
     */
    debug_query_string = query_string;

    pgstat_report_activity(STATE_RUNNING, query_string);

    set_ps_display(c"PARSE".as_ptr());

    if save_log_statement_stats {
        ResetUsage();
    }

    ereport!(
        DEBUG2 as c_int,
        errmsg_internal!(
            "parse %s: %s",
            if *stmt_name != 0 {
                stmt_name
            } else {
                c"<unnamed>".as_ptr()
            },
            query_string
        )
    );

    /*
     * Start up a transaction command so we can run parse analysis etc. (Note
     * that this will normally change current memory context.) Nothing happens
     * if we are already in one.  This also arms the statement timeout if
     * necessary.
     */
    start_xact_command();

    /*
     * Switch to appropriate context for constructing parsetrees.
     *
     * We have two strategies depending on whether the prepared statement is
     * named or not.  For a named prepared statement, we do parsing in
     * MessageContext and copy the finished trees into the prepared
     * statement's plancache entry; then the reset of MessageContext releases
     * temporary space used by parsing and rewriting. For an unnamed prepared
     * statement, we assume the statement isn't going to hang around long, so
     * getting rid of temp space quickly is probably not worth the costs of
     * copying parse trees.  So in this case, we create the plancache entry's
     * query_context here, and do all the parsing work therein.
     */
    is_named = *stmt_name != b'\0' as c_char;
    if is_named {
        /* Named prepared statement --- parse in MessageContext */
        oldcontext = MemoryContextSwitchTo(MessageContext);
    } else {
        /* Unnamed prepared statement --- release any prior unnamed stmt */
        drop_unnamed_stmt();
        /* Create context for parsing */
        unnamed_stmt_context = AllocSetContextCreate(
            MessageContext,
            c"unnamed prepared statement",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        oldcontext = MemoryContextSwitchTo(unnamed_stmt_context);
    }

    /*
     * Do basic parsing of the query or queries (this should be safe even if
     * we are in aborted transaction state!)
     */
    parsetree_list = pg_parse_query(query_string);

    /*
     * We only allow a single user statement in a prepared statement. This is
     * mainly to keep the protocol simple --- otherwise we'd need to worry
     * about multiple result tupdescs and things like that.
     */
    if list_length(parsetree_list) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("cannot insert multiple commands into a prepared statement")
        );
    }

    if parsetree_list != NIL {
        let mut snapshot_set: bool = false;

        raw_parse_tree = linitial_node::<RawStmt>(T_RawStmt, parsetree_list);

        /*
         * If we are in an aborted transaction, reject all commands except
         * COMMIT/ROLLBACK.  It is important that this test occur before we
         * try to do parse analysis, rewrite, or planning, since all those
         * phases try to do database accesses, which may fail in abort state.
         * (It might be safe to allow some additional utility commands in this
         * state, but not many...)
         */
        if IsAbortedTransactionBlockState() && !IsTransactionExitStmt((*raw_parse_tree).stmt) {
            ereport!(
                ERROR,
                errcode(ERRCODE_IN_FAILED_SQL_TRANSACTION),
                errmsg!(
                    "current transaction is aborted, commands ignored until end of transaction block"
                )
            );
        }

        /*
         * Create the CachedPlanSource before we do parse analysis, since it
         * needs to see the unmodified raw parse tree.
         */
        psrc = CreateCachedPlan(
            raw_parse_tree,
            query_string,
            CreateCommandTag((*raw_parse_tree).stmt),
        );

        /*
         * Set up a snapshot if parse analysis will need one.
         */
        if analyze_requires_snapshot(raw_parse_tree) {
            PushActiveSnapshot(GetTransactionSnapshot());
            snapshot_set = true;
        }

        /*
         * Analyze and rewrite the query.  Note that the originally specified
         * parameter set is not required to be complete, so we have to use
         * pg_analyze_and_rewrite_varparams().
         */
        querytree_list = pg_analyze_and_rewrite_varparams(
            raw_parse_tree,
            query_string,
            &raw mut paramTypes,
            &raw mut numParams,
            null_mut(),
        );

        /* Done with the snapshot used for parsing */
        if snapshot_set {
            PopActiveSnapshot();
        }
    } else {
        /* Empty input string.  This is legal. */
        raw_parse_tree = null_mut();
        psrc = CreateCachedPlan(raw_parse_tree, query_string, CMDTAG_UNKNOWN);
        querytree_list = NIL;
    }

    /*
     * CachedPlanSource must be a direct child of MessageContext before we
     * reparent unnamed_stmt_context under it, else we have a disconnected
     * circular subgraph.  Klugy, but less so than flipping contexts even more
     * above.
     */
    if !unnamed_stmt_context.is_null() {
        MemoryContextSetParent((*psrc).context, MessageContext);
    }

    /* Finish filling in the CachedPlanSource */
    CompleteCachedPlan(
        psrc,
        querytree_list,
        unnamed_stmt_context,
        paramTypes,
        numParams,
        None,
        null_mut(),
        CURSOR_OPT_PARALLEL_OK, /* allow parallel mode */
        true,                   /* fixed result */
    );

    /* If we got a cancel signal during analysis, quit */
    CHECK_FOR_INTERRUPTS();

    if is_named {
        /*
         * Store the query as a prepared statement.
         */
        StorePreparedStatement(stmt_name, psrc, false);
    } else {
        /*
         * We just save the CachedPlanSource into unnamed_stmt_psrc.
         */
        SaveCachedPlan(psrc);
        unnamed_stmt_psrc = psrc;
    }

    MemoryContextSwitchTo(oldcontext);

    /*
     * We do NOT close the open transaction command here; that only happens
     * when the client sends Sync.  Instead, do CommandCounterIncrement just
     * in case something happened during parse/plan.
     */
    CommandCounterIncrement();

    /*
     * Send ParseComplete.
     */
    if whereToSendOutput == DestRemote {
        pq_putemptymessage(PqMsg_ParseComplete as c_char);
    }

    /*
     * Emit duration logging if appropriate.
     */
    match check_log_duration(msec_str.as_mut_ptr(), false) {
        1 => {
            ereport!(
                LOG as c_int,
                errmsg!("duration: %s ms", msec_str.as_ptr()),
                errhidestmt(true)
            );
        }
        2 => {
            ereport!(
                LOG as c_int,
                errmsg!(
                    "duration: %s ms  parse %s: %s",
                    msec_str.as_ptr(),
                    if *stmt_name != 0 {
                        stmt_name
                    } else {
                        c"<unnamed>".as_ptr()
                    },
                    query_string
                ),
                errhidestmt(true)
            );
        }
        _ => {}
    }

    if save_log_statement_stats {
        ShowUsage(c"PARSE MESSAGE STATISTICS".as_ptr());
    }

    debug_query_string = null();
}

/*
 * exec_bind_message
 *
 * Process a "Bind" message to create a portal from a prepared statement
 */
/* inlined into PostgresMain in the C object, but not here: inlined, it
 * deepens the frame under exec_simple_query (stack depth, see pg2 report) */
#[inline(never)]
unsafe fn exec_bind_message(input_message: StringInfo) {
    pg_func!(exec_bind_message);
    let portal_name: *const c_char;
    let stmt_name: *const c_char;
    let numPFormats: c_int;
    let mut pformats: *mut int16 = null_mut();
    let numParams: c_int;
    let numRFormats: c_int;
    let mut rformats: *mut int16 = null_mut();
    let psrc: *mut CachedPlanSource;
    let cplan: *mut CachedPlan;
    let portal: Portal;
    let query_string: *mut c_char;
    let saved_stmt_name: *mut c_char;
    let params: ParamListInfo;
    let oldContext: MemoryContext;
    let save_log_statement_stats: bool = log_statement_stats;
    let mut snapshot_set: bool = false;
    let mut msec_str: [c_char; 32] = [0; 32]; /* uninitialized in the C */
    let mut params_data: ParamsErrorCbData = zeroed(); /* uninitialized in the C */
    let mut params_errcxt: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let mut lc: *mut ListCell;

    /* Get the fixed part of the message */
    portal_name = pq_getmsgstring(input_message);
    stmt_name = pq_getmsgstring(input_message);

    ereport!(
        DEBUG2 as c_int,
        errmsg_internal!(
            "bind %s to %s",
            if *portal_name != 0 {
                portal_name
            } else {
                c"<unnamed>".as_ptr()
            },
            if *stmt_name != 0 {
                stmt_name
            } else {
                c"<unnamed>".as_ptr()
            }
        )
    );

    /* Find prepared statement */
    if *stmt_name != b'\0' as c_char {
        let pstmt: *mut PreparedStatement;

        pstmt = FetchPreparedStatement(stmt_name, true);
        psrc = (*pstmt).plansource;
    } else {
        /* special-case the unnamed statement */
        psrc = unnamed_stmt_psrc;
        if psrc.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_PSTATEMENT),
                errmsg!("unnamed prepared statement does not exist")
            );
        }
    }

    /*
     * Report query to various monitoring facilities.
     */
    debug_query_string = (*psrc).query_string;

    pgstat_report_activity(STATE_RUNNING, (*psrc).query_string);

    foreach!(lc, (*psrc).query_list, {
        let query: *mut Query = lfirst_node::<Query>(T_Query, lc);

        if (*query).queryId != 0 as int64 {
            pgstat_report_query_id((*query).queryId, false);
            break;
        }
    });

    set_ps_display(c"BIND".as_ptr());

    if save_log_statement_stats {
        ResetUsage();
    }

    /*
     * Start up a transaction command so we can call functions etc. (Note that
     * this will normally change current memory context.) Nothing happens if
     * we are already in one.  This also arms the statement timeout if
     * necessary.
     */
    start_xact_command();

    /* Switch back to message context */
    MemoryContextSwitchTo(MessageContext);

    /* Get the parameter format codes */
    numPFormats = pq_getmsgint(input_message, 2) as c_int;
    if numPFormats > 0 {
        pformats = palloc_array::<int16>(numPFormats as Size);
        let mut i: c_int = 0;
        while i < numPFormats {
            *pformats.offset(i as isize) = pq_getmsgint(input_message, 2) as int16;
            i += 1;
        }
    }

    /* Get the parameter value count */
    numParams = pq_getmsgint(input_message, 2) as c_int;

    if numPFormats > 1 && numPFormats != numParams {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "bind message has %d parameter formats but %d parameters",
                numPFormats,
                numParams
            )
        );
    }

    if numParams != (*psrc).num_params {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "bind message supplies %d parameters, but prepared statement \"%s\" requires %d",
                numParams,
                stmt_name,
                (*psrc).num_params
            )
        );
    }

    /*
     * If we are in aborted transaction state, the only portals we can
     * actually run are those containing COMMIT or ROLLBACK commands. We
     * disallow binding anything else to avoid problems with infrastructure
     * that expects to run inside a valid transaction.  We also disallow
     * binding any parameters, since we can't risk calling user-defined I/O
     * functions.
     */
    if IsAbortedTransactionBlockState()
        && (!(!(*psrc).raw_parse_tree.is_null()
            && IsTransactionExitStmt((*(*psrc).raw_parse_tree).stmt))
            || numParams != 0)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_IN_FAILED_SQL_TRANSACTION),
            errmsg!(
                "current transaction is aborted, commands ignored until end of transaction block"
            )
        );
    }

    /*
     * Create the portal.  Allow silent replacement of an existing portal only
     * if the unnamed portal is specified.
     */
    if *portal_name == b'\0' as c_char {
        portal = CreatePortal(portal_name, true, true);
    } else {
        portal = CreatePortal(portal_name, false, false);
    }

    INJECTION_POINT(c"bind-portal-created".as_ptr(), null_mut());

    /*
     * Prepare to copy stuff into the portal's memory context.  We do all this
     * copying first, because it could possibly fail (out-of-memory) and we
     * don't want a failure to occur between GetCachedPlan and
     * PortalDefineQuery; that would result in leaking our plancache refcount.
     */
    oldContext = MemoryContextSwitchTo((*portal).portalContext);

    /* Copy the plan's query string into the portal */
    query_string = pstrdup((*psrc).query_string);

    /* Likewise make a copy of the statement name, unless it's unnamed */
    if *stmt_name != 0 {
        saved_stmt_name = pstrdup(stmt_name);
    } else {
        saved_stmt_name = null_mut();
    }

    /*
     * Set a snapshot if we have parameters to fetch (since the input
     * functions might need it) or the query isn't a utility command (and
     * hence could require redoing parse analysis and planning).  We keep the
     * snapshot active till we're done, so that plancache.c doesn't have to
     * take new ones.
     */
    if numParams > 0
        || (!(*psrc).raw_parse_tree.is_null() && analyze_requires_snapshot((*psrc).raw_parse_tree))
    {
        PushActiveSnapshot(GetTransactionSnapshot());
        snapshot_set = true;
    }

    /*
     * Fetch parameters, if any, and store in the portal's memory context.
     */
    if numParams > 0 {
        let mut knownTextValues: *mut *mut c_char = null_mut(); /* allocate on first use */
        let mut one_param_data: BindParamCbData = zeroed(); /* uninitialized in the C */

        /*
         * Set up an error callback so that if there's an error in this phase,
         * we can report the specific parameter causing the problem.
         */
        one_param_data.portalName = (*portal).name;
        one_param_data.paramno = -1;
        one_param_data.paramval = null();
        params_errcxt.previous = error_context_stack;
        params_errcxt.callback = Some(bind_param_error_callback);
        params_errcxt.arg = &raw mut one_param_data as *mut c_void;
        error_context_stack = &raw mut params_errcxt;

        params = makeParamList(numParams);

        /*
         * The loop's stores to one_param_data are read by
         * bind_param_error_callback, through params_errcxt.arg, which the
         * compiler's liveness check cannot see: the block allows them.
         */
        #[allow(unused_assignments)]
        {
            let mut paramno: c_int = 0;
            while paramno < numParams {
                let ptype: Oid = *(*psrc).param_types.offset(paramno as isize);
                let plength: int32;
                let pval: Datum;
                let isNull: bool;
                let mut pbuf: StringInfoData = zeroed(); /* uninitialized in the C */
                let csave: c_char;
                let pformat: int16;

                one_param_data.paramno = paramno;
                one_param_data.paramval = null();

                plength = pq_getmsgint(input_message, 4) as int32;
                isNull = plength == -1;

                if !isNull {
                    let pvalue: *mut c_char;

                    /*
                     * Rather than copying data around, we just initialize a
                     * StringInfo pointing to the correct portion of the message
                     * buffer.  We assume we can scribble on the message buffer to
                     * add a trailing NUL which is required for the input function
                     * call.
                     */
                    pvalue = pq_getmsgbytes(input_message, plength) as *mut c_char; /* unconstify */
                    csave = *pvalue.offset(plength as isize);
                    *pvalue.offset(plength as isize) = b'\0' as c_char;
                    initReadOnlyStringInfo(&raw mut pbuf, pvalue, plength);
                } else {
                    pbuf.data = null_mut(); /* keep compiler quiet */
                    csave = 0;
                }

                if numPFormats > 1 {
                    pformat = *pformats.offset(paramno as isize);
                } else if numPFormats > 0 {
                    pformat = *pformats.offset(0);
                } else {
                    pformat = 0; /* default = text */
                }

                if pformat == 0
                /* text mode */
                {
                    let mut typinput: Oid = InvalidOid; /* uninitialized in the C */
                    let mut typioparam: Oid = InvalidOid; /* uninitialized in the C */
                    let pstring: *mut c_char;

                    getTypeInputInfo(ptype, &raw mut typinput, &raw mut typioparam);

                    /*
                     * We have to do encoding conversion before calling the
                     * typinput routine.
                     */
                    if isNull {
                        pstring = null_mut();
                    } else {
                        pstring = pg_client_to_server(pbuf.data, plength);
                    }

                    /* Now we can log the input string in case of error */
                    one_param_data.paramval = pstring;

                    pval = OidInputFunctionCall(typinput, pstring, typioparam, -1);

                    one_param_data.paramval = null();

                    /*
                     * If we might need to log parameters later, save a copy of
                     * the converted string in MessageContext; then free the
                     * result of encoding conversion, if any was done.
                     */
                    if !pstring.is_null() {
                        if log_parameter_max_length_on_error != 0 {
                            let oldcxt: MemoryContext;

                            oldcxt = MemoryContextSwitchTo(MessageContext);

                            if knownTextValues.is_null() {
                                knownTextValues = palloc0_array::<*mut c_char>(numParams as Size);
                            }

                            if log_parameter_max_length_on_error < 0 {
                                *knownTextValues.offset(paramno as isize) = pstrdup(pstring);
                            } else {
                                /*
                                 * We can trim the saved string, knowing that we
                                 * won't print all of it.  But we must copy at
                                 * least two more full characters than
                                 * BuildParamLogString wants to use; otherwise it
                                 * might fail to include the trailing ellipsis.
                                 */
                                *knownTextValues.offset(paramno as isize) = pnstrdup(
                                    pstring,
                                    log_parameter_max_length_on_error
                                        .wrapping_add(2 * MAX_MULTIBYTE_CHAR_LEN)
                                        as Size,
                                );
                            }

                            MemoryContextSwitchTo(oldcxt);
                        }
                        if pstring != pbuf.data {
                            pfree(pstring as *mut c_void);
                        }
                    }
                } else if pformat == 1
                /* binary mode */
                {
                    let mut typreceive: Oid = InvalidOid; /* uninitialized in the C */
                    let mut typioparam: Oid = InvalidOid; /* uninitialized in the C */
                    let bufptr: StringInfo;

                    /*
                     * Call the parameter type's binary input converter
                     */
                    getTypeBinaryInputInfo(ptype, &raw mut typreceive, &raw mut typioparam);

                    if isNull {
                        bufptr = null_mut();
                    } else {
                        bufptr = &raw mut pbuf;
                    }

                    pval = OidReceiveFunctionCall(typreceive, bufptr, typioparam, -1);

                    /* Trouble if it didn't eat the whole buffer */
                    if !isNull && pbuf.cursor != pbuf.len {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                            errmsg!(
                                "incorrect binary data format in bind parameter %d",
                                paramno + 1
                            )
                        );
                    }
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!("unsupported format code: %d", pformat as c_int)
                    );
                    /* pval = 0;		keep compiler quiet */
                }

                /* Restore message buffer contents */
                if !isNull {
                    *pbuf.data.offset(plength as isize) = csave;
                }

                let prm: *mut ParamExternData = (&raw mut (*params).params)
                    .cast::<ParamExternData>()
                    .offset(paramno as isize);

                (*prm).value = pval;
                (*prm).isnull = isNull;

                /*
                 * We mark the params as CONST.  This ensures that any custom plan
                 * makes full use of the parameter values.
                 */
                (*prm).pflags = PARAM_FLAG_CONST as uint16;
                (*prm).ptype = ptype;

                paramno += 1;
            }
        }

        /* Pop the per-parameter error callback */
        error_context_stack = (*error_context_stack).previous;

        /*
         * Once all parameters have been received, prepare for printing them
         * in future errors, if configured to do so.  (This is saved in the
         * portal, so that they'll appear when the query is executed later.)
         */
        if log_parameter_max_length_on_error != 0 {
            (*params).paramValuesStr =
                BuildParamLogString(params, knownTextValues, log_parameter_max_length_on_error);
        }
    } else {
        params = null_mut();
    }

    /* Done storing stuff in portal's context */
    MemoryContextSwitchTo(oldContext);

    /*
     * Set up another error callback so that all the parameters are logged if
     * we get an error during the rest of the BIND processing.
     */
    params_data.portalName = (*portal).name;
    params_data.params = params;
    params_errcxt.previous = error_context_stack;
    params_errcxt.callback = Some(ParamsErrorCallback);
    params_errcxt.arg = &raw mut params_data as *mut c_void;
    error_context_stack = &raw mut params_errcxt;

    /* Get the result format codes */
    numRFormats = pq_getmsgint(input_message, 2) as c_int;
    if numRFormats > 0 {
        rformats = palloc_array::<int16>(numRFormats as Size);
        let mut i: c_int = 0;
        while i < numRFormats {
            *rformats.offset(i as isize) = pq_getmsgint(input_message, 2) as int16;
            i += 1;
        }
    }

    pq_getmsgend(input_message);

    /*
     * Obtain a plan from the CachedPlanSource.  Any cruft from (re)planning
     * will be generated in MessageContext.  The plan refcount will be
     * assigned to the Portal, so it will be released at portal destruction.
     */
    cplan = GetCachedPlan(psrc, params, null_mut(), null_mut());

    /*
     * Now we can define the portal.
     *
     * DO NOT put any code that could possibly throw an error between the
     * above GetCachedPlan call and here.
     */
    PortalDefineQuery(
        portal,
        saved_stmt_name,
        query_string,
        (*psrc).commandTag,
        (*cplan).stmt_list,
        cplan,
    );

    INJECTION_POINT(c"bind-portal-defined".as_ptr(), null_mut());

    /* Portal is defined, set the plan ID based on its contents. */
    foreach!(lc, (*portal).stmts, {
        let plan: *mut PlannedStmt = lfirst_node::<PlannedStmt>(T_PlannedStmt, lc);

        if (*plan).planId != 0 as int64 {
            pgstat_report_plan_id((*plan).planId, false);
            break;
        }
    });

    /* Done with the snapshot used for parameter I/O and parsing/planning */
    if snapshot_set {
        PopActiveSnapshot();
    }

    /*
     * And we're ready to start portal execution.
     */
    PortalStart(portal, params, 0, InvalidSnapshot);

    /*
     * Apply the result format requests to the portal.
     */
    PortalSetResultFormat(portal, numRFormats, rformats);

    /*
     * Done binding; remove the parameters error callback.  Entries emitted
     * later determine independently whether to log the parameters or not.
     */
    error_context_stack = (*error_context_stack).previous;

    /*
     * Send BindComplete.
     */
    if whereToSendOutput == DestRemote {
        pq_putemptymessage(PqMsg_BindComplete as c_char);
    }

    /*
     * Emit duration logging if appropriate.
     */
    match check_log_duration(msec_str.as_mut_ptr(), false) {
        1 => {
            ereport!(
                LOG as c_int,
                errmsg!("duration: %s ms", msec_str.as_ptr()),
                errhidestmt(true)
            );
        }
        2 => {
            ereport!(
                LOG as c_int,
                errmsg!(
                    "duration: %s ms  bind %s%s%s: %s",
                    msec_str.as_ptr(),
                    if *stmt_name != 0 {
                        stmt_name
                    } else {
                        c"<unnamed>".as_ptr()
                    },
                    if *portal_name != 0 {
                        c"/".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    if *portal_name != 0 {
                        portal_name
                    } else {
                        c"".as_ptr()
                    },
                    (*psrc).query_string
                ),
                errhidestmt(true),
                errdetail_params(params)
            );
        }
        _ => {}
    }

    if save_log_statement_stats {
        ShowUsage(c"BIND MESSAGE STATISTICS".as_ptr());
    }

    valgrind_report_error_query(debug_query_string);

    debug_query_string = null();
}

/*
 * exec_execute_message
 *
 * Process an "Execute" message for a portal
 */
/* inlined into PostgresMain in the C object, but not here: inlined, it
 * deepens the frame under exec_simple_query (stack depth, see pg2 report) */
#[inline(never)]
unsafe fn exec_execute_message(portal_name: *const c_char, mut max_rows: c_long) {
    pg_func!(exec_execute_message);
    let mut dest: CommandDest;
    let receiver: *mut DestReceiver;
    let portal: Portal;
    let completed: bool;
    let mut qc: MaybeUninit<QueryCompletion> = MaybeUninit::uninit();
    let sourceText: *const c_char;
    let prepStmtName: *const c_char;
    let mut portalParams: ParamListInfo;
    let save_log_statement_stats: bool = log_statement_stats;
    let is_xact_command: bool;
    let execute_is_fetch: bool;
    let mut was_logged: bool = false;
    let mut msec_str: [c_char; 32] = [0; 32]; /* uninitialized in the C */
    let mut params_data: ParamsErrorCbData = zeroed(); /* uninitialized in the C */
    let mut params_errcxt: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let cmdtagname: *const c_char;
    let mut cmdtaglen: usize = 0; /* uninitialized in the C */
    let mut lc: *mut ListCell;

    /* Adjust destination to tell printtup.c what to do */
    dest = whereToSendOutput;
    if dest == DestRemote {
        dest = DestRemoteExecute;
    }

    portal = GetPortalByName(portal_name);
    if !PortalIsValid(portal) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_CURSOR),
            errmsg!("portal \"%s\" does not exist", portal_name)
        );
    }

    /*
     * If the original query was a null string, just return
     * EmptyQueryResponse.
     */
    if (*portal).commandTag == CMDTAG_UNKNOWN {
        Assert!((*portal).stmts == NIL);
        NullCommand(dest);
        return;
    }

    /* Does the portal contain a transaction command? */
    is_xact_command = IsTransactionStmtList((*portal).stmts);

    /*
     * We must copy the sourceText and prepStmtName into MessageContext in
     * case the portal is destroyed during finish_xact_command.  We do not
     * make a copy of the portalParams though, preferring to just not print
     * them in that case.
     */
    sourceText = pstrdup((*portal).sourceText);
    if !(*portal).prepStmtName.is_null() {
        prepStmtName = pstrdup((*portal).prepStmtName);
    } else {
        prepStmtName = c"<unnamed>".as_ptr();
    }
    portalParams = (*portal).portalParams;

    /*
     * Report query to various monitoring facilities.
     */
    debug_query_string = sourceText;

    pgstat_report_activity(STATE_RUNNING, sourceText);

    foreach!(lc, (*portal).stmts, {
        let stmt: *mut PlannedStmt = lfirst_node::<PlannedStmt>(T_PlannedStmt, lc);

        if (*stmt).queryId != 0 as int64 {
            pgstat_report_query_id((*stmt).queryId, false);
            break;
        }
    });

    foreach!(lc, (*portal).stmts, {
        let stmt: *mut PlannedStmt = lfirst_node::<PlannedStmt>(T_PlannedStmt, lc);

        if (*stmt).planId != 0 as int64 {
            pgstat_report_plan_id((*stmt).planId, false);
            break;
        }
    });

    cmdtagname = GetCommandTagNameAndLen((*portal).commandTag, &raw mut cmdtaglen);

    set_ps_display_with_len(cmdtagname, cmdtaglen);

    if save_log_statement_stats {
        ResetUsage();
    }

    BeginCommand((*portal).commandTag, dest);

    /*
     * Create dest receiver in MessageContext (we don't want it in transaction
     * context, because that may get deleted if portal contains VACUUM).
     */
    receiver = CreateDestReceiver(dest);
    if dest == DestRemoteExecute {
        SetRemoteDestReceiverParams(receiver, portal);
    }

    /*
     * Ensure we are in a transaction command (this should normally be the
     * case already due to prior BIND).
     */
    start_xact_command();

    /*
     * If we re-issue an Execute protocol request against an existing portal,
     * then we are only fetching more rows rather than completely re-executing
     * the query from the start. atStart is never reset for a v3 portal, so we
     * are safe to use this check.
     */
    execute_is_fetch = !(*portal).atStart;

    /* Log immediately if dictated by log_statement */
    if check_log_statement((*portal).stmts) {
        ereport!(
            LOG as c_int,
            errmsg!(
                "%s %s%s%s: %s",
                if execute_is_fetch {
                    gettext(c"execute fetch from".as_ptr())
                } else {
                    gettext(c"execute".as_ptr())
                },
                prepStmtName,
                if *portal_name != 0 {
                    c"/".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if *portal_name != 0 {
                    portal_name
                } else {
                    c"".as_ptr()
                },
                sourceText
            ),
            errhidestmt(true),
            errdetail_params(portalParams)
        );
        was_logged = true;
    }

    /*
     * If we are in aborted transaction state, the only portals we can
     * actually run are those containing COMMIT or ROLLBACK commands.
     */
    if IsAbortedTransactionBlockState() && !IsTransactionExitStmtList((*portal).stmts) {
        ereport!(
            ERROR,
            errcode(ERRCODE_IN_FAILED_SQL_TRANSACTION),
            errmsg!(
                "current transaction is aborted, commands ignored until end of transaction block"
            )
        );
    }

    /* Check for cancel signal before we start execution */
    CHECK_FOR_INTERRUPTS();

    /*
     * Okay to run the portal.  Set the error callback so that parameters are
     * logged.  The parameters must have been saved during the bind phase.
     */
    params_data.portalName = (*portal).name;
    params_data.params = portalParams;
    params_errcxt.previous = error_context_stack;
    params_errcxt.callback = Some(ParamsErrorCallback);
    params_errcxt.arg = &raw mut params_data as *mut c_void;
    error_context_stack = &raw mut params_errcxt;

    if max_rows <= 0 {
        max_rows = FETCH_ALL as c_long;
    }

    completed = PortalRun(
        portal,
        max_rows,
        true, /* always top level */
        receiver,
        receiver,
        qc.as_mut_ptr(),
    );

    (*receiver).rDestroy.unwrap_unchecked()(receiver);

    /* Done executing; remove the params error callback */
    error_context_stack = (*error_context_stack).previous;

    if completed {
        if is_xact_command || (MyXactFlags as c_uint & XACT_FLAGS_NEEDIMMEDIATECOMMIT) != 0 {
            /*
             * If this was a transaction control statement, commit it.  We
             * will start a new xact command for the next command (if any).
             * Likewise if the statement required immediate commit.  Without
             * this provision, we wouldn't force commit until Sync is
             * received, which creates a hazard if the client tries to
             * pipeline immediate-commit statements.
             */
            finish_xact_command();

            /*
             * These commands typically don't have any parameters, and even if
             * one did we couldn't print them now because the storage went
             * away during finish_xact_command.  So pretend there were none.
             */
            portalParams = null_mut();
        } else {
            /*
             * We need a CommandCounterIncrement after every query, except
             * those that start or end a transaction block.
             */
            CommandCounterIncrement();

            /*
             * Set XACT_FLAGS_PIPELINING whenever we complete an Execute
             * message without immediately committing the transaction.
             */
            MyXactFlags = (MyXactFlags as c_uint | XACT_FLAGS_PIPELINING) as c_int;

            /*
             * Disable statement timeout whenever we complete an Execute
             * message.  The next protocol message will start a fresh timeout.
             */
            disable_statement_timeout();
        }

        /* Send appropriate CommandComplete to client */
        EndCommand(qc.as_ptr(), dest, false);
    } else {
        /* Portal run not complete, so send PortalSuspended */
        if whereToSendOutput == DestRemote {
            pq_putemptymessage(PqMsg_PortalSuspended as c_char);
        }

        /*
         * Set XACT_FLAGS_PIPELINING whenever we suspend an Execute message,
         * too.
         */
        MyXactFlags = (MyXactFlags as c_uint | XACT_FLAGS_PIPELINING) as c_int;
    }

    /*
     * Emit duration logging if appropriate.
     */
    match check_log_duration(msec_str.as_mut_ptr(), was_logged) {
        1 => {
            ereport!(
                LOG as c_int,
                errmsg!("duration: %s ms", msec_str.as_ptr()),
                errhidestmt(true)
            );
        }
        2 => {
            ereport!(
                LOG as c_int,
                errmsg!(
                    "duration: %s ms  %s %s%s%s: %s",
                    msec_str.as_ptr(),
                    if execute_is_fetch {
                        gettext(c"execute fetch from".as_ptr())
                    } else {
                        gettext(c"execute".as_ptr())
                    },
                    prepStmtName,
                    if *portal_name != 0 {
                        c"/".as_ptr()
                    } else {
                        c"".as_ptr()
                    },
                    if *portal_name != 0 {
                        portal_name
                    } else {
                        c"".as_ptr()
                    },
                    sourceText
                ),
                errhidestmt(true),
                errdetail_params(portalParams)
            );
        }
        _ => {}
    }

    if save_log_statement_stats {
        ShowUsage(c"EXECUTE MESSAGE STATISTICS".as_ptr());
    }

    valgrind_report_error_query(debug_query_string);

    debug_query_string = null();
}

/*
 * check_log_statement
 *		Determine whether command should be logged because of log_statement
 *
 * stmt_list can be either raw grammar output or a list of planned
 * statements
 */
unsafe fn check_log_statement(stmt_list: *mut List) -> bool {
    let mut stmt_item: *mut ListCell;

    if log_statement == LOGSTMT_NONE as c_int {
        return false;
    }
    if log_statement == LOGSTMT_ALL as c_int {
        return true;
    }

    /* Else we have to inspect the statement(s) to see whether to log */
    foreach!(stmt_item, stmt_list, {
        let stmt: *mut Node = *lfirst(stmt_item) as *mut Node;

        /*
         * LogStmtLevel has no negative member, so its type is unsigned int:
         * the int log_statement is converted to it, as in C.
         */
        if GetCommandLogLevel(stmt) <= log_statement as LogStmtLevel {
            return true;
        }
    });

    return false;
}

/*
 * check_log_duration
 *		Determine whether current command's duration should be logged
 *		We also check if this statement in this transaction must be logged
 *		(regardless of its duration).
 *
 * Returns:
 *		0 if no logging is needed
 *		1 if just the duration should be logged
 *		2 if duration and query details should be logged
 *
 * If logging is needed, the duration in msec is formatted into msec_str[],
 * which must be a 32-byte buffer.
 *
 * was_logged should be true if caller already logged query details (this
 * essentially prevents 2 from being returned).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_log_duration(msec_str: *mut c_char, was_logged: bool) -> c_int {
    /*
     * PERF: 19.0 tests these four settings and returns 0 when none is set,
     * which is the usual case, twice per extended-protocol statement.  The
     * test is the same here; only the rest is kept in a function of its own,
     * so that its stack frame is not set up when it is not needed.
     */
    if log_duration
        || log_min_duration_sample >= 0
        || log_min_duration_statement >= 0
        || xact_is_sampled
    {
        return check_log_duration_slow(msec_str, was_logged);
    }

    0
}

#[inline(never)]
unsafe fn check_log_duration_slow(msec_str: *mut c_char, was_logged: bool) -> c_int {
    {
        let mut secs: c_long = 0; /* uninitialized in the C */
        let mut usecs: c_int = 0; /* uninitialized in the C */
        let msecs: c_int;
        let exceeded_duration: bool;
        let exceeded_sample_duration: bool;
        let mut in_sample: bool = false;

        TimestampDifference(
            GetCurrentStatementStartTimestamp(),
            GetCurrentTimestamp(),
            &raw mut secs,
            &raw mut usecs,
        );
        msecs = usecs / 1000;

        /*
         * This odd-looking test for log_min_duration_* being exceeded is
         * designed to avoid integer overflow with very long durations: don't
         * compute secs * 1000 until we've verified it will fit in int.
         */
        exceeded_duration = log_min_duration_statement == 0
            || (log_min_duration_statement > 0
                && (secs > (log_min_duration_statement / 1000) as c_long
                    || secs.wrapping_mul(1000).wrapping_add(msecs as c_long)
                        >= log_min_duration_statement as c_long));

        exceeded_sample_duration = log_min_duration_sample == 0
            || (log_min_duration_sample > 0
                && (secs > (log_min_duration_sample / 1000) as c_long
                    || secs.wrapping_mul(1000).wrapping_add(msecs as c_long)
                        >= log_min_duration_sample as c_long));

        /*
         * Do not log if log_statement_sample_rate = 0. Log a sample if
         * log_statement_sample_rate <= 1 and avoid unnecessary PRNG call if
         * log_statement_sample_rate = 1.
         */
        /* the int constants 0 and 1 are converted to double, as in C */
        if exceeded_sample_duration {
            in_sample = log_statement_sample_rate != 0.0
                && (log_statement_sample_rate == 1.0
                    || pg_prng_double(&raw mut pg_global_prng_state) <= log_statement_sample_rate);
        }

        if exceeded_duration || in_sample || log_duration || xact_is_sampled {
            snprintf!(
                msec_str,
                32,
                "%ld.%03d",
                secs.wrapping_mul(1000).wrapping_add(msecs as c_long),
                usecs % 1000
            );
            if (exceeded_duration || in_sample || xact_is_sampled) && !was_logged {
                return 2;
            } else {
                return 1;
            }
        }
    }

    return 0;
}

/*
 * errdetail_execute
 *
 * Add an errdetail() line showing the query referenced by an EXECUTE, if any.
 * The argument is the raw parsetree list.
 */
unsafe fn errdetail_execute(raw_parsetree_list: *mut List) -> c_int {
    let mut parsetree_item: *mut ListCell;

    foreach!(parsetree_item, raw_parsetree_list, {
        let parsetree: *mut RawStmt = lfirst_node::<RawStmt>(T_RawStmt, parsetree_item);

        if IsA((*parsetree).stmt, T_ExecuteStmt) {
            let stmt: *mut ExecuteStmt = (*parsetree).stmt as *mut ExecuteStmt;
            let pstmt: *mut PreparedStatement;

            pstmt = FetchPreparedStatement((*stmt).name, false);
            if !pstmt.is_null() {
                errdetail!("prepare: %s", (*(*pstmt).plansource).query_string);
                return 0;
            }
        }
    });

    return 0;
}

/*
 * errdetail_params
 *
 * Add an errdetail() line showing bind-parameter data, if available.
 * Note that this is only used for statement logging, so it is controlled
 * by log_parameter_max_length not log_parameter_max_length_on_error.
 */
unsafe fn errdetail_params(params: ParamListInfo) -> c_int {
    if !params.is_null() && (*params).numParams > 0 && log_parameter_max_length != 0 {
        let str: *mut c_char;

        str = BuildParamLogString(params, null_mut(), log_parameter_max_length);
        if !str.is_null() && *str != b'\0' as c_char {
            errdetail!("Parameters: %s", str);
        }
    }

    return 0;
}

/*
 * errdetail_recovery_conflict
 *
 * Add an errdetail() line showing conflict source.
 */
unsafe fn errdetail_recovery_conflict(reason: RecoveryConflictReason) -> c_int {
    match reason {
        RECOVERY_CONFLICT_BUFFERPIN => {
            errdetail!("User was holding shared buffer pin for too long.");
        }
        RECOVERY_CONFLICT_LOCK => {
            errdetail!("User was holding a relation lock for too long.");
        }
        RECOVERY_CONFLICT_TABLESPACE => {
            errdetail!("User was or might have been using tablespace that must be dropped.");
        }
        RECOVERY_CONFLICT_SNAPSHOT => {
            errdetail!("User query might have needed to see row versions that must be removed.");
        }
        RECOVERY_CONFLICT_LOGICALSLOT => {
            errdetail!("User was using a logical replication slot that must be invalidated.");
        }
        RECOVERY_CONFLICT_STARTUP_DEADLOCK => {
            errdetail!("User transaction caused deadlock with recovery.");
        }
        RECOVERY_CONFLICT_BUFFERPIN_DEADLOCK => {
            errdetail!("User transaction caused buffer deadlock with recovery.");
        }
        RECOVERY_CONFLICT_DATABASE => {
            errdetail!("User was connected to a database that must be dropped.");
        }
        /* the C switch has no default: any other value does nothing */
        _ => {}
    }

    return 0;
}

/*
 * bind_param_error_callback
 *
 * Error context callback used while parsing parameters in a Bind message
 */
unsafe extern "C" fn bind_param_error_callback(arg: *mut c_void) {
    let data: *mut BindParamCbData = arg as *mut BindParamCbData;
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let quotedval: *mut c_char;

    if (*data).paramno < 0 {
        return;
    }

    /* If we have a textual value, quote it, and trim if necessary */
    if !(*data).paramval.is_null() {
        initStringInfo(buf.as_mut_ptr());
        appendStringInfoStringQuoted(
            buf.as_mut_ptr(),
            (*data).paramval,
            log_parameter_max_length_on_error,
        );
        quotedval = (*buf.as_mut_ptr()).data;
    } else {
        quotedval = null_mut();
    }

    if !(*data).portalName.is_null() && *(*data).portalName != b'\0' as c_char {
        if !quotedval.is_null() {
            errcontext!(
                "portal \"%s\" parameter $%d = %s",
                (*data).portalName,
                (*data).paramno + 1,
                quotedval
            );
        } else {
            errcontext!(
                "portal \"%s\" parameter $%d",
                (*data).portalName,
                (*data).paramno + 1
            );
        }
    } else {
        if !quotedval.is_null() {
            errcontext!(
                "unnamed portal parameter $%d = %s",
                (*data).paramno + 1,
                quotedval
            );
        } else {
            errcontext!("unnamed portal parameter $%d", (*data).paramno + 1);
        }
    }

    if !quotedval.is_null() {
        pfree(quotedval as *mut c_void);
    }
}

/*
 * exec_describe_statement_message
 *
 * Process a "Describe" message for a prepared statement
 */
/* inlined into PostgresMain in the C object, but not here: inlined, it
 * deepens the frame under exec_simple_query (stack depth, see pg2 report) */
#[inline(never)]
unsafe fn exec_describe_statement_message(stmt_name: *const c_char) {
    pg_func!(exec_describe_statement_message);
    let psrc: *mut CachedPlanSource;

    /*
     * Start up a transaction command. (Note that this will normally change
     * current memory context.) Nothing happens if we are already in one.
     */
    start_xact_command();

    /* Switch back to message context */
    MemoryContextSwitchTo(MessageContext);

    /* Find prepared statement */
    if *stmt_name != b'\0' as c_char {
        let pstmt: *mut PreparedStatement;

        pstmt = FetchPreparedStatement(stmt_name, true);
        psrc = (*pstmt).plansource;
    } else {
        /* special-case the unnamed statement */
        psrc = unnamed_stmt_psrc;
        if psrc.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_PSTATEMENT),
                errmsg!("unnamed prepared statement does not exist")
            );
        }
    }

    /* Prepared statements shouldn't have changeable result descs */
    Assert!((*psrc).fixed_result);

    /*
     * If we are in aborted transaction state, we can't run
     * SendRowDescriptionMessage(), because that needs catalog accesses.
     * Hence, refuse to Describe statements that return data.  (We shouldn't
     * just refuse all Describes, since that might break the ability of some
     * clients to issue COMMIT or ROLLBACK commands, if they use code that
     * blindly Describes whatever it does.)  We can Describe parameters
     * without doing anything dangerous, so we don't restrict that.
     */
    if IsAbortedTransactionBlockState() && !(*psrc).resultDesc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_IN_FAILED_SQL_TRANSACTION),
            errmsg!(
                "current transaction is aborted, commands ignored until end of transaction block"
            )
        );
    }

    if whereToSendOutput != DestRemote {
        return; /* can't actually do anything... */
    }

    /*
     * First describe the parameters...
     */
    pq_beginmessage_reuse(
        &raw mut row_description_buf,
        PqMsg_ParameterDescription as c_char,
    );
    pq_sendint16(&raw mut row_description_buf, (*psrc).num_params as uint16);

    let mut i: c_int = 0;
    while i < (*psrc).num_params {
        let ptype: Oid = *(*psrc).param_types.offset(i as isize);

        pq_sendint32(&raw mut row_description_buf, ptype as c_int as uint32);
        i += 1;
    }
    pq_endmessage_reuse(&raw mut row_description_buf);

    /*
     * Next send RowDescription or NoData to describe the result...
     */
    if !(*psrc).resultDesc.is_null() {
        let tlist: *mut List;

        /* Get the plan's primary targetlist */
        tlist = CachedPlanGetTargetList(psrc, null_mut());

        SendRowDescriptionMessage(
            &raw mut row_description_buf,
            (*psrc).resultDesc,
            tlist,
            null_mut(),
        );
    } else {
        pq_putemptymessage(PqMsg_NoData as c_char);
    }
}

/*
 * exec_describe_portal_message
 *
 * Process a "Describe" message for a portal
 */
/* inlined into PostgresMain in the C object, but not here: inlined, it
 * deepens the frame under exec_simple_query (stack depth, see pg2 report) */
#[inline(never)]
unsafe fn exec_describe_portal_message(portal_name: *const c_char) {
    pg_func!(exec_describe_portal_message);
    let portal: Portal;

    /*
     * Start up a transaction command. (Note that this will normally change
     * current memory context.) Nothing happens if we are already in one.
     */
    start_xact_command();

    /* Switch back to message context */
    MemoryContextSwitchTo(MessageContext);

    portal = GetPortalByName(portal_name);
    if !PortalIsValid(portal) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_CURSOR),
            errmsg!("portal \"%s\" does not exist", portal_name)
        );
    }

    /*
     * If we are in aborted transaction state, we can't run
     * SendRowDescriptionMessage(), because that needs catalog accesses.
     * Hence, refuse to Describe portals that return data.  (We shouldn't just
     * refuse all Describes, since that might break the ability of some
     * clients to issue COMMIT or ROLLBACK commands, if they use code that
     * blindly Describes whatever it does.)
     */
    if IsAbortedTransactionBlockState() && !(*portal).tupDesc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_IN_FAILED_SQL_TRANSACTION),
            errmsg!(
                "current transaction is aborted, commands ignored until end of transaction block"
            )
        );
    }

    if whereToSendOutput != DestRemote {
        return; /* can't actually do anything... */
    }

    if !(*portal).tupDesc.is_null() {
        SendRowDescriptionMessage(
            &raw mut row_description_buf,
            (*portal).tupDesc,
            FetchPortalTargetList(portal),
            (*portal).formats,
        );
    } else {
        pq_putemptymessage(PqMsg_NoData as c_char);
    }
}

/*
 * Convenience routines for starting/committing a single command.
 */
/* a function of its own in the C object, called by PostgresMain */
#[inline(never)]
unsafe fn start_xact_command() {
    if !xact_started {
        StartTransactionCommand();

        xact_started = true;
    } else if (MyXactFlags as c_uint & XACT_FLAGS_PIPELINING) != 0 {
        /*
         * When the first Execute message is completed, following commands
         * will be done in an implicit transaction block created via
         * pipelining. The transaction state needs to be updated to an
         * implicit block if we're not already in a transaction block (like
         * one started by an explicit BEGIN).
         */
        BeginImplicitTransactionBlock();
    }

    /*
     * Start statement timeout if necessary.  Note that this'll intentionally
     * not reset the clock on an already started timeout, to avoid the timing
     * overhead when start_xact_command() is invoked repeatedly, without an
     * interceding finish_xact_command() (e.g. parse/bind/execute).  If that's
     * not desired, the timeout has to be disabled explicitly.
     */
    enable_statement_timeout();

    /* Start timeout for checking if the client has gone away if necessary. */
    if client_connection_check_interval > 0
        && IsUnderPostmaster
        && !MyProcPort.is_null()
        && !get_timeout_active(CLIENT_CONNECTION_CHECK_TIMEOUT)
    {
        enable_timeout_after(
            CLIENT_CONNECTION_CHECK_TIMEOUT,
            client_connection_check_interval,
        );
    }
}

/* inlined into PostgresMain in the C object; kept so for its stack use */
#[inline(always)]
unsafe fn finish_xact_command() {
    /* cancel active statement timeout after each command */
    disable_statement_timeout();

    if xact_started {
        CommitTransactionCommand();

        #[cfg(MEMORY_CONTEXT_CHECKING)]
        {
            /* Check all memory contexts that weren't freed during commit */
            /* (those that were, were checked before being deleted) */
            MemoryContextCheck(TopMemoryContext);
        }

        #[cfg(SHOW_MEMORY_STATS)]
        {
            /* Print mem stats after each commit for leak tracking */
            MemoryContextStats(TopMemoryContext);
        }

        xact_started = false;
    }
}

/*
 * Convenience routines for checking whether a statement is one of the
 * ones that we allow in transaction-aborted state.
 */

/* Test a bare parsetree */
unsafe fn IsTransactionExitStmt(parsetree: *mut Node) -> bool {
    if !parsetree.is_null() && IsA(parsetree, T_TransactionStmt) {
        let stmt: *mut TransactionStmt = parsetree as *mut TransactionStmt;

        if (*stmt).kind == TRANS_STMT_COMMIT
            || (*stmt).kind == TRANS_STMT_PREPARE
            || (*stmt).kind == TRANS_STMT_ROLLBACK
            || (*stmt).kind == TRANS_STMT_ROLLBACK_TO
        {
            return true;
        }
    }
    return false;
}

/* Test a list that contains PlannedStmt nodes */
unsafe fn IsTransactionExitStmtList(pstmts: *mut List) -> bool {
    if list_length(pstmts) == 1 {
        let pstmt: *mut PlannedStmt = linitial_node::<PlannedStmt>(T_PlannedStmt, pstmts);

        if (*pstmt).commandType == CMD_UTILITY && IsTransactionExitStmt((*pstmt).utilityStmt) {
            return true;
        }
    }
    return false;
}

/* Test a list that contains PlannedStmt nodes */
unsafe fn IsTransactionStmtList(pstmts: *mut List) -> bool {
    if list_length(pstmts) == 1 {
        let pstmt: *mut PlannedStmt = linitial_node::<PlannedStmt>(T_PlannedStmt, pstmts);

        if (*pstmt).commandType == CMD_UTILITY && IsA((*pstmt).utilityStmt, T_TransactionStmt) {
            return true;
        }
    }
    return false;
}

/* Release any existing unnamed prepared statement */
/* inlined into PostgresMain in the C object; kept so for its stack use */
#[inline(always)]
unsafe fn drop_unnamed_stmt() {
    /* paranoia to avoid a dangling pointer in case of error */
    if !unnamed_stmt_psrc.is_null() {
        let psrc: *mut CachedPlanSource = unnamed_stmt_psrc;

        unnamed_stmt_psrc = null_mut();
        DropCachedPlan(psrc);
    }
}

/* --------------------------------
 *		signal handler routines used in PostgresMain()
 * --------------------------------
 */

/*
 * quickdie() occurs when signaled SIGQUIT by the postmaster.
 *
 * Either some backend has bought the farm, or we've been told to shut down
 * "immediately"; so we need to stop what we're doing and exit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quickdie(_postgres_signal_arg: c_int, _pg_siginfo: *const pg_signal_info) {
    pg_func!(quickdie);

    sigaddset(&raw mut BlockSig, SIGQUIT); /* prevent nested calls */
    sigprocmask(SIG_SETMASK, &raw const BlockSig, null_mut());

    /*
     * Prevent interrupts while exiting; though we just blocked signals that
     * would queue new interrupts, one may have been pending.  We don't want a
     * quickdie() downgraded to a mere query cancel.
     */
    HOLD_INTERRUPTS();

    /*
     * If we're aborting out of client auth, don't risk trying to send
     * anything to the client; we will likely violate the protocol, not to
     * mention that we may have interrupted the guts of OpenSSL or some
     * authentication library.
     */
    if ClientAuthInProgress && whereToSendOutput == DestRemote {
        whereToSendOutput = DestNone;
    }

    /*
     * Notify the client before exiting, to give a clue on what happened.
     *
     * It's dubious to call ereport() from a signal handler.  It is certainly
     * not async-signal safe.  But it seems better to try, than to disconnect
     * abruptly and leave the client wondering what happened.  It's remotely
     * possible that we crash or hang while trying to send the message, but
     * receiving a SIGQUIT is a sign that something has already gone badly
     * wrong, so there's not much to lose.  Assuming the postmaster is still
     * running, it will SIGKILL us soon if we get stuck for some reason.
     *
     * One thing we can do to make this a tad safer is to clear the error
     * context stack, so that context callbacks are not called.  That's a lot
     * less code that could be reached here, and the context info is unlikely
     * to be very relevant to a SIGQUIT report anyway.
     */
    error_context_stack = null_mut();

    /*
     * When responding to a postmaster-issued signal, we send the message only
     * to the client; sending to the server log just creates log spam, plus
     * it's more code that we need to hope will work in a signal handler.
     *
     * Ideally these should be ereport(FATAL), but then we'd not get control
     * back to force the correct type of process exit.
     */
    match GetQuitSignalReason() {
        PMQUIT_NOT_SENT => {
            /* Hmm, SIGQUIT arrived out of the blue */
            ereport!(
                WARNING as c_int,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("terminating connection because of unexpected SIGQUIT signal")
            );
        }
        PMQUIT_FOR_CRASH => {
            /* A crash-and-restart cycle is in progress */
            ereport!(
                WARNING_CLIENT_ONLY as c_int,
                errcode(ERRCODE_CRASH_SHUTDOWN),
                errmsg!("terminating connection because of crash of another server process"),
                errdetail!(
                    "The postmaster has commanded this server process to roll back the current transaction and exit, because another server process exited abnormally and possibly corrupted shared memory."
                ),
                errhint!(
                    "In a moment you should be able to reconnect to the database and repeat your command."
                )
            );
        }
        PMQUIT_FOR_STOP => {
            /* Immediate-mode stop */
            ereport!(
                WARNING_CLIENT_ONLY as c_int,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("terminating connection due to immediate shutdown command")
            );
        }
        _ => {}
    }

    /*
     * We DO NOT want to run proc_exit() or atexit() callbacks -- we're here
     * because shared memory may be corrupted, so we don't want to try to
     * clean up our transaction.  Just nail the windows shut and get out of
     * town.  The callbacks wouldn't be safe to run from a signal handler,
     * anyway.
     *
     * Note we do _exit(2) not _exit(0).  This is to force the postmaster into
     * a system reset cycle if someone sends a manual SIGQUIT to a random
     * backend.  This is necessary precisely because we don't clean up our
     * shared memory state.  (The "dead man switch" mechanism in pmsignal.c
     * should ensure the postmaster sees this as a crash, too, but no harm in
     * being doubly sure.)
     */
    _exit(2);
}

/*
 * Shutdown signal from postmaster: abort transaction and exit
 * at soonest convenient time
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn die(_postgres_signal_arg: c_int, pg_siginfo: *const pg_signal_info) {
    /* Don't joggle the elbow of proc_exit */
    if !proc_exit_inprogress {
        /* InterruptPending and ProcDiePending are volatile sig_atomic_t */
        write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
        write_volatile(&raw mut ProcDiePending, true as sig_atomic_t);

        /*
         * Record who sent the signal.  Will be 0 on platforms without
         * SA_SIGINFO, which is fine -- ProcessInterrupts() checks for that.
         * Only set on the first SIGTERM so we report the original sender.
         */
        /* ProcDieSenderPid and ProcDieSenderUid are volatile int */
        if read_volatile(&raw const ProcDieSenderPid) == 0 {
            write_volatile(&raw mut ProcDieSenderPid, (*pg_siginfo).pid as c_int);
            write_volatile(&raw mut ProcDieSenderUid, (*pg_siginfo).uid as c_int);
        }
    }

    /* for the cumulative stats system */
    pgStatSessionEndCause = DISCONNECT_KILLED;

    /* If we're still here, waken anything waiting on the process latch */
    SetLatch(MyLatch);

    /*
     * If we're in single user mode, we want to quit immediately - we can't
     * rely on latches as they wouldn't work when stdin/stdout is a file.
     * Rather ugly, but it's unlikely to be worthwhile to invest much more
     * effort just for the benefit of single user mode.
     */
    if DoingCommandRead && whereToSendOutput != DestRemote {
        ProcessInterrupts();
    }
}

/*
 * Query-cancel signal from postmaster: abort current transaction
 * at soonest convenient time
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StatementCancelHandler(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    /*
     * Don't joggle the elbow of proc_exit
     */
    if !proc_exit_inprogress {
        /* InterruptPending and QueryCancelPending are volatile sig_atomic_t */
        write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
        write_volatile(&raw mut QueryCancelPending, true as sig_atomic_t);
    }

    /* If we're still here, waken anything waiting on the process latch */
    SetLatch(MyLatch);
}

/* signal handler for floating point exception */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FloatExceptionHandler(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    pg_func!(FloatExceptionHandler);

    /* We're not returning, so no need to save errno */
    ereport!(
        ERROR,
        errcode(ERRCODE_FLOATING_POINT_EXCEPTION),
        errmsg!("floating-point exception"),
        errdetail!(
            "An invalid floating-point operation was signaled. This probably means an out-of-range result or an invalid operation, such as division by zero."
        )
    );
}

/*
 * Tell the next CHECK_FOR_INTERRUPTS() to process recovery conflicts.  Runs
 * in a SIGUSR1 handler.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleRecoveryConflictInterrupt() {
    if pg_atomic_read_u32(&raw mut (*MyProc).pendingRecoveryConflicts) != 0 {
        /* InterruptPending is volatile sig_atomic_t */
        write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
    }
    /* latch will be set by procsignal_sigusr1_handler */
}

/*
 * Check one individual conflict reason.
 */
unsafe fn ProcessRecoveryConflictInterrupt(reason: RecoveryConflictReason) {
    pg_func!(ProcessRecoveryConflictInterrupt);

    match reason {
        RECOVERY_CONFLICT_STARTUP_DEADLOCK => {
            /*
             * The startup process is waiting on a lock held by us, and has
             * requested us to check if it is a deadlock (i.e. the deadlock
             * timeout expired).
             *
             * If we aren't waiting for a lock we can never deadlock.
             */
            if GetAwaitedLock().is_null() {
                return;
            }

            /* Set the flag so that ProcSleep() will check for deadlocks. */
            CheckDeadLockAlert();
            return;
        }

        RECOVERY_CONFLICT_BUFFERPIN_DEADLOCK => {
            /*
             * The startup process is waiting on a buffer pin, and has
             * requested us to check if there is a deadlock involving the pin.
             *
             * If we're not waiting on a lock, there can be no deadlock.
             */
            if GetAwaitedLock().is_null() {
                return;
            }

            /*
             * If we're not holding the buffer pin, also no deadlock. (The
             * startup process doesn't know who's holding the pin, and sends
             * this signal to *all* backends, so this is the common case.)
             */
            if !HoldingBufferPinThatDelaysRecovery() {
                return;
            }

            /*
             * Otherwise, we probably have a deadlock.  Unfortunately the
             * normal deadlock detector doesn't know about buffer pins, so we
             * cannot perform comprehensively deadlock check.  Instead, we
             * just assume that it is a deadlock if the above two conditions
             * are met.  In principle this can lead to false positives, but
             * it's rare in practice because sessions in a hot standby server
             * rarely hold locks that can block other backends.
             */
            report_recovery_conflict(reason);
            return;
        }

        RECOVERY_CONFLICT_BUFFERPIN => {
            /*
             * Someone is holding a buffer pin that the startup process is
             * waiting for, and it got tired of waiting.  If that's us, error
             * out to release the pin.
             */
            if !HoldingBufferPinThatDelaysRecovery() {
                return;
            }

            report_recovery_conflict(reason);
            return;
        }

        RECOVERY_CONFLICT_LOCK | RECOVERY_CONFLICT_TABLESPACE | RECOVERY_CONFLICT_SNAPSHOT => {
            /*
             * If we aren't in a transaction any longer then ignore.
             */
            if !IsTransactionOrTransactionBlock() {
                return;
            }

            report_recovery_conflict(reason);
            return;
        }

        RECOVERY_CONFLICT_LOGICALSLOT => {
            report_recovery_conflict(reason);
            return;
        }

        RECOVERY_CONFLICT_DATABASE => {
            /* The database is being dropped; terminate the session */
            report_recovery_conflict(reason);
            return;
        }

        /* the C's switch has no default */
        _ => {}
    }
    elog!(FATAL, "unrecognized conflict mode: %d", reason as c_int);
}

/*
 * This transaction or session is conflicting with recovery and needs to be
 * killed.  Roll back the transaction, if that's sufficient, or terminate the
 * connection, or do nothing if we're already in an aborted state.
 */
unsafe fn report_recovery_conflict(reason: RecoveryConflictReason) {
    pg_func!(report_recovery_conflict);
    let fatal: bool;

    if reason == RECOVERY_CONFLICT_DATABASE {
        /* note: no hint about reconnecting, and different errcode */
        pgstat_report_recovery_conflict(reason as c_int);
        ereport!(
            FATAL,
            errcode(ERRCODE_DATABASE_DROPPED),
            errmsg!("terminating connection due to conflict with recovery"),
            errdetail_recovery_conflict(reason)
        );
    }
    if reason == RECOVERY_CONFLICT_LOGICALSLOT {
        /*
         * RECOVERY_CONFLICT_LOGICALSLOT is a special case that always throws
         * an ERROR (ie never promotes to FATAL), though it still has to
         * respect QueryCancelHoldoffCount, so it shares this code path.
         * Logical decoding slots are only acquired while performing logical
         * decoding.  During logical decoding no user controlled code is run.
         * During [sub]transaction abort, the slot is released.  Therefore
         * user controlled code cannot intercept an error before the
         * replication slot is released.
         */
        fatal = false;
    } else {
        fatal = IsSubTransaction();
    }

    /*
     * If we're not in a subtransaction then we are OK to throw an ERROR to
     * resolve the conflict.
     *
     * XXX other times that we can throw just an ERROR *may* be
     * RECOVERY_CONFLICT_LOCK if no locks are held in parent transactions
     *
     * RECOVERY_CONFLICT_SNAPSHOT if no snapshots are held by parent
     * transactions and the transaction is not transaction-snapshot mode
     *
     * RECOVERY_CONFLICT_TABLESPACE if no temp files or cursors open in parent
     * transactions
     */
    if !fatal {
        /*
         * If we already aborted then we no longer need to cancel.  We do this
         * here since we do not wish to ignore aborted subtransactions, which
         * must cause FATAL, currently.
         */
        if IsAbortedTransactionBlockState() {
            return;
        }

        /*
         * If a recovery conflict happens while we are waiting for input from
         * the client, the client is presumably just sitting idle in a
         * transaction, preventing recovery from making progress.  We'll drop
         * through to the FATAL case below to dislodge it, in that case.
         */
        if !DoingCommandRead {
            /* Avoid losing sync in the FE/BE protocol. */
            /* QueryCancelHoldoffCount is volatile uint32 */
            if read_volatile(&raw const QueryCancelHoldoffCount) != 0 {
                /*
                 * Re-arm and defer this interrupt until later.  See similar
                 * code in ProcessInterrupts().
                 */
                /* (1 << reason) is an int, converted to uint32 */
                pg_atomic_fetch_or_u32(
                    &raw mut (*MyProc).pendingRecoveryConflicts,
                    (1 << reason) as uint32,
                );
                write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
                return;
            }

            /*
             * We are cleared to throw an ERROR.  Either it's the logical slot
             * case, or we have a top-level transaction that we can abort and
             * a conflict that isn't inherently non-retryable.
             */
            LockErrorCleanup();
            pgstat_report_recovery_conflict(reason as c_int);
            ereport!(
                ERROR,
                errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
                errmsg!("canceling statement due to conflict with recovery"),
                errdetail_recovery_conflict(reason)
            );
        }
    }

    /*
     * We couldn't resolve the conflict with ERROR, so terminate the whole
     * session.
     */
    pgstat_report_recovery_conflict(reason as c_int);
    ereport!(
        FATAL,
        errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
        errmsg!("terminating connection due to conflict with recovery"),
        errdetail_recovery_conflict(reason),
        errhint!(
            "In a moment you should be able to reconnect to the database and repeat your command."
        )
    );
}

/*
 * Check each possible recovery conflict reason.
 */
unsafe fn ProcessRecoveryConflictInterrupts() {
    let pending: uint32;

    /*
     * We don't need to worry about joggling the elbow of proc_exit, because
     * proc_exit_prepare() holds interrupts, so ProcessInterrupts() won't call
     * us.
     */
    Assert!(!proc_exit_inprogress);
    Assert!(read_volatile(&raw const InterruptHoldoffCount) == 0);

    /* Are any recovery conflict pending? */
    pending = pg_atomic_read_membarrier_u32(&raw mut (*MyProc).pendingRecoveryConflicts);
    if pending == 0 {
        return;
    }

    /*
     * Check the conflicts one by one, clearing each flag only before
     * processing the particular conflict.  This ensures that if multiple
     * conflicts are pending, we come back here to process the remaining
     * conflicts, if an error is thrown during processing one of them.
     */
    let mut reason: RecoveryConflictReason = 0;
    while reason < NUM_RECOVERY_CONFLICT_REASONS as RecoveryConflictReason {
        /* (1 << reason) is an int, converted to uint32 in both places */
        if (pending & (1 << reason) as uint32) != 0 {
            /* clear the flag */
            pg_atomic_fetch_and_u32(
                &raw mut (*MyProc).pendingRecoveryConflicts,
                !(1 << reason) as uint32,
            );

            ProcessRecoveryConflictInterrupt(reason);
        }
        reason += 1;
    }
}

/*
 * ProcessInterrupts: out-of-line portion of CHECK_FOR_INTERRUPTS() macro
 *
 * If an interrupt condition is pending, and it's safe to service it,
 * then clear the flag and accept the interrupt.  Called only when
 * InterruptPending is true.
 *
 * Note: if INTERRUPTS_CAN_BE_PROCESSED() is true, then ProcessInterrupts
 * is guaranteed to clear the InterruptPending flag before returning.
 * (This is not the same as guaranteeing that it's still clear when we
 * return; another interrupt could have arrived.  But we promise that
 * any pre-existing one will have been serviced.)
 *
 * Every flag of miscadmin.h read or written here is volatile (sig_atomic_t,
 * int or uint32), and so are ConfigReloadPending's companions
 * ParallelMessagePending, ParallelApplyMessagePending,
 * SlotSyncShutdownPending and RepackMessagePending: each access is a
 * read_volatile or write_volatile.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessInterrupts() {
    pg_func!(ProcessInterrupts);

    /* OK to accept any interrupts now? */
    if read_volatile(&raw const InterruptHoldoffCount) != 0
        || read_volatile(&raw const CritSectionCount) != 0
    {
        return;
    }
    write_volatile(&raw mut InterruptPending, false as sig_atomic_t);

    if read_volatile(&raw const ProcDiePending) != 0 {
        let sender_pid: c_int = read_volatile(&raw const ProcDieSenderPid);
        let sender_uid: c_int = read_volatile(&raw const ProcDieSenderUid);

        write_volatile(&raw mut ProcDiePending, false as sig_atomic_t);
        write_volatile(&raw mut ProcDieSenderPid, 0);
        write_volatile(&raw mut ProcDieSenderUid, 0);
        write_volatile(&raw mut QueryCancelPending, false as sig_atomic_t); /* ProcDie trumps QueryCancel */
        LockErrorCleanup();
        /* As in quickdie, don't risk sending to client during auth */
        if ClientAuthInProgress && whereToSendOutput == DestRemote {
            whereToSendOutput = DestNone;
        }
        if ClientAuthInProgress {
            ereport!(
                FATAL,
                errcode(ERRCODE_QUERY_CANCELED),
                errmsg!("canceling authentication due to timeout")
            );
        } else if AmAutoVacuumWorkerProcess() {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("terminating autovacuum process due to administrator command"),
                ERRDETAIL_SIGNAL_SENDER(sender_pid, sender_uid)
            );
        } else if IsLogicalWorker() {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("terminating logical replication worker due to administrator command"),
                ERRDETAIL_SIGNAL_SENDER(sender_pid, sender_uid)
            );
        } else if IsLogicalLauncher() {
            ereport!(
                DEBUG1 as c_int,
                errmsg_internal!("logical replication launcher shutting down"),
                ERRDETAIL_SIGNAL_SENDER(sender_pid, sender_uid)
            );

            /*
             * The logical replication launcher can be stopped at any time.
             * Use exit status 1 so the background worker is restarted.
             */
            proc_exit(1);
        } else if AmWalReceiverProcess() {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("terminating walreceiver process due to administrator command"),
                ERRDETAIL_SIGNAL_SENDER(sender_pid, sender_uid)
            );
        } else if AmBackgroundWorkerProcess() {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!(
                    "terminating background worker \"%s\" due to administrator command",
                    (&raw const (*MyBgworkerEntry).bgw_type).cast::<c_char>()
                ),
                ERRDETAIL_SIGNAL_SENDER(sender_pid, sender_uid)
            );
        } else if AmIoWorkerProcess() {
            ereport!(
                DEBUG1 as c_int,
                errmsg_internal!("io worker shutting down due to administrator command"),
                ERRDETAIL_SIGNAL_SENDER(sender_pid, sender_uid)
            );

            proc_exit(0);
        } else {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("terminating connection due to administrator command"),
                ERRDETAIL_SIGNAL_SENDER(sender_pid, sender_uid)
            );
        }
    }

    if read_volatile(&raw const CheckClientConnectionPending) != 0 {
        write_volatile(&raw mut CheckClientConnectionPending, false as sig_atomic_t);

        /*
         * Check for lost connection and re-arm, if still configured, but not
         * if we've arrived back at DoingCommandRead state.  We don't want to
         * wake up idle sessions, and they already know how to detect lost
         * connections.
         */
        if !DoingCommandRead && client_connection_check_interval > 0 {
            if !pq_check_connection() {
                write_volatile(&raw mut ClientConnectionLost, true as sig_atomic_t);
            } else {
                enable_timeout_after(
                    CLIENT_CONNECTION_CHECK_TIMEOUT,
                    client_connection_check_interval,
                );
            }
        }
    }

    if read_volatile(&raw const ClientConnectionLost) != 0 {
        write_volatile(&raw mut QueryCancelPending, false as sig_atomic_t); /* lost connection trumps QueryCancel */
        LockErrorCleanup();
        /* don't send to client, we already know the connection to be dead. */
        whereToSendOutput = DestNone;
        ereport!(
            FATAL,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!("connection to client lost")
        );
    }

    /*
     * Don't allow query cancel interrupts while reading input from the
     * client, because we might lose sync in the FE/BE protocol.  (Die
     * interrupts are OK, because we won't read any further messages from the
     * client in that case.)
     *
     * See similar logic in ProcessRecoveryConflictInterrupts().
     */
    if read_volatile(&raw const QueryCancelPending) != 0
        && read_volatile(&raw const QueryCancelHoldoffCount) != 0
    {
        /*
         * Re-arm InterruptPending so that we process the cancel request as
         * soon as we're done reading the message.  (XXX this is seriously
         * ugly: it complicates INTERRUPTS_CAN_BE_PROCESSED(), and it means we
         * can't use that macro directly as the initial test in this function,
         * meaning that this code also creates opportunities for other bugs to
         * appear.)
         */
        write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
    } else if read_volatile(&raw const QueryCancelPending) != 0 {
        let mut lock_timeout_occurred: bool;
        let stmt_timeout_occurred: bool;

        write_volatile(&raw mut QueryCancelPending, false as sig_atomic_t);

        /*
         * If LOCK_TIMEOUT and STATEMENT_TIMEOUT indicators are both set, we
         * need to clear both, so always fetch both.
         */
        lock_timeout_occurred = get_timeout_indicator(LOCK_TIMEOUT, true);
        stmt_timeout_occurred = get_timeout_indicator(STATEMENT_TIMEOUT, true);

        /*
         * If both were set, we want to report whichever timeout completed
         * earlier; this ensures consistent behavior if the machine is slow
         * enough that the second timeout triggers before we get here.  A tie
         * is arbitrarily broken in favor of reporting a lock timeout.
         */
        if lock_timeout_occurred
            && stmt_timeout_occurred
            && get_timeout_finish_time(STATEMENT_TIMEOUT) < get_timeout_finish_time(LOCK_TIMEOUT)
        {
            lock_timeout_occurred = false; /* report stmt timeout */
        }

        if lock_timeout_occurred {
            LockErrorCleanup();
            ereport!(
                ERROR,
                errcode(ERRCODE_LOCK_NOT_AVAILABLE),
                errmsg!("canceling statement due to lock timeout")
            );
        }
        if stmt_timeout_occurred {
            LockErrorCleanup();
            ereport!(
                ERROR,
                errcode(ERRCODE_QUERY_CANCELED),
                errmsg!("canceling statement due to statement timeout")
            );
        }
        if AmAutoVacuumWorkerProcess() {
            LockErrorCleanup();
            ereport!(
                ERROR,
                errcode(ERRCODE_QUERY_CANCELED),
                errmsg!("canceling autovacuum task")
            );
        }

        /*
         * If we are reading a command from the client, just ignore the cancel
         * request --- sending an extra error message won't accomplish
         * anything.  Otherwise, go ahead and throw the error.
         */
        if !DoingCommandRead {
            LockErrorCleanup();
            ereport!(
                ERROR,
                errcode(ERRCODE_QUERY_CANCELED),
                errmsg!("canceling statement due to user request")
            );
        }
    }

    if pg_atomic_read_u32(&raw mut (*MyProc).pendingRecoveryConflicts) != 0 {
        ProcessRecoveryConflictInterrupts();
    }

    if read_volatile(&raw const IdleInTransactionSessionTimeoutPending) != 0 {
        /*
         * If the GUC has been reset to zero, ignore the signal.  This is
         * important because the GUC update itself won't disable any pending
         * interrupt.  We need to unset the flag before the injection point,
         * otherwise we could loop in interrupts checking.
         */
        write_volatile(
            &raw mut IdleInTransactionSessionTimeoutPending,
            false as sig_atomic_t,
        );
        if IdleInTransactionSessionTimeout > 0 {
            INJECTION_POINT(c"idle-in-transaction-session-timeout".as_ptr(), null_mut());
            ereport!(
                FATAL,
                errcode(ERRCODE_IDLE_IN_TRANSACTION_SESSION_TIMEOUT),
                errmsg!("terminating connection due to idle-in-transaction timeout")
            );
        }
    }

    if read_volatile(&raw const TransactionTimeoutPending) != 0 {
        /* As above, ignore the signal if the GUC has been reset to zero. */
        write_volatile(&raw mut TransactionTimeoutPending, false as sig_atomic_t);
        if TransactionTimeout > 0 {
            INJECTION_POINT(c"transaction-timeout".as_ptr(), null_mut());
            ereport!(
                FATAL,
                errcode(ERRCODE_TRANSACTION_TIMEOUT),
                errmsg!("terminating connection due to transaction timeout")
            );
        }
    }

    if read_volatile(&raw const IdleSessionTimeoutPending) != 0 {
        /* As above, ignore the signal if the GUC has been reset to zero. */
        write_volatile(&raw mut IdleSessionTimeoutPending, false as sig_atomic_t);
        if IdleSessionTimeout > 0 {
            INJECTION_POINT(c"idle-session-timeout".as_ptr(), null_mut());
            ereport!(
                FATAL,
                errcode(ERRCODE_IDLE_SESSION_TIMEOUT),
                errmsg!("terminating connection due to idle-session timeout")
            );
        }
    }

    /*
     * If there are pending stats updates and we currently are truly idle
     * (matching the conditions in PostgresMain(), report stats now.
     */
    if read_volatile(&raw const IdleStatsUpdateTimeoutPending) != 0
        && DoingCommandRead
        && !IsTransactionOrTransactionBlock()
    {
        write_volatile(
            &raw mut IdleStatsUpdateTimeoutPending,
            false as sig_atomic_t,
        );
        pgstat_report_stat(true);
    }

    if read_volatile(&raw const ProcSignalBarrierPending) != 0 {
        ProcessProcSignalBarrier();
    }

    if read_volatile(&raw const ParallelMessagePending) != 0 {
        ProcessParallelMessages();
    }

    if read_volatile(&raw const LogMemoryContextPending) != 0 {
        ProcessLogMemoryContextInterrupt();
    }

    if read_volatile(&raw const ParallelApplyMessagePending) != 0 {
        ProcessParallelApplyMessages();
    }

    if read_volatile(&raw const SlotSyncShutdownPending) != 0 {
        ProcessSlotSyncMessage();
    }

    if read_volatile(&raw const RepackMessagePending) != 0 {
        ProcessRepackMessages();
    }
}

/*
 * GUC check_hook for client_connection_check_interval
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_client_connection_check_interval(
    newval: *mut c_int,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    if !WaitEventSetCanReportClosed() && *newval != 0 {
        GUC_check_errdetail!(
            "\"client_connection_check_interval\" must be set to 0 on this platform."
        );
        return false;
    }
    return true;
}

/*
 * GUC check_hook for log_parser_stats, log_planner_stats, log_executor_stats
 *
 * This function and check_log_stats interact to prevent their variables from
 * being set in a disallowed combination.  This is a hack that doesn't really
 * work right; for example it might fail while applying pg_db_role_setting
 * values even though the final state would have been acceptable.  However,
 * since these variables are legacy settings with little production usage,
 * we tolerate that.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_stage_log_stats(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    if *newval && log_statement_stats {
        GUC_check_errdetail!("Cannot enable parameter when \"log_statement_stats\" is true.");
        return false;
    }
    return true;
}

/*
 * GUC check_hook for log_statement_stats
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_log_stats(
    newval: *mut bool,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    if *newval && (log_parser_stats || log_planner_stats || log_executor_stats) {
        GUC_check_errdetail!(
            "Cannot enable \"log_statement_stats\" when \"log_parser_stats\", \"log_planner_stats\", or \"log_executor_stats\" is true."
        );
        return false;
    }
    return true;
}

/* GUC assign hook for transaction_timeout */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_transaction_timeout(newval: c_int, extra: *mut c_void) {
    if IsTransactionState() {
        /*
         * If transaction_timeout GUC has changed within the transaction block
         * enable or disable the timer correspondingly.
         */
        if newval > 0 && !get_timeout_active(TRANSACTION_TIMEOUT) {
            enable_timeout_after(TRANSACTION_TIMEOUT, newval);
        } else if newval <= 0 && get_timeout_active(TRANSACTION_TIMEOUT) {
            disable_timeout(TRANSACTION_TIMEOUT, false);
        }
    }
}

/*
 * GUC check_hook for restrict_nonsystem_relation_kind
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_restrict_nonsystem_relation_kind(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let rawstring: *mut c_char;
    /* uninitialized in the C; SplitIdentifierString sets it */
    let mut elemlist: *mut List = NIL;
    let mut l: *mut ListCell;
    let mut flags: c_int = 0;

    /* Need a modifiable copy of string */
    rawstring = pstrdup(*newval);

    if !SplitIdentifierString(rawstring, b',' as c_char, &raw mut elemlist) {
        /* syntax error in list */
        GUC_check_errdetail!("List syntax is invalid.");
        pfree(rawstring as *mut c_void);
        list_free(elemlist);
        return false;
    }

    foreach!(l, elemlist, {
        let tok: *mut c_char = *lfirst(l) as *mut c_char;

        if pg_strcasecmp(tok, c"view".as_ptr()) == 0 {
            flags |= RESTRICT_RELKIND_VIEW;
        } else if pg_strcasecmp(tok, c"foreign-table".as_ptr()) == 0 {
            flags |= RESTRICT_RELKIND_FOREIGN_TABLE;
        } else {
            GUC_check_errdetail!("Unrecognized key word: \"%s\".", tok);
            pfree(rawstring as *mut c_void);
            list_free(elemlist);
            return false;
        }
    });

    pfree(rawstring as *mut c_void);
    list_free(elemlist);

    /* Save the flags in *extra, for use by the assign function */
    *extra = guc_malloc(LOG, size_of::<c_int>());
    if (*extra).is_null() {
        return false;
    }
    *(*extra as *mut c_int) = flags;

    return true;
}

/*
 * GUC assign_hook for restrict_nonsystem_relation_kind
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_restrict_nonsystem_relation_kind(
    newval: *const c_char,
    extra: *mut c_void,
) {
    let flags: *mut c_int = extra as *mut c_int;

    restrict_nonsystem_relation_kind = *flags;
}

/*
 * set_debug_options --- apply "-d N" command line option
 *
 * -d is not quite the same as setting log_min_messages because it enables
 * other output options.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_debug_options(
    debug_flag: c_int,
    context: GucContext,
    source: GucSource,
) {
    if debug_flag > 0 {
        /* uninitialized in the C; sprintf fills it */
        let mut debugstr: [c_char; 64] = [0; 64];

        sprintf!((&raw mut debugstr).cast::<c_char>(), "debug%d", debug_flag);
        SetConfigOption(
            c"log_min_messages".as_ptr(),
            (&raw const debugstr).cast::<c_char>(),
            context,
            source,
        );
    } else {
        SetConfigOption(
            c"log_min_messages".as_ptr(),
            c"notice".as_ptr(),
            context,
            source,
        );
    }

    if debug_flag >= 1 && context == PGC_POSTMASTER {
        SetConfigOption(
            c"log_connections".as_ptr(),
            c"all".as_ptr(),
            context,
            source,
        );
        SetConfigOption(
            c"log_disconnections".as_ptr(),
            c"true".as_ptr(),
            context,
            source,
        );
    }
    if debug_flag >= 2 {
        SetConfigOption(c"log_statement".as_ptr(), c"all".as_ptr(), context, source);
    }
    if debug_flag >= 3 {
        SetConfigOption(
            c"debug_print_raw_parse".as_ptr(),
            c"true".as_ptr(),
            context,
            source,
        );
        SetConfigOption(
            c"debug_print_parse".as_ptr(),
            c"true".as_ptr(),
            context,
            source,
        );
    }
    if debug_flag >= 4 {
        SetConfigOption(
            c"debug_print_plan".as_ptr(),
            c"true".as_ptr(),
            context,
            source,
        );
    }
    if debug_flag >= 5 {
        SetConfigOption(
            c"debug_print_rewritten".as_ptr(),
            c"true".as_ptr(),
            context,
            source,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_plan_disabling_options(
    arg: *const c_char,
    context: GucContext,
    source: GucSource,
) -> bool {
    let mut tmp: *const c_char = null();

    match *arg {
        x if x == b's' as c_char => {
            /* seqscan */
            tmp = c"enable_seqscan".as_ptr();
        }
        x if x == b'i' as c_char => {
            /* indexscan */
            tmp = c"enable_indexscan".as_ptr();
        }
        x if x == b'o' as c_char => {
            /* indexonlyscan */
            tmp = c"enable_indexonlyscan".as_ptr();
        }
        x if x == b'b' as c_char => {
            /* bitmapscan */
            tmp = c"enable_bitmapscan".as_ptr();
        }
        x if x == b't' as c_char => {
            /* tidscan */
            tmp = c"enable_tidscan".as_ptr();
        }
        x if x == b'n' as c_char => {
            /* nestloop */
            tmp = c"enable_nestloop".as_ptr();
        }
        x if x == b'm' as c_char => {
            /* mergejoin */
            tmp = c"enable_mergejoin".as_ptr();
        }
        x if x == b'h' as c_char => {
            /* hashjoin */
            tmp = c"enable_hashjoin".as_ptr();
        }
        /* the C's switch has no default */
        _ => {}
    }
    if !tmp.is_null() {
        SetConfigOption(tmp, c"false".as_ptr(), context, source);
        return true;
    } else {
        return false;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_stats_option_name(arg: *const c_char) -> *const c_char {
    match *arg {
        x if x == b'p' as c_char => {
            if *arg.offset(1) == b'a' as c_char {
                /* "parser" */
                return c"log_parser_stats".as_ptr();
            } else if *arg.offset(1) == b'l' as c_char {
                /* "planner" */
                return c"log_planner_stats".as_ptr();
            }
        }

        x if x == b'e' as c_char => {
            /* "executor" */
            return c"log_executor_stats".as_ptr();
            /* break; (unreachable in the C too) */
        }
        /* the C's switch has no default */
        _ => {}
    }

    return null();
}

/* ----------------------------------------------------------------
 * process_postgres_switches
 *	   Parse command line arguments for backends
 *
 * This is called twice, once for the "secure" options coming from the
 * postmaster or command line, and once for the "insecure" options coming
 * from the client's startup packet.  The latter have the same syntax but
 * may be restricted in what they can do.
 *
 * argv[0] is ignored in either case (it's assumed to be the program name).
 *
 * ctx is PGC_POSTMASTER for secure options, PGC_BACKEND for insecure options
 * coming from the client, or PGC_SU_BACKEND for insecure options coming from
 * a superuser client.
 *
 * If a database name is present in the command line arguments, it's
 * returned into *dbname (this is allowed only if *dbname is initially NULL).
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn process_postgres_switches(
    mut argc: c_int,
    mut argv: *mut *mut c_char,
    ctx: GucContext,
    dbname: *mut *const c_char,
) {
    pg_func!(process_postgres_switches);
    let secure: bool = ctx == PGC_POSTMASTER;
    let mut errs: c_int = 0;
    let gucsource: GucSource;
    let mut flag: c_int;
    /* uninitialized in the C; pg_getopt_start() fills it in */
    let mut optctx: pg_getopt_ctx = zeroed();

    if secure {
        gucsource = PGC_S_ARGV; /* switches came from command line */

        /* Ignore the initial --single argument, if present */
        if argc > 1 && strcmp(*argv.offset(1), c"--single".as_ptr()) == 0 {
            argv = argv.offset(1);
            argc -= 1;
        }
    } else {
        gucsource = PGC_S_CLIENT; /* switches came from client */
    }

    /*
     * Parse command-line options.  CAUTION: keep this in sync with
     * postmaster/postmaster.c (the option sets should not conflict) and with
     * the common help() function in main/main.c.
     */
    pg_getopt_start(
        &raw mut optctx,
        argc,
        argv,
        c"B:bC:c:D:d:EeFf:h:ijk:lN:nOPp:r:S:sTt:v:W:-:".as_ptr(),
    );

    /*
     * Turn this off because it's either printed to stderr and not the log
     * where we'd want it, or argv[0] is now "--single", which would make for
     * a weird error message.  We print our own error message below.
     */
    optctx.opterr = 0;

    /* while ((flag = pg_getopt_next(&optctx)) != -1) */
    loop {
        flag = pg_getopt_next(&raw mut optctx);
        if flag == -1 {
            break;
        }

        match flag {
            x if x == b'B' as c_int => {
                SetConfigOption(c"shared_buffers".as_ptr(), optctx.optarg, ctx, gucsource);
            }

            x if x == b'b' as c_int => {
                /* Undocumented flag used for binary upgrades */
                if secure {
                    IsBinaryUpgrade = true;
                }
            }

            x if x == b'C' as c_int => { /* ignored for consistency with the postmaster */ }

            /* case '-': falls through to case 'c' */
            x if x == b'-' as c_int || x == b'c' as c_int => {
                if x == b'-' as c_int {
                    /*
                     * Error if the user misplaced a special must-be-first option
                     * for dispatching to a subprogram.  parse_dispatch_option()
                     * returns DISPATCH_POSTMASTER if it doesn't find a match, so
                     * error for anything else.
                     */
                    if parse_dispatch_option(optctx.optarg) != DISPATCH_POSTMASTER {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!("--%s must be first argument", optctx.optarg)
                        );
                    }

                    /* pg_fallthrough; */
                }
                {
                    /* uninitialized in the C; ParseLongOption sets both */
                    let mut name: *mut c_char = null_mut();
                    let mut value: *mut c_char = null_mut();

                    ParseLongOption(optctx.optarg, &raw mut name, &raw mut value);
                    if value.is_null() {
                        if flag == b'-' as c_int {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SYNTAX_ERROR),
                                errmsg!("--%s requires a value", optctx.optarg)
                            );
                        } else {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SYNTAX_ERROR),
                                errmsg!("-c %s requires a value", optctx.optarg)
                            );
                        }
                    }
                    SetConfigOption(name, value, ctx, gucsource);
                    pfree(name as *mut c_void);
                    pfree(value as *mut c_void);
                }
            }

            x if x == b'D' as c_int => {
                if secure {
                    userDoption = strdup(optctx.optarg);
                }
            }

            x if x == b'd' as c_int => {
                set_debug_options(atoi(optctx.optarg), ctx, gucsource);
            }

            x if x == b'E' as c_int => {
                if secure {
                    EchoQuery = true;
                }
            }

            x if x == b'e' as c_int => {
                SetConfigOption(c"datestyle".as_ptr(), c"euro".as_ptr(), ctx, gucsource);
            }

            x if x == b'F' as c_int => {
                SetConfigOption(c"fsync".as_ptr(), c"false".as_ptr(), ctx, gucsource);
            }

            x if x == b'f' as c_int => {
                if !set_plan_disabling_options(optctx.optarg, ctx, gucsource) {
                    errs += 1;
                }
            }

            x if x == b'h' as c_int => {
                SetConfigOption(c"listen_addresses".as_ptr(), optctx.optarg, ctx, gucsource);
            }

            x if x == b'i' as c_int => {
                SetConfigOption(c"listen_addresses".as_ptr(), c"*".as_ptr(), ctx, gucsource);
            }

            x if x == b'j' as c_int => {
                if secure {
                    UseSemiNewlineNewline = true;
                }
            }

            x if x == b'k' as c_int => {
                SetConfigOption(
                    c"unix_socket_directories".as_ptr(),
                    optctx.optarg,
                    ctx,
                    gucsource,
                );
            }

            x if x == b'l' as c_int => {
                SetConfigOption(c"ssl".as_ptr(), c"true".as_ptr(), ctx, gucsource);
            }

            x if x == b'N' as c_int => {
                SetConfigOption(c"max_connections".as_ptr(), optctx.optarg, ctx, gucsource);
            }

            x if x == b'n' as c_int => { /* ignored for consistency with postmaster */ }

            x if x == b'O' as c_int => {
                SetConfigOption(
                    c"allow_system_table_mods".as_ptr(),
                    c"true".as_ptr(),
                    ctx,
                    gucsource,
                );
            }

            x if x == b'P' as c_int => {
                SetConfigOption(
                    c"ignore_system_indexes".as_ptr(),
                    c"true".as_ptr(),
                    ctx,
                    gucsource,
                );
            }

            x if x == b'p' as c_int => {
                SetConfigOption(c"port".as_ptr(), optctx.optarg, ctx, gucsource);
            }

            x if x == b'r' as c_int => {
                /* send output (stdout and stderr) to the given file */
                if secure {
                    strlcpy(
                        (&raw mut OutputFileName).cast::<c_char>(),
                        optctx.optarg,
                        MAXPGPATH as _,
                    );
                }
            }

            x if x == b'S' as c_int => {
                SetConfigOption(c"work_mem".as_ptr(), optctx.optarg, ctx, gucsource);
            }

            x if x == b's' as c_int => {
                SetConfigOption(
                    c"log_statement_stats".as_ptr(),
                    c"true".as_ptr(),
                    ctx,
                    gucsource,
                );
            }

            x if x == b'T' as c_int => { /* ignored for consistency with the postmaster */ }

            x if x == b't' as c_int => {
                let tmp: *const c_char = get_stats_option_name(optctx.optarg);

                if !tmp.is_null() {
                    SetConfigOption(tmp, c"true".as_ptr(), ctx, gucsource);
                } else {
                    errs += 1;
                }
            }

            x if x == b'v' as c_int => {
                /*
                 * -v is no longer used in normal operation, since
                 * FrontendProtocol is already set before we get here. We keep
                 * the switch only for possible use in standalone operation,
                 * in case we ever support using normal FE/BE protocol with a
                 * standalone backend.
                 */
                if secure {
                    FrontendProtocol = atoi(optctx.optarg) as ProtocolVersion;
                }
            }

            x if x == b'W' as c_int => {
                SetConfigOption(c"post_auth_delay".as_ptr(), optctx.optarg, ctx, gucsource);
            }

            _ => {
                errs += 1;
            }
        }

        if errs != 0 {
            break;
        }
    }

    /*
     * Optional database name should be there only if *dbname is NULL.
     */
    if errs == 0 && !dbname.is_null() && (*dbname).is_null() && argc - optctx.optind >= 1 {
        /* argv[optctx.optind++] */
        *dbname = strdup(*argv.offset(optctx.optind as isize));
        optctx.optind += 1;
    }

    if errs != 0 || argc != optctx.optind {
        if errs != 0 {
            optctx.optind -= 1; /* complain about the previous argument */
        }

        /* spell the error message a bit differently depending on context */
        if IsUnderPostmaster {
            ereport!(
                FATAL,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "invalid command-line argument for server process: %s",
                    *argv.offset(optctx.optind as isize)
                ),
                errhint!("Try \"%s --help\" for more information.", progname)
            );
        } else {
            ereport!(
                FATAL,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "%s: invalid command-line argument: %s",
                    progname,
                    *argv.offset(optctx.optind as isize)
                ),
                errhint!("Try \"%s --help\" for more information.", progname)
            );
        }
    }
}

/*
 * PostgresSingleUserMain
 *     Entry point for single user mode. argc/argv are the command line
 *     arguments to be used.
 *
 * Performs single user specific setup then calls PostgresMain() to actually
 * process queries. Single user mode specific setup should go here, rather
 * than PostgresMain() or InitPostgres() when reasonably possible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostgresSingleUserMain(
    argc: c_int,
    argv: *mut *mut c_char,
    username: *const c_char,
) {
    pg_func!(PostgresSingleUserMain);
    let mut dbname: *const c_char = null();

    Assert!(!IsUnderPostmaster);

    /* Initialize startup process environment. */
    InitStandaloneProcess(*argv.offset(0));

    /*
     * Set default values for command-line options.
     */
    InitializeGUCOptions();

    /*
     * Parse command-line options.
     */
    process_postgres_switches(argc, argv, PGC_POSTMASTER, &raw mut dbname);

    /* Must have gotten a database name, or have a default (the username) */
    if dbname.is_null() {
        dbname = username;
        if dbname.is_null() {
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("%s: no database nor user name specified", progname)
            );
        }
    }

    /* Acquire configuration parameters */
    if !SelectConfigFiles(userDoption, progname) {
        proc_exit(1);
    }

    /*
     * Validate we have been given a reasonable-looking DataDir and change
     * into it.
     */
    checkDataDir();
    ChangeToDataDir();

    /*
     * Create lockfile for data directory.
     */
    CreateDataDirLockFile(false);

    /* read control file (error checking and contains config ) */
    LocalProcessControlFile(false);

    /* Register the shared memory needs of all core subsystems. */
    RegisterBuiltinShmemCallbacks();

    /*
     * process any libraries that should be preloaded at postmaster start
     */
    process_shared_preload_libraries();

    /* Initialize MaxBackends */
    InitializeMaxBackends();

    /*
     * We don't need postmaster child slots in single-user mode, but
     * initialize them anyway to avoid having special handling.
     */
    InitPostmasterChildSlots();

    /* Initialize size of fast-path lock cache. */
    InitializeFastPathLocks();

    /*
     * Also call any legacy shmem request hooks that might'be been installed
     * by preloaded libraries.
     *
     * Note: this must be done before ShmemCallRequestCallbacks(), because the
     * hooks may request LWLocks with RequestNamedLWLockTranche(), which in
     * turn affects the size of the LWLock array calculated in lwlock.c.
     */
    process_shmem_requests();

    /*
     * Before computing the total size needed, give all subsystems, including
     * add-ins, a chance to chance to adjust their requested shmem sizes.
     */
    ShmemCallRequestCallbacks();

    /*
     * Now that loadable modules have had their chance to request additional
     * shared memory, determine the value of any runtime-computed GUCs that
     * depend on the amount of shared memory required.
     */
    InitializeShmemGUCs();

    /*
     * Now that modules have been loaded, we can process any custom resource
     * managers specified in the wal_consistency_checking GUC.
     */
    InitializeWalConsistencyChecking();

    /*
     * Create shared memory etc.  (Nothing's really "shared" in single-user
     * mode, but we must have these data structures anyway.)
     */
    CreateSharedMemoryAndSemaphores();

    /*
     * Estimate number of openable files.  This must happen after setting up
     * semaphores, because on some platforms semaphores count as open files.
     */
    set_max_safe_fds();

    /*
     * Remember stand-alone backend startup time,roughly at the same point
     * during startup that postmaster does so.
     */
    PgStartTime = GetCurrentTimestamp();

    /*
     * Create a per-backend PGPROC struct in shared memory. We must do this
     * before we can use LWLocks.
     */
    InitProcess();

    /*
     * Now that sufficient infrastructure has been initialized, PostgresMain()
     * can do the rest.
     */
    PostgresMain(dbname, username);
}

/* ----------------------------------------------------------------
 * PostgresMain
 *	   postgres main loop -- all backends, interactive or otherwise loop here
 *
 * dbname is the name of the database to connect to, username is the
 * PostgreSQL user name to be used for the session.
 *
 * NB: Single user mode specific setup should go to PostgresSingleUserMain()
 * if reasonably possible.
 * ----------------------------------------------------------------
 */
/*
 * The sigsetjmp() block below is sigsetjmp_block() (port/RULES.md,
 * section 7).  Of the locals declared before it:
 * idle_in_transaction_timeout_enabled and idle_session_timeout_enabled are
 * written by both the recovery code and the rest of the function, so both
 * reach them through the pointers taken at their declarations;
 * send_ready_for_query is used by the rest only, which carries its value
 * from one pass to the next.  firstchar and input_message live inside the
 * loop, as in the C.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostgresMain(dbname: *const c_char, username: *const c_char) {
    pg_func!(PostgresMain);
    /* sigjmp_buf local_sigjmp_buf: in sigsetjmp_block() */

    /* these must be volatile to ensure state is preserved across longjmp: */
    let mut send_ready_for_query: bool = true;
    let mut idle_in_transaction_timeout_enabled: bool = false;
    let idle_in_transaction_timeout_enabled_p: *mut bool =
        &raw mut idle_in_transaction_timeout_enabled;
    let mut idle_session_timeout_enabled: bool = false;
    let idle_session_timeout_enabled_p: *mut bool = &raw mut idle_session_timeout_enabled;

    Assert!(!dbname.is_null());
    Assert!(!username.is_null());

    Assert!(GetProcessingMode() == InitProcessing);

    /*
     * Set up signal handlers.  (InitPostmasterChild or InitStandaloneProcess
     * has already set up BlockSig and made that the active signal mask.)
     *
     * Note that postmaster blocked all signals before forking child process,
     * so there is no race condition whereby we might receive a signal before
     * we have set up the handler.
     *
     * Also note: it's best not to use any signals that are SIG_IGNored in the
     * postmaster.  If such a signal arrives before we are able to change the
     * handler to non-SIG_IGN, it'll get dropped.  Instead, make a dummy
     * handler in the postmaster to reserve the signal. (Of course, this isn't
     * an issue for signals that are locally generated, such as SIGALRM and
     * SIGPIPE.)
     */
    if am_walsender {
        WalSndSignals();
    } else {
        pqsignal(SIGHUP, Some(SignalHandlerForConfigReload));
        pqsignal(SIGINT, Some(StatementCancelHandler)); /* cancel current query */
        pqsignal(SIGTERM, Some(die)); /* cancel current query and exit */

        /*
         * In a postmaster child backend, replace SignalHandlerForCrashExit
         * with quickdie, so we can tell the client we're dying.
         *
         * In a standalone backend, SIGQUIT can be generated from the keyboard
         * easily, while SIGTERM cannot, so we make both signals do die()
         * rather than quickdie().
         */
        if IsUnderPostmaster {
            pqsignal(SIGQUIT, Some(quickdie)); /* hard crash time */
        } else {
            pqsignal(SIGQUIT, Some(die)); /* cancel current query and exit */
        }
        InitializeTimeouts(); /* establishes SIGALRM handler */

        /*
         * Ignore failure to write to frontend. Note: if frontend closes
         * connection, we will notice it and exit cleanly when control next
         * returns to outer loop.  This seems safer than forcing exit in the
         * midst of output during who-knows-what operation...
         */
        pqsignal(SIGPIPE, PG_SIG_IGN());
        pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
        pqsignal(SIGUSR2, PG_SIG_IGN());
        pqsignal(SIGFPE, Some(FloatExceptionHandler));

        /*
         * Reset some signals that are accepted by postmaster but not by
         * backend
         */
        pqsignal(SIGCHLD, PG_SIG_DFL()); /* system() requires this on some
         * platforms */
    }

    /* Early initialization */
    BaseInit();

    /* We need to allow SIGINT, etc during the initial transaction */
    sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());

    /*
     * Generate a random cancel key, if this is a backend serving a
     * connection. InitPostgres() will advertise it in shared memory.
     */
    Assert!(MyCancelKeyLength == 0);
    if whereToSendOutput == DestRemote {
        let len: c_int;

        /* proto is a ProtocolVersion (uint32): the int converts to it */
        len = if MyProcPort.is_null() || (*MyProcPort).proto >= PG_PROTOCOL(3, 2) as ProtocolVersion
        {
            MAX_CANCEL_KEY_LENGTH
        } else {
            4
        };
        if !pg_strong_random((&raw mut MyCancelKey).cast::<c_void>(), len as usize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INTERNAL_ERROR),
                errmsg!("could not generate random cancel key")
            );
        }
        MyCancelKeyLength = len;
    }

    /*
     * General initialization.
     *
     * NOTE: if you are tempted to add code in this vicinity, consider putting
     * it inside InitPostgres() instead.  In particular, anything that
     * involves database access should be there, not here.
     *
     * Honor session_preload_libraries if not dealing with a WAL sender.
     */
    InitPostgres(
        dbname,
        InvalidOid, /* database to connect to */
        username,
        InvalidOid, /* role to connect as */
        (if !am_walsender {
            INIT_PG_LOAD_SESSION_LIBS
        } else {
            0
        }) as uint32,
        null_mut(), /* no out_dbname */
    );

    /*
     * If the PostmasterContext is still around, recycle the space; we don't
     * need it anymore after InitPostgres completes.
     */
    if !PostmasterContext.is_null() {
        MemoryContextDelete(PostmasterContext);
        PostmasterContext = null_mut();
    }

    SetProcessingMode(NormalProcessing);

    /*
     * Now all GUC states are fully set up.  Report them to client if
     * appropriate.
     */
    BeginReportingGUCOptions();

    /*
     * Also set up handler to log session end; we have to wait till now to be
     * sure Log_disconnections has its final value.
     */
    if IsUnderPostmaster && Log_disconnections {
        on_proc_exit(Some(log_disconnections), 0 as Datum);
    }

    pgstat_report_connect(MyDatabaseId);

    /* Perform initialization specific to a WAL sender process. */
    if am_walsender {
        InitWalSender();
    }

    /*
     * Send this backend's cancellation info to the frontend.
     */
    if whereToSendOutput == DestRemote {
        let mut buf = MaybeUninit::<StringInfoData>::uninit();

        Assert!(MyCancelKeyLength > 0);
        pq_beginmessage(buf.as_mut_ptr(), PqMsg_BackendKeyData as c_char);
        pq_sendint32(buf.as_mut_ptr(), MyProcPid as int32 as uint32);

        pq_sendbytes(
            buf.as_mut_ptr(),
            (&raw const MyCancelKey).cast::<c_void>(),
            MyCancelKeyLength,
        );
        pq_endmessage(buf.as_mut_ptr());
        /* Need not flush since ReadyForQuery will do it. */
    }

    /* Welcome banner for standalone case */
    if whereToSendOutput == DestDebug {
        printf!("\nPostgreSQL stand-alone backend %s\n", PG_VERSION.as_ptr());
    }

    /*
     * Create the memory context we will use in the main loop.
     *
     * MessageContext is reset once per iteration of the main loop, ie, upon
     * completion of processing of each command message from the client.
     */
    MessageContext = AllocSetContextCreate(
        TopMemoryContext,
        c"MessageContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Create memory context and buffer used for RowDescription messages. As
     * SendRowDescriptionMessage(), via exec_describe_statement_message(), is
     * frequently executed for every single statement, we don't want to
     * allocate a separate buffer every time.
     */
    row_description_context = AllocSetContextCreate(
        TopMemoryContext,
        c"RowDescriptionContext",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    MemoryContextSwitchTo(row_description_context);
    initStringInfo(&raw mut row_description_buf);
    MemoryContextSwitchTo(TopMemoryContext);

    /* Fire any defined login event triggers, if appropriate */
    EventTriggerOnLogin();

    /*
     * POSTGRES main processing loop begins here
     *
     * If an exception is encountered, processing resumes here so we abort the
     * current transaction and start a new one.
     *
     * You might wonder why this isn't coded as an infinite loop around a
     * PG_TRY construct.  The reason is that this is the bottom of the
     * exception stack, and so with PG_TRY there would be no exception handler
     * in force at all during the CATCH part.  By leaving the outermost setjmp
     * always active, we have at least some chance of recovering from an error
     * during error recovery.  (If we get into an infinite loop thereby, it
     * will soon be stopped by overflow of elog.c's internal state stack.)
     *
     * Note that we use sigsetjmp(..., 1), so that this function's signal mask
     * (to wit, UnBlockSig) will be restored when longjmp'ing to here.  This
     * is essential in case we longjmp'd out of a signal handler on a platform
     * where that leaves the signal blocked.  It's not redundant with the
     * unblock in AbortTransaction() because the latter is only called if we
     * were inside a transaction.
     */

    sigsetjmp_block(
        || {
            /*
             * NOTE: if you are tempted to add more code in this if-block,
             * consider the high probability that it should be in
             * AbortTransaction() instead.  The only stuff done directly here
             * should be stuff that is guaranteed to apply *only* for outer-level
             * error recovery, such as adjusting the FE/BE protocol status.
             */

            /* Since not using PG_TRY, must reset error stack by hand */
            error_context_stack = null_mut();

            /* Prevent interrupts while cleaning up */
            HOLD_INTERRUPTS();

            /*
             * Forget any pending QueryCancel request, since we're returning to
             * the idle loop anyway, and cancel any active timeout requests.  (In
             * future we might want to allow some timeout requests to survive, but
             * at minimum it'd be necessary to do reschedule_timeouts(), in case
             * we got here because of a query cancel interrupting the SIGALRM
             * interrupt handler.)	Note in particular that we must clear the
             * statement and lock timeout indicators, to prevent any future plain
             * query cancels from being misreported as timeouts in case we're
             * forgetting a timeout cancel.
             */
            disable_all_timeouts(false); /* do first to avoid race condition */
            /* QueryCancelPending is volatile sig_atomic_t */
            write_volatile(&raw mut QueryCancelPending, false as sig_atomic_t);
            *idle_in_transaction_timeout_enabled_p = false;
            *idle_session_timeout_enabled_p = false;

            /* Not reading from the client anymore. */
            DoingCommandRead = false;

            /* Make sure libpq is in a good state */
            pq_comm_reset();

            /* Report the error to the client and/or server log */
            EmitErrorReport();

            /*
             * If Valgrind noticed something during the erroneous query, print the
             * query string, assuming we have one.
             */
            valgrind_report_error_query(debug_query_string);

            /*
             * Make sure debug_query_string gets reset before we possibly clobber
             * the storage it points at.
             */
            debug_query_string = null();

            /*
             * Abort the current transaction in order to recover.
             */
            AbortCurrentTransaction();

            if am_walsender {
                WalSndErrorCleanup();
            }

            PortalErrorCleanup();

            /*
             * We can't release replication slots inside AbortTransaction() as we
             * need to be able to start and abort transactions while having a slot
             * acquired. But we never need to hold them across top level errors,
             * so releasing here is fine. There also is a before_shmem_exit()
             * callback ensuring correct cleanup on FATAL errors.
             */
            if !MyReplicationSlot.is_null() {
                ReplicationSlotRelease();
            }

            /* We also want to cleanup temporary slots on error. */
            ReplicationSlotCleanup(false);

            jit_reset_after_error();

            /*
             * Now return to normal top-level context and clear ErrorContext for
             * next time.
             */
            MemoryContextSwitchTo(MessageContext);
            FlushErrorState();

            /*
             * If we were handling an extended-query-protocol message, initiate
             * skip till next Sync.  This also causes us not to issue
             * ReadyForQuery (until we get Sync).
             */
            if doing_extended_query_message {
                ignore_till_sync = true;
            }

            /* We don't have a transaction command open anymore */
            xact_started = false;

            /*
             * If an error occurred while we were reading a message from the
             * client, we have potentially lost track of where the previous
             * message ends and the next one begins.  Even though we have
             * otherwise recovered from the error, we cannot safely read any more
             * messages from the client, so there isn't much we can do with the
             * connection anymore.
             */
            if pq_is_reading_msg() {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("terminating connection because protocol synchronization was lost")
                );
            }

            /* Now we can allow interrupts again */
            RESUME_INTERRUPTS();
        },
        || {
            /* We can now handle ereport(ERROR) */
            /* PG_exception_stack = &local_sigjmp_buf; (sigsetjmp_block's) */

            if !ignore_till_sync {
                send_ready_for_query = true; /* initially, or after error */
            }

            /*
             * Non-error queries loop here.
             */

            loop {
                let firstchar: c_int;
                let mut input_message = MaybeUninit::<StringInfoData>::uninit();

                /*
                 * At top of loop, reset extended-query-message flag, so that any
                 * errors encountered in "idle" state don't provoke skip.
                 */
                doing_extended_query_message = false;

                /*
                 * For valgrind reporting purposes, the "current query" begins here.
                 */
                #[cfg(USE_VALGRIND)]
                {
                    old_valgrind_error_count = VALGRIND_COUNT_ERRORS();
                }

                /*
                 * Release storage left over from prior query cycle, and create a new
                 * query input buffer in the cleared MessageContext.
                 */
                MemoryContextSwitchTo(MessageContext);
                MemoryContextReset(MessageContext);

                initStringInfo(input_message.as_mut_ptr());

                /*
                 * Also consider releasing our catalog snapshot if any, so that it's
                 * not preventing advance of global xmin while we wait for the client.
                 */
                InvalidateCatalogSnapshotConditionally();

                /*
                 * (1) If we've reached idle state, tell the frontend we're ready for
                 * a new query.
                 *
                 * Note: this includes fflush()'ing the last of the prior output.
                 *
                 * This is also a good time to flush out collected statistics to the
                 * cumulative stats system, and to update the PS stats display.  We
                 * avoid doing those every time through the message loop because it'd
                 * slow down processing of batched messages, and because we don't want
                 * to report uncommitted updates (that confuses autovacuum).  The
                 * notification processor wants a call too, if we are not in a
                 * transaction block.
                 *
                 * Also, if an idle timeout is enabled, start the timer for that.
                 */
                if send_ready_for_query {
                    if IsAbortedTransactionBlockState() {
                        set_ps_display(c"idle in transaction (aborted)".as_ptr());
                        pgstat_report_activity(STATE_IDLEINTRANSACTION_ABORTED, null());

                        /* Start the idle-in-transaction timer */
                        if IdleInTransactionSessionTimeout > 0
                            && (IdleInTransactionSessionTimeout < TransactionTimeout
                                || TransactionTimeout == 0)
                        {
                            *idle_in_transaction_timeout_enabled_p = true;
                            enable_timeout_after(
                                IDLE_IN_TRANSACTION_SESSION_TIMEOUT,
                                IdleInTransactionSessionTimeout,
                            );
                        }
                    } else if IsTransactionOrTransactionBlock() {
                        set_ps_display(c"idle in transaction".as_ptr());
                        pgstat_report_activity(STATE_IDLEINTRANSACTION, null());

                        /* Start the idle-in-transaction timer */
                        if IdleInTransactionSessionTimeout > 0
                            && (IdleInTransactionSessionTimeout < TransactionTimeout
                                || TransactionTimeout == 0)
                        {
                            *idle_in_transaction_timeout_enabled_p = true;
                            enable_timeout_after(
                                IDLE_IN_TRANSACTION_SESSION_TIMEOUT,
                                IdleInTransactionSessionTimeout,
                            );
                        }
                    } else {
                        let stats_timeout: c_long;

                        /*
                         * Process incoming notifies (including self-notifies), if
                         * any, and send relevant messages to the client.  Doing it
                         * here helps ensure stable behavior in tests: if any notifies
                         * were received during the just-finished transaction, they'll
                         * be seen by the client before ReadyForQuery is.
                         */
                        /* notifyInterruptPending is volatile sig_atomic_t */
                        if read_volatile(&raw const notifyInterruptPending) != 0 {
                            ProcessNotifyInterrupt(false);
                        }

                        /*
                         * Check if we need to report stats. If pgstat_report_stat()
                         * decides it's too soon to flush out pending stats / lock
                         * contention prevented reporting, it'll tell us when we
                         * should try to report stats again (so that stats updates
                         * aren't unduly delayed if the connection goes idle for a
                         * long time). We only enable the timeout if we don't already
                         * have a timeout in progress, because we don't disable the
                         * timeout below. enable_timeout_after() needs to determine
                         * the current timestamp, which can have a negative
                         * performance impact. That's OK because pgstat_report_stat()
                         * won't have us wake up sooner than a prior call.
                         */
                        stats_timeout = pgstat_report_stat(false);
                        if stats_timeout > 0 {
                            if !get_timeout_active(IDLE_STATS_UPDATE_TIMEOUT) {
                                /* long to int, as the C's argument conversion */
                                enable_timeout_after(
                                    IDLE_STATS_UPDATE_TIMEOUT,
                                    stats_timeout as c_int,
                                );
                            }
                        } else {
                            /* all stats flushed, no need for the timeout */
                            if get_timeout_active(IDLE_STATS_UPDATE_TIMEOUT) {
                                disable_timeout(IDLE_STATS_UPDATE_TIMEOUT, false);
                            }
                        }

                        set_ps_display(c"idle".as_ptr());
                        pgstat_report_activity(STATE_IDLE, null());

                        /* Start the idle-session timer */
                        if IdleSessionTimeout > 0 {
                            *idle_session_timeout_enabled_p = true;
                            enable_timeout_after(IDLE_SESSION_TIMEOUT, IdleSessionTimeout);
                        }
                    }

                    /* Report any recently-changed GUC options */
                    ReportChangedGUCOptions();

                    /*
                     * The first time this backend is ready for query, log the
                     * durations of the different components of connection
                     * establishment and setup.
                     */
                    if conn_timing.ready_for_use == TIMESTAMP_MINUS_INFINITY
                        && (log_connections & LOG_CONNECTION_SETUP_DURATIONS as uint32) != 0
                        && IsExternalConnectionBackend(MyBackendType)
                    {
                        let total_duration: uint64;
                        let fork_duration: uint64;
                        let auth_duration: uint64;

                        conn_timing.ready_for_use = GetCurrentTimestamp();

                        total_duration = TimestampDifferenceMicroseconds(
                            conn_timing.socket_create,
                            conn_timing.ready_for_use,
                        );
                        fork_duration = TimestampDifferenceMicroseconds(
                            conn_timing.fork_start,
                            conn_timing.fork_end,
                        );
                        auth_duration = TimestampDifferenceMicroseconds(
                            conn_timing.auth_start,
                            conn_timing.auth_end,
                        );

                        /* each uint64 and NS_PER_US (an int64) converts to double */
                        ereport!(
                            LOG as c_int,
                            errmsg!(
                                "connection ready: setup total=%.3f ms, fork=%.3f ms, authentication=%.3f ms",
                                total_duration as f64 / NS_PER_US as f64,
                                fork_duration as f64 / NS_PER_US as f64,
                                auth_duration as f64 / NS_PER_US as f64
                            )
                        );
                    }

                    ReadyForQuery(whereToSendOutput);
                    send_ready_for_query = false;
                }

                /*
                 * (2) Allow asynchronous signals to be executed immediately if they
                 * come in while we are waiting for client input. (This must be
                 * conditional since we don't want, say, reads on behalf of COPY FROM
                 * STDIN doing the same thing.)
                 */
                DoingCommandRead = true;

                /*
                 * (3) read a command (loop blocks here)
                 */
                firstchar = ReadCommand(input_message.as_mut_ptr());

                /*
                 * (4) turn off the idle-in-transaction and idle-session timeouts if
                 * active.  We do this before step (5) so that any last-moment timeout
                 * is certain to be detected in step (5).
                 *
                 * At most one of these timeouts will be active, so there's no need to
                 * worry about combining the timeout.c calls into one.
                 */
                if *idle_in_transaction_timeout_enabled_p {
                    disable_timeout(IDLE_IN_TRANSACTION_SESSION_TIMEOUT, false);
                    *idle_in_transaction_timeout_enabled_p = false;
                }
                if *idle_session_timeout_enabled_p {
                    disable_timeout(IDLE_SESSION_TIMEOUT, false);
                    *idle_session_timeout_enabled_p = false;
                }

                /*
                 * (5) disable async signal conditions again.
                 *
                 * Query cancel is supposed to be a no-op when there is no query in
                 * progress, so if a query cancel arrived while we were idle, just
                 * reset QueryCancelPending. ProcessInterrupts() has that effect when
                 * it's called when DoingCommandRead is set, so check for interrupts
                 * before resetting DoingCommandRead.
                 */
                CHECK_FOR_INTERRUPTS();
                DoingCommandRead = false;

                /*
                 * (6) check for any other interesting events that happened while we
                 * slept.
                 */
                /* ConfigReloadPending is volatile sig_atomic_t */
                if read_volatile(&raw const ConfigReloadPending) != 0 {
                    write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
                    ProcessConfigFile(PGC_SIGHUP);
                }

                /*
                 * (7) process the command.  But ignore it if we're skipping till
                 * Sync.
                 */
                if ignore_till_sync && firstchar != EOF {
                    continue;
                }

                match firstchar {
                    x if x == PqMsg_Query as c_int => {
                        let query_string: *const c_char;

                        /* Set statement_timestamp() */
                        SetCurrentStatementStartTimestamp();

                        query_string = pq_getmsgstring(input_message.as_mut_ptr());
                        pq_getmsgend(input_message.as_mut_ptr());

                        if am_walsender {
                            if !exec_replication_command(query_string) {
                                exec_simple_query(query_string);
                            }
                        } else {
                            exec_simple_query(query_string);
                        }

                        valgrind_report_error_query(query_string);

                        send_ready_for_query = true;
                    }

                    x if x == PqMsg_Parse as c_int => {
                        let stmt_name: *const c_char;
                        let query_string: *const c_char;
                        let numParams: c_int;
                        let mut paramTypes: *mut Oid = null_mut();

                        forbidden_in_wal_sender(firstchar as c_char);

                        /* Set statement_timestamp() */
                        SetCurrentStatementStartTimestamp();

                        stmt_name = pq_getmsgstring(input_message.as_mut_ptr());
                        query_string = pq_getmsgstring(input_message.as_mut_ptr());
                        numParams = pq_getmsgint(input_message.as_mut_ptr(), 2) as c_int;
                        if numParams > 0 {
                            paramTypes = palloc_array::<Oid>(numParams as Size);
                            let mut i: c_int = 0;
                            while i < numParams {
                                *paramTypes.offset(i as isize) =
                                    pq_getmsgint(input_message.as_mut_ptr(), 4) as Oid;
                                i += 1;
                            }
                        }
                        pq_getmsgend(input_message.as_mut_ptr());

                        exec_parse_message(query_string, stmt_name, paramTypes, numParams);

                        valgrind_report_error_query(query_string);
                    }

                    x if x == PqMsg_Bind as c_int => {
                        forbidden_in_wal_sender(firstchar as c_char);

                        /* Set statement_timestamp() */
                        SetCurrentStatementStartTimestamp();

                        /*
                         * this message is complex enough that it seems best to put
                         * the field extraction out-of-line
                         */
                        exec_bind_message(input_message.as_mut_ptr());

                        /* exec_bind_message does valgrind_report_error_query */
                    }

                    x if x == PqMsg_Execute as c_int => {
                        let portal_name: *const c_char;
                        let max_rows: c_int;

                        forbidden_in_wal_sender(firstchar as c_char);

                        /* Set statement_timestamp() */
                        SetCurrentStatementStartTimestamp();

                        portal_name = pq_getmsgstring(input_message.as_mut_ptr());
                        max_rows = pq_getmsgint(input_message.as_mut_ptr(), 4) as c_int;
                        pq_getmsgend(input_message.as_mut_ptr());

                        exec_execute_message(portal_name, max_rows as c_long);

                        /* exec_execute_message does valgrind_report_error_query */
                    }

                    x if x == PqMsg_FunctionCall as c_int => {
                        forbidden_in_wal_sender(firstchar as c_char);

                        /* Set statement_timestamp() */
                        SetCurrentStatementStartTimestamp();

                        /* Report query to various monitoring facilities. */
                        pgstat_report_activity(STATE_FASTPATH, null());
                        set_ps_display(c"<FASTPATH>".as_ptr());

                        /* start an xact for this function invocation */
                        start_xact_command();

                        /*
                         * Note: we may at this point be inside an aborted
                         * transaction.  We can't throw error for that until we've
                         * finished reading the function-call message, so
                         * HandleFunctionRequest() must check for it after doing so.
                         * Be careful not to do anything that assumes we're inside a
                         * valid transaction here.
                         */

                        /* switch back to message context */
                        MemoryContextSwitchTo(MessageContext);

                        HandleFunctionRequest(input_message.as_mut_ptr());

                        /* commit the function-invocation transaction */
                        finish_xact_command();

                        valgrind_report_error_query(c"fastpath function call".as_ptr());

                        send_ready_for_query = true;
                    }

                    x if x == PqMsg_Close as c_int => {
                        let close_type: c_int;
                        let close_target: *const c_char;

                        forbidden_in_wal_sender(firstchar as c_char);

                        close_type = pq_getmsgbyte(input_message.as_mut_ptr());
                        close_target = pq_getmsgstring(input_message.as_mut_ptr());
                        pq_getmsgend(input_message.as_mut_ptr());

                        match close_type {
                            t if t == b'S' as c_int => {
                                if *close_target != b'\0' as c_char {
                                    DropPreparedStatement(close_target, false);
                                } else {
                                    /* special-case the unnamed statement */
                                    drop_unnamed_stmt();
                                }
                            }
                            t if t == b'P' as c_int => {
                                let portal: Portal;

                                portal = GetPortalByName(close_target);
                                if PortalIsValid(portal) {
                                    PortalDrop(portal, false);
                                }
                            }
                            _ => {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                                    errmsg!("invalid CLOSE message subtype %d", close_type)
                                );
                            }
                        }

                        if whereToSendOutput == DestRemote {
                            pq_putemptymessage(PqMsg_CloseComplete as c_char);
                        }

                        valgrind_report_error_query(c"CLOSE message".as_ptr());
                    }

                    x if x == PqMsg_Describe as c_int => {
                        let describe_type: c_int;
                        let describe_target: *const c_char;

                        forbidden_in_wal_sender(firstchar as c_char);

                        /* Set statement_timestamp() (needed for xact) */
                        SetCurrentStatementStartTimestamp();

                        describe_type = pq_getmsgbyte(input_message.as_mut_ptr());
                        describe_target = pq_getmsgstring(input_message.as_mut_ptr());
                        pq_getmsgend(input_message.as_mut_ptr());

                        match describe_type {
                            t if t == b'S' as c_int => {
                                exec_describe_statement_message(describe_target);
                            }
                            t if t == b'P' as c_int => {
                                exec_describe_portal_message(describe_target);
                            }
                            _ => {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                                    errmsg!("invalid DESCRIBE message subtype %d", describe_type)
                                );
                            }
                        }

                        valgrind_report_error_query(c"DESCRIBE message".as_ptr());
                    }

                    x if x == PqMsg_Flush as c_int => {
                        pq_getmsgend(input_message.as_mut_ptr());
                        if whereToSendOutput == DestRemote {
                            pq_flush();
                        }
                    }

                    x if x == PqMsg_Sync as c_int => {
                        pq_getmsgend(input_message.as_mut_ptr());

                        /*
                         * If pipelining was used, we may be in an implicit
                         * transaction block. Close it before calling
                         * finish_xact_command.
                         */
                        EndImplicitTransactionBlock();
                        finish_xact_command();
                        valgrind_report_error_query(c"SYNC message".as_ptr());
                        send_ready_for_query = true;
                    }

                    /*
                     * PqMsg_Terminate means that the frontend is closing down the
                     * socket. EOF means unexpected loss of frontend connection.
                     * Either way, perform normal shutdown.
                     */
                    /* case EOF: falls through to case PqMsg_Terminate */
                    x if x == EOF || x == PqMsg_Terminate as c_int => {
                        if x == EOF {
                            /* for the cumulative statistics system */
                            pgStatSessionEndCause = DISCONNECT_CLIENT_EOF;

                            /* pg_fallthrough; */
                        }

                        /*
                         * Reset whereToSendOutput to prevent ereport from attempting
                         * to send any more messages to client.
                         */
                        if whereToSendOutput == DestRemote {
                            whereToSendOutput = DestNone;
                        }

                        /*
                         * NOTE: if you are tempted to add more code here, DON'T!
                         * Whatever you had in mind to do should be set up as an
                         * on_proc_exit or on_shmem_exit callback, instead. Otherwise
                         * it will fail to be called during other backend-shutdown
                         * scenarios.
                         */
                        proc_exit(0);
                    }

                    x if x == PqMsg_CopyData as c_int
                        || x == PqMsg_CopyDone as c_int
                        || x == PqMsg_CopyFail as c_int =>
                    {
                        /*
                         * Accept but ignore these messages, per protocol spec; we
                         * probably got here because a COPY failed, and the frontend
                         * is still sending data.
                         */
                    }

                    _ => {
                        ereport!(
                            FATAL,
                            errcode(ERRCODE_PROTOCOL_VIOLATION),
                            errmsg!("invalid frontend message type %d", firstchar)
                        );
                    }
                }
            } /* end of input-reading loop */
        },
    );
}

/*
 * Throw an error if we're a WAL sender process.
 *
 * This is used to forbid anything else than simple query protocol messages
 * in a WAL sender process.  'firstchar' specifies what kind of a forbidden
 * message was received, and is used to construct the error message.
 */
/* inlined into PostgresMain in the C object; kept so for its stack use */
#[inline(always)]
unsafe fn forbidden_in_wal_sender(firstchar: c_char) {
    pg_func!(forbidden_in_wal_sender);

    if am_walsender {
        if firstchar as c_int == PqMsg_FunctionCall as c_int {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("fastpath function calls not supported in a replication connection")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("extended query protocol not supported in a replication connection")
            );
        }
    }
}

static mut Save_r: rusage = unsafe { zeroed() };
static mut Save_t: timeval = unsafe { zeroed() };

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetUsage() {
    getrusage(RUSAGE_SELF as _, &raw mut Save_r);
    gettimeofday(&raw mut Save_t, null_mut());
}

/*
 * The fields of struct timeval and struct rusage have the platform's types
 * (tv_usec is an int on macOS and a long in glibc; the counters are longs on
 * both): each subtraction is made in the fields' own type and wraps, as the
 * C's does under -fwrapv, then is cast to long where the C casts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShowUsage(title: *const c_char) {
    pg_func!(ShowUsage);
    /* uninitialized in the C; initStringInfo fills it */
    let mut str: StringInfoData = zeroed();
    /* uninitialized in the C; memcpy fills them */
    let mut user: timeval = zeroed();
    let mut sys: timeval = zeroed();
    /* uninitialized in the C; gettimeofday fills it */
    let mut elapse_t: timeval = zeroed();
    /* uninitialized in the C; getrusage fills it */
    let mut r: rusage = zeroed();

    getrusage(RUSAGE_SELF as _, &raw mut r);
    gettimeofday(&raw mut elapse_t, null_mut());
    memcpy(
        (&raw mut user).cast::<c_void>(),
        (&raw const r.ru_utime).cast::<c_void>(),
        size_of::<timeval>(),
    );
    memcpy(
        (&raw mut sys).cast::<c_void>(),
        (&raw const r.ru_stime).cast::<c_void>(),
        size_of::<timeval>(),
    );
    if elapse_t.tv_usec < Save_t.tv_usec {
        elapse_t.tv_sec = elapse_t.tv_sec.wrapping_sub(1);
        elapse_t.tv_usec = elapse_t.tv_usec.wrapping_add(1000000);
    }
    if r.ru_utime.tv_usec < Save_r.ru_utime.tv_usec {
        r.ru_utime.tv_sec = r.ru_utime.tv_sec.wrapping_sub(1);
        r.ru_utime.tv_usec = r.ru_utime.tv_usec.wrapping_add(1000000);
    }
    if r.ru_stime.tv_usec < Save_r.ru_stime.tv_usec {
        r.ru_stime.tv_sec = r.ru_stime.tv_sec.wrapping_sub(1);
        r.ru_stime.tv_usec = r.ru_stime.tv_usec.wrapping_add(1000000);
    }

    /*
     * The only stats we don't show here are ixrss, idrss, isrss.  It takes
     * some work to interpret them, and most platforms don't fill them in.
     */
    initStringInfo(&raw mut str);

    appendStringInfoString(&raw mut str, c"! system usage stats:\n".as_ptr());
    appendStringInfo!(
        &raw mut str,
        "!\t%ld.%06ld s user, %ld.%06ld s system, %ld.%06ld s elapsed\n",
        r.ru_utime.tv_sec.wrapping_sub(Save_r.ru_utime.tv_sec) as c_long,
        r.ru_utime.tv_usec.wrapping_sub(Save_r.ru_utime.tv_usec) as c_long,
        r.ru_stime.tv_sec.wrapping_sub(Save_r.ru_stime.tv_sec) as c_long,
        r.ru_stime.tv_usec.wrapping_sub(Save_r.ru_stime.tv_usec) as c_long,
        elapse_t.tv_sec.wrapping_sub(Save_t.tv_sec) as c_long,
        elapse_t.tv_usec.wrapping_sub(Save_t.tv_usec) as c_long
    );
    appendStringInfo!(
        &raw mut str,
        "!\t[%ld.%06ld s user, %ld.%06ld s system total]\n",
        user.tv_sec as c_long,
        user.tv_usec as c_long,
        sys.tv_sec as c_long,
        sys.tv_usec as c_long
    );
    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    {
        /*
         * The following rusage fields are not defined by POSIX, but they're
         * present on all current Unix-like systems so we use them without any
         * special checks.  Some of these could be provided in our Windows
         * emulation in src/port/win32getrusage.c with more work.
         */
        /*
         * #if defined(__darwin__): __darwin__ is defined by
         * src/include/port/darwin.h, the port header of macOS only.
         */
        #[cfg(target_os = "macos")]
        appendStringInfo!(
            &raw mut str,
            "!\t%ld kB max resident size\n",
            /* in bytes on macOS */
            ru_maxrss(&raw const r) / 1024
        );
        /* #else */
        #[cfg(not(target_os = "macos"))]
        appendStringInfo!(
            &raw mut str,
            "!\t%ld kB max resident size\n",
            /* in kilobytes on most other platforms */
            ru_maxrss(&raw const r)
        );
        /* #endif */
        appendStringInfo!(
            &raw mut str,
            "!\t%ld/%ld [%ld/%ld] filesystem blocks in/out\n",
            ru_inblock(&raw const r).wrapping_sub(ru_inblock(&raw const Save_r)),
            /* they only drink coffee at dec */
            ru_oublock(&raw const r).wrapping_sub(ru_oublock(&raw const Save_r)),
            ru_inblock(&raw const r),
            ru_oublock(&raw const r)
        );
        appendStringInfo!(
            &raw mut str,
            "!\t%ld/%ld [%ld/%ld] page faults/reclaims, %ld [%ld] swaps\n",
            ru_majflt(&raw const r).wrapping_sub(ru_majflt(&raw const Save_r)),
            ru_minflt(&raw const r).wrapping_sub(ru_minflt(&raw const Save_r)),
            ru_majflt(&raw const r),
            ru_minflt(&raw const r),
            ru_nswap(&raw const r).wrapping_sub(ru_nswap(&raw const Save_r)),
            ru_nswap(&raw const r)
        );
        appendStringInfo!(
            &raw mut str,
            "!\t%ld [%ld] signals rcvd, %ld/%ld [%ld/%ld] messages rcvd/sent\n",
            ru_nsignals(&raw const r).wrapping_sub(ru_nsignals(&raw const Save_r)),
            ru_nsignals(&raw const r),
            ru_msgrcv(&raw const r).wrapping_sub(ru_msgrcv(&raw const Save_r)),
            ru_msgsnd(&raw const r).wrapping_sub(ru_msgsnd(&raw const Save_r)),
            ru_msgrcv(&raw const r),
            ru_msgsnd(&raw const r)
        );
        appendStringInfo!(
            &raw mut str,
            "!\t%ld/%ld [%ld/%ld] voluntary/involuntary context switches\n",
            ru_nvcsw(&raw const r).wrapping_sub(ru_nvcsw(&raw const Save_r)),
            ru_nivcsw(&raw const r).wrapping_sub(ru_nivcsw(&raw const Save_r)),
            ru_nvcsw(&raw const r),
            ru_nivcsw(&raw const r)
        );
    }
    /* !WIN32 */

    /* remove trailing newline */
    /* str.len >= 1: the text appended above is not empty */
    if *str.data.offset((str.len - 1) as isize) == b'\n' as c_char {
        str.len -= 1;
        *str.data.offset(str.len as isize) = b'\0' as c_char;
    }

    ereport!(
        LOG as c_int,
        errmsg_internal!("%s", title),
        errdetail_internal!("%s", str.data)
    );

    pfree(str.data as *mut c_void);
}

/*
 * on_proc_exit handler to log end of session
 */
unsafe extern "C" fn log_disconnections(_code: c_int, _arg: Datum) {
    pg_func!(log_disconnections);
    let port: *mut Port = MyProcPort;
    /* uninitialized in the C; TimestampDifference sets both */
    let mut secs: c_long = 0;
    let mut usecs: c_int = 0;
    let msecs: c_int;
    let hours: c_int;
    let minutes: c_int;
    let seconds: c_int;

    TimestampDifference(
        MyStartTimestamp,
        GetCurrentTimestamp(),
        &raw mut secs,
        &raw mut usecs,
    );
    msecs = usecs / 1000;

    /* long by int (converted to long), each result assigned to an int */
    hours = (secs / SECS_PER_HOUR as c_long) as c_int;
    secs %= SECS_PER_HOUR as c_long;
    minutes = (secs / SECS_PER_MINUTE as c_long) as c_int;
    seconds = (secs % SECS_PER_MINUTE as c_long) as c_int;

    ereport!(
        LOG as c_int,
        errmsg!(
            "disconnection: session time: %d:%02d:%02d.%03d user=%s database=%s host=%s%s%s",
            hours,
            minutes,
            seconds,
            msecs,
            (*port).user_name,
            (*port).database_name,
            (*port).remote_host,
            if *(&raw const (*port).remote_port).cast::<c_char>() != 0 {
                c" port=".as_ptr()
            } else {
                c"".as_ptr()
            },
            (&raw const (*port).remote_port).cast::<c_char>()
        )
    );
}

/*
 * Start statement timeout timer, if enabled.
 *
 * If there's already a timeout running, don't restart the timer.  That
 * enables compromises between accuracy of timeouts and cost of starting a
 * timeout.
 */
/* inlined into its callers in the C object; kept so for their stack use */
#[inline(always)]
unsafe fn enable_statement_timeout() {
    /* must be within an xact */
    Assert!(xact_started);

    if StatementTimeout > 0 && (StatementTimeout < TransactionTimeout || TransactionTimeout == 0) {
        if !get_timeout_active(STATEMENT_TIMEOUT) {
            enable_timeout_after(STATEMENT_TIMEOUT, StatementTimeout);
        }
    } else {
        if get_timeout_active(STATEMENT_TIMEOUT) {
            disable_timeout(STATEMENT_TIMEOUT, false);
        }
    }
}

/*
 * Disable statement timeout, if active.
 */
/* inlined into its callers in the C object; kept so for their stack use */
#[inline(always)]
unsafe fn disable_statement_timeout() {
    if get_timeout_active(STATEMENT_TIMEOUT) {
        disable_timeout(STATEMENT_TIMEOUT, false);
    }
}
