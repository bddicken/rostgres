/*-------------------------------------------------------------------------
 *
 * jsonlog.rs
 *	  JSON logging
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/error/jsonlog.rs
 *
 * Ported from jsonlog.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uint};
use core::mem::MaybeUninit;

use pg_sys::*;

pg_check_decl!(write_jsonlog(_));

/*
 * static void appendJSONKeyValueFmt(StringInfo buf, const char *key,
 *                                   bool escape_key,
 *                                   const char *fmt, ...) pg_attribute_printf(4, 5);
 *
 * Rust cannot define a C-variadic function, so the call is a macro,
 * `appendJSONKeyValueFmt!(buf, key, escape_key, "fmt", args...)`, whose
 * format is checked against its arguments at compile time as
 * pg_attribute_printf has the C compiler do.  See the function below.
 */
macro_rules! appendJSONKeyValueFmt {
    ($buf:expr, $key:expr, $escape_key:expr, $($fmt:tt)+) => {
        appendJSONKeyValueFmt($buf, $key, $escape_key, psprintf!($($fmt)+))
    };
}

/*
 * appendJSONKeyValue
 *
 * Append to a StringInfo a comma followed by a JSON key and a value.
 * The key is always escaped.  The value can be escaped optionally, that
 * is dependent on the data type of the key.
 */
unsafe fn appendJSONKeyValue(
    buf: StringInfo,
    key: *const c_char,
    value: *const c_char,
    escape_value: bool,
) {
    Assert!(!key.is_null());

    if value.is_null() {
        return;
    }

    appendStringInfoChar(buf, b',' as c_char);
    escape_json(buf, key);
    appendStringInfoChar(buf, b':' as c_char);

    if escape_value {
        escape_json(buf, value);
    } else {
        appendStringInfoString(buf, value);
    }
}

/*
 * appendJSONKeyValueFmt
 *
 * Evaluate the fmt string and then invoke appendJSONKeyValue() as the
 * value of the JSON property.  Both the key and value will be escaped by
 * appendJSONKeyValue().
 *
 * The C formats the value itself, with a loop that is psprintf()'s, line
 * for line:
 *
 *	int			save_errno = errno;
 *	size_t		len = 128;		(initial assumption about buffer size)
 *	char	   *value;
 *
 *	for (;;)
 *	{
 *		va_list		args;
 *		size_t		newlen;
 *
 *		(Allocate result buffer)
 *		value = (char *) palloc(len);
 *
 *		(Try to format the data.)
 *		errno = save_errno;
 *		va_start(args, fmt);
 *		newlen = pvsnprintf(value, len, fmt, args);
 *		va_end(args);
 *
 *		if (newlen < len)
 *			break;				(success)
 *
 *		(Release buffer and loop around to try again with larger len.)
 *		pfree(value);
 *		len = newlen;
 *	}
 *
 * A va_list cannot be built in Rust, so the appendJSONKeyValueFmt! macro
 * above calls psprintf() with the format and arguments, which runs that
 * same loop (the same palloc() and pfree() calls, sizes, errno handling
 * and errors), and passes the result here as value.
 */
unsafe fn appendJSONKeyValueFmt(
    buf: StringInfo,
    key: *const c_char,
    escape_key: bool,
    value: *mut c_char,
) {
    appendJSONKeyValue(buf, key, value, escape_key);

    /* Clean up */
    pfree(value.cast());
}

/*
 * Write logs in json format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn write_jsonlog(edata: *mut ErrorData) {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let start_time: *mut c_char;
    let log_time: *mut c_char;

    /* static counter for line numbers */
    static mut log_line_number: c_long = 0;

    /* Has the counter been reset in the current process? */
    static mut log_my_pid: c_int = 0;

    /*
     * This is one of the few places where we'd rather not inherit a static
     * variable's value from the postmaster.  But since we will, reset it when
     * MyProcPid changes.
     */
    if log_my_pid != MyProcPid {
        log_line_number = 0;
        log_my_pid = MyProcPid;
        reset_formatted_start_time();
    }
    log_line_number = log_line_number.wrapping_add(1);

    initStringInfo(buf.as_mut_ptr());

    /* Initialize string */
    appendStringInfoChar(buf.as_mut_ptr(), b'{' as c_char);

    /* timestamp with milliseconds */
    log_time = get_formatted_log_time();

    /*
     * First property does not use appendJSONKeyValue as it does not have
     * comma prefix.
     */
    escape_json(buf.as_mut_ptr(), c"timestamp".as_ptr());
    appendStringInfoChar(buf.as_mut_ptr(), b':' as c_char);
    escape_json(buf.as_mut_ptr(), log_time);

    /* username */
    if !MyProcPort.is_null() {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"user".as_ptr(),
            (*MyProcPort).user_name,
            true,
        );
    }

    /* database name */
    if !MyProcPort.is_null() {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"dbname".as_ptr(),
            (*MyProcPort).database_name,
            true,
        );
    }

    /* Process ID */
    if MyProcPid != 0 {
        appendJSONKeyValueFmt!(buf.as_mut_ptr(), c"pid".as_ptr(), false, "%d", MyProcPid);
    }

    /* Remote host and port */
    if !MyProcPort.is_null() && !(*MyProcPort).remote_host.is_null() {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"remote_host".as_ptr(),
            (*MyProcPort).remote_host,
            true,
        );
        if !(*MyProcPort).remote_port.is_null()
            && *(*MyProcPort).remote_port.offset(0) != b'\0' as c_char
        {
            appendJSONKeyValue(
                buf.as_mut_ptr(),
                c"remote_port".as_ptr(),
                (*MyProcPort).remote_port,
                false,
            );
        }
    }

    /* Session id */
    /* "%" PRIx64 ".%x": MyStartTime is a pg_time_t (int64), MyProcPid an int */
    appendJSONKeyValueFmt!(
        buf.as_mut_ptr(),
        c"session_id".as_ptr(),
        true,
        "%llx.%x",
        MyStartTime as uint64,
        MyProcPid as c_uint
    );

    /* Line number */
    appendJSONKeyValueFmt!(
        buf.as_mut_ptr(),
        c"line_num".as_ptr(),
        false,
        "%ld",
        log_line_number
    );

    /* PS display */
    if !MyProcPort.is_null() {
        let mut msgbuf = MaybeUninit::<StringInfoData>::uninit();
        let psdisp: *const c_char;
        let mut displen: c_int = 0;

        initStringInfo(msgbuf.as_mut_ptr());
        psdisp = get_ps_display(&raw mut displen);
        appendBinaryStringInfo(msgbuf.as_mut_ptr(), psdisp.cast(), displen);
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"ps".as_ptr(),
            (*msgbuf.as_ptr()).data,
            true,
        );

        pfree((*msgbuf.as_ptr()).data.cast());
    }

    /* session start timestamp */
    start_time = get_formatted_start_time();
    appendJSONKeyValue(
        buf.as_mut_ptr(),
        c"session_start".as_ptr(),
        start_time,
        true,
    );

    /* Virtual transaction id */
    /* keep VXID format in sync with lockfuncs.c */
    if !MyProc.is_null() && (*MyProc).vxid.procNumber != INVALID_PROC_NUMBER {
        appendJSONKeyValueFmt!(
            buf.as_mut_ptr(),
            c"vxid".as_ptr(),
            true,
            "%d/%u",
            (*MyProc).vxid.procNumber,
            (*MyProc).vxid.lxid
        );
    }

    /* Transaction id */
    appendJSONKeyValueFmt!(
        buf.as_mut_ptr(),
        c"txid".as_ptr(),
        false,
        "%u",
        GetTopTransactionIdIfAny()
    );

    /* Error severity */
    if (*edata).elevel != 0 {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"error_severity".as_ptr(),
            error_severity((*edata).elevel),
            true,
        );
    }

    /* SQL state code */
    if (*edata).sqlerrcode != 0 {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"state_code".as_ptr(),
            unpack_sql_state((*edata).sqlerrcode),
            true,
        );
    }

    /* errmessage */
    appendJSONKeyValue(
        buf.as_mut_ptr(),
        c"message".as_ptr(),
        (*edata).message,
        true,
    );

    /* errdetail or error_detail log */
    if !(*edata).detail_log.is_null() {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"detail".as_ptr(),
            (*edata).detail_log,
            true,
        );
    } else {
        appendJSONKeyValue(buf.as_mut_ptr(), c"detail".as_ptr(), (*edata).detail, true);
    }

    /* errhint */
    if !(*edata).hint.is_null() {
        appendJSONKeyValue(buf.as_mut_ptr(), c"hint".as_ptr(), (*edata).hint, true);
    }

    /* internal query */
    if !(*edata).internalquery.is_null() {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"internal_query".as_ptr(),
            (*edata).internalquery,
            true,
        );
    }

    /* if printed internal query, print internal pos too */
    if (*edata).internalpos > 0 && !(*edata).internalquery.is_null() {
        appendJSONKeyValueFmt!(
            buf.as_mut_ptr(),
            c"internal_position".as_ptr(),
            false,
            "%d",
            (*edata).internalpos
        );
    }

    /* errcontext */
    if !(*edata).context.is_null() && !(*edata).hide_ctx {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"context".as_ptr(),
            (*edata).context,
            true,
        );
    }

    /* user query --- only reported if not disabled by the caller */
    if check_log_of_query(edata) {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"statement".as_ptr(),
            debug_query_string,
            true,
        );
        if (*edata).cursorpos > 0 {
            appendJSONKeyValueFmt!(
                buf.as_mut_ptr(),
                c"cursor_position".as_ptr(),
                false,
                "%d",
                (*edata).cursorpos
            );
        }
    }

    /* file error location */
    /* PGERROR_VERBOSE is an enumerator, an int in C */
    if Log_error_verbosity >= PGERROR_VERBOSE as c_int {
        if !(*edata).funcname.is_null() {
            appendJSONKeyValue(
                buf.as_mut_ptr(),
                c"func_name".as_ptr(),
                (*edata).funcname,
                true,
            );
        }
        if !(*edata).filename.is_null() {
            appendJSONKeyValue(
                buf.as_mut_ptr(),
                c"file_name".as_ptr(),
                (*edata).filename,
                true,
            );
            appendJSONKeyValueFmt!(
                buf.as_mut_ptr(),
                c"file_line_num".as_ptr(),
                false,
                "%d",
                (*edata).lineno
            );
        }
    }

    /* Application name */
    if !application_name.is_null() && *application_name.offset(0) != b'\0' as c_char {
        appendJSONKeyValue(
            buf.as_mut_ptr(),
            c"application_name".as_ptr(),
            application_name,
            true,
        );
    }

    /* backend type */
    appendJSONKeyValue(
        buf.as_mut_ptr(),
        c"backend_type".as_ptr(),
        get_backend_type_for_log(),
        true,
    );

    /* leader PID */
    if !MyProc.is_null() {
        let leader: *mut PGPROC = (*MyProc).lockGroupLeader;

        /*
         * Show the leader only for active parallel workers.  This leaves out
         * the leader of a parallel group.
         */
        if !leader.is_null() && (*leader).pid != MyProcPid {
            appendJSONKeyValueFmt!(
                buf.as_mut_ptr(),
                c"leader_pid".as_ptr(),
                false,
                "%d",
                (*leader).pid
            );
        }
    }

    /* query id */
    /* "%" PRId64 */
    appendJSONKeyValueFmt!(
        buf.as_mut_ptr(),
        c"query_id".as_ptr(),
        false,
        "%lld",
        pgstat_get_my_query_id()
    );

    /* Finish string */
    appendStringInfoChar(buf.as_mut_ptr(), b'}' as c_char);
    appendStringInfoChar(buf.as_mut_ptr(), b'\n' as c_char);

    /* If in the syslogger process, try to write messages direct to file */
    if syslogger_setup_done {
        write_syslogger_file(
            (*buf.as_ptr()).data,
            (*buf.as_ptr()).len,
            LOG_DESTINATION_JSONLOG,
        );
    } else {
        write_pipe_chunks(
            (*buf.as_ptr()).data,
            (*buf.as_ptr()).len,
            LOG_DESTINATION_JSONLOG,
        );
    }

    pfree((*buf.as_ptr()).data.cast());
}
