/*-------------------------------------------------------------------------
 *
 * csvlog.rs
 *	  CSV logging
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/error/csvlog.rs
 *
 * Ported from csvlog.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uint};
use core::mem::MaybeUninit;

use pg_sys::*;

pg_check_decl!(write_csvlog(_));

/*
 * append a CSV'd version of a string to a StringInfo
 * We use the PostgreSQL defaults for CSV, i.e. quote = escape = '"'
 * If it's NULL, append nothing.
 */
#[inline]
unsafe fn appendCSVLiteral(buf: StringInfo, data: *const c_char) {
    let mut p: *const c_char = data;
    let mut c: c_char;

    /* avoid confusing an empty string with NULL */
    if p.is_null() {
        return;
    }

    appendStringInfoCharMacro(buf, b'"' as c_char);
    loop {
        c = *p;
        p = p.add(1);
        if c == b'\0' as c_char {
            break;
        }
        if c == b'"' as c_char {
            appendStringInfoCharMacro(buf, b'"' as c_char);
        }
        appendStringInfoCharMacro(buf, c);
    }
    appendStringInfoCharMacro(buf, b'"' as c_char);
}

/*
 * write_csvlog -- Generate and write CSV log entry
 *
 * Constructs the error message, depending on the Errordata it gets, in a CSV
 * format which is described in doc/src/sgml/config.sgml.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn write_csvlog(edata: *mut ErrorData) {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut print_stmt: bool =
        false;

    /* static counter for line numbers */
    static mut log_line_number: c_long = 0;

    /* has counter been reset in current process? */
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

    /* timestamp with milliseconds */
    appendStringInfoString(buf.as_mut_ptr(), get_formatted_log_time());
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* username */
    if !MyProcPort.is_null() {
        appendCSVLiteral(buf.as_mut_ptr(), (*MyProcPort).user_name);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* database name */
    if !MyProcPort.is_null() {
        appendCSVLiteral(buf.as_mut_ptr(), (*MyProcPort).database_name);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* Process id  */
    if MyProcPid != 0 {
        appendStringInfo!(buf.as_mut_ptr(), "%d", MyProcPid);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* Remote host and port */
    if !MyProcPort.is_null() && !(*MyProcPort).remote_host.is_null() {
        appendStringInfoChar(buf.as_mut_ptr(), b'"' as c_char);
        appendStringInfoString(buf.as_mut_ptr(), (*MyProcPort).remote_host);
        if !(*MyProcPort).remote_port.is_null()
            && *(*MyProcPort).remote_port.offset(0) != b'\0' as c_char
        {
            appendStringInfoChar(buf.as_mut_ptr(), b':' as c_char);
            appendStringInfoString(buf.as_mut_ptr(), (*MyProcPort).remote_port);
        }
        appendStringInfoChar(buf.as_mut_ptr(), b'"' as c_char);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* session id */
    /* "%" PRIx64 ".%x": MyStartTime is a pg_time_t (int64), MyProcPid an int */
    appendStringInfo!(
        buf.as_mut_ptr(),
        "%llx.%x",
        MyStartTime as uint64,
        MyProcPid as c_uint
    );
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* Line number */
    appendStringInfo!(buf.as_mut_ptr(), "%ld", log_line_number);
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* PS display */
    if !MyProcPort.is_null() {
        let mut msgbuf = MaybeUninit::<StringInfoData>::uninit();
        let psdisp: *const c_char;
        let mut displen: c_int = 0;

        initStringInfo(msgbuf.as_mut_ptr());

        psdisp = get_ps_display(&raw mut displen);
        appendBinaryStringInfo(msgbuf.as_mut_ptr(), psdisp.cast(), displen);
        appendCSVLiteral(buf.as_mut_ptr(), (*msgbuf.as_ptr()).data);

        pfree((*msgbuf.as_ptr()).data.cast());
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* session start timestamp */
    appendStringInfoString(buf.as_mut_ptr(), get_formatted_start_time());
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* Virtual transaction id */
    /* keep VXID format in sync with lockfuncs.c */
    if !MyProc.is_null() && (*MyProc).vxid.procNumber != INVALID_PROC_NUMBER {
        appendStringInfo!(
            buf.as_mut_ptr(),
            "%d/%u",
            (*MyProc).vxid.procNumber,
            (*MyProc).vxid.lxid
        );
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* Transaction id */
    appendStringInfo!(buf.as_mut_ptr(), "%u", GetTopTransactionIdIfAny());
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* Error severity */
    appendStringInfoString(buf.as_mut_ptr(), gettext(error_severity((*edata).elevel)));
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* SQL state code */
    appendStringInfoString(buf.as_mut_ptr(), unpack_sql_state((*edata).sqlerrcode));
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* errmessage */
    appendCSVLiteral(buf.as_mut_ptr(), (*edata).message);
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* errdetail or errdetail_log */
    if !(*edata).detail_log.is_null() {
        appendCSVLiteral(buf.as_mut_ptr(), (*edata).detail_log);
    } else {
        appendCSVLiteral(buf.as_mut_ptr(), (*edata).detail);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* errhint */
    appendCSVLiteral(buf.as_mut_ptr(), (*edata).hint);
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* internal query */
    appendCSVLiteral(buf.as_mut_ptr(), (*edata).internalquery);
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* if printed internal query, print internal pos too */
    if (*edata).internalpos > 0 && !(*edata).internalquery.is_null() {
        appendStringInfo!(buf.as_mut_ptr(), "%d", (*edata).internalpos);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* errcontext */
    if !(*edata).hide_ctx {
        appendCSVLiteral(buf.as_mut_ptr(), (*edata).context);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* user query --- only reported if not disabled by the caller */
    print_stmt = check_log_of_query(edata);
    if print_stmt {
        appendCSVLiteral(buf.as_mut_ptr(), debug_query_string);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);
    if print_stmt && (*edata).cursorpos > 0 {
        appendStringInfo!(buf.as_mut_ptr(), "%d", (*edata).cursorpos);
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* file error location */
    /* PGERROR_VERBOSE is an enumerator, an int in C */
    if Log_error_verbosity >= PGERROR_VERBOSE as c_int {
        let mut msgbuf = MaybeUninit::<StringInfoData>::uninit();

        initStringInfo(msgbuf.as_mut_ptr());

        if !(*edata).funcname.is_null() && !(*edata).filename.is_null() {
            appendStringInfo!(
                msgbuf.as_mut_ptr(),
                "%s, %s:%d",
                (*edata).funcname,
                (*edata).filename,
                (*edata).lineno
            );
        } else if !(*edata).filename.is_null() {
            appendStringInfo!(
                msgbuf.as_mut_ptr(),
                "%s:%d",
                (*edata).filename,
                (*edata).lineno
            );
        }
        appendCSVLiteral(buf.as_mut_ptr(), (*msgbuf.as_ptr()).data);
        pfree((*msgbuf.as_ptr()).data.cast());
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* application name */
    if !application_name.is_null() {
        appendCSVLiteral(buf.as_mut_ptr(), application_name);
    }

    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* backend type */
    appendCSVLiteral(buf.as_mut_ptr(), get_backend_type_for_log());
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* leader PID */
    if !MyProc.is_null() {
        let leader: *mut PGPROC = (*MyProc).lockGroupLeader;

        /*
         * Show the leader only for active parallel workers.  This leaves out
         * the leader of a parallel group.
         */
        if !leader.is_null() && (*leader).pid != MyProcPid {
            appendStringInfo!(buf.as_mut_ptr(), "%d", (*leader).pid);
        }
    }
    appendStringInfoChar(buf.as_mut_ptr(), b',' as c_char);

    /* query id */
    /* "%" PRId64 */
    appendStringInfo!(buf.as_mut_ptr(), "%lld", pgstat_get_my_query_id());

    appendStringInfoChar(buf.as_mut_ptr(), b'\n' as c_char);

    /* If in the syslogger process, try to write messages direct to file */
    if syslogger_setup_done {
        write_syslogger_file(
            (*buf.as_ptr()).data,
            (*buf.as_ptr()).len,
            LOG_DESTINATION_CSVLOG,
        );
    } else {
        write_pipe_chunks(
            (*buf.as_ptr()).data,
            (*buf.as_ptr()).len,
            LOG_DESTINATION_CSVLOG,
        );
    }

    pfree((*buf.as_ptr()).data.cast());
}
