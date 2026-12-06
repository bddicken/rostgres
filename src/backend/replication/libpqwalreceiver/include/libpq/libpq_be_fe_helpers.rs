//! Twins of the static inline functions of
//! src/include/libpq/libpq-be-fe-helpers.h that libpqwalreceiver.c uses.
//!
//! Above the header's last two lines (`#undef PGresult` ... `#define
//! PQresultErrorMessage libpqsrv_PQresultErrorMessage`, around
//! libpqsrv_notice_receiver), the header sees libpq-be-fe.h's defines, so
//! that `PGresult`, `PQclear`, `PQgetResult` and `PQresultStatus` in its
//! functions are the wrappers of libpq-be-fe.h; the twins call those by
//! their own names (see libpq_be_fe.rs).  libpqsrv_notice_receiver sees
//! libpq's own PGresult and PQresultErrorMessage.  Only the functions the
//! module uses have twins.
//!
//! The header's `#ifdef WIN32` code is written under `cfg(windows)`, a
//! platform no build of the port has run on.

use core::ffi::{c_char, c_int, c_void};
use core::ptr;

use pg_sys::libc::strlen;
use pg_sys::libpq_fe::*;
use pg_sys::*;

use super::libpq_be_fe::*;

/*
 * Ensures that the provided conninfo options are considered safe for use by
 * server-side proxies (FDWs, subscriptions, et al).
 *
 * Server extensions should call this function, which will ereport(ERROR) if an
 * unblessed libpq parameter has been passed, before calling libpqsrv_connect or
 * its variants. This keeps new options from later libpq versions from breaking
 * security assumptions for existing releases during a platform library update.
 *
 * Note that the list of blessed options is subject to change during minor
 * version updates within a major release line.
 */
#[inline]
pub unsafe fn libpqsrv_check_proxy_conninfo_opts(opts: *const PQconninfoOption) {
    pg_func!(libpqsrv_check_proxy_conninfo_opts);
    let mut opt: *const PQconninfoOption;

    opt = opts;
    while !(*opt).keyword.is_null() {
        if !(*opt).val.is_null() && !libpqsrv_is_valid_proxy_option((*opt).keyword) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied to set connection option \"%s\"",
                    (*opt).keyword
                )
            );
        }
        opt = opt.add(1);
    }
}

/*
 * Like libpqsrv_check_proxy_conninfo_opts() above, but additionally parses the
 * conninfo string for the caller.
 */
#[inline]
pub unsafe fn libpqsrv_check_proxy_conninfo(conninfo: *const c_char) {
    pg_func!(libpqsrv_check_proxy_conninfo);
    let options: *mut PQconninfoOption;
    /* uninitialized in the C; PQconninfoParse() always sets it */
    let mut error: *mut c_char = ptr::null_mut();

    options = PQconninfoParse(conninfo, &raw mut error);

    let mut pg_try = PG_TRY(|| {
        if options.is_null() {
            /*
             * Most likely an invalid connection string, but it could also be
             * memory problems. The message and detail here are chosen to
             * mimic the historical behavior of dblink.
             */
            ereport!(
                ERROR,
                if !error.is_null() {
                    errcode(ERRCODE_SQLCLIENT_UNABLE_TO_ESTABLISH_SQLCONNECTION)
                } else {
                    errcode(ERRCODE_OUT_OF_MEMORY)
                },
                errmsg!("could not establish connection"),
                if !error.is_null() {
                    errdetail_internal!("%s", pchomp(error))
                } else {
                    errdetail!("out of memory")
                }
            );
        }

        libpqsrv_check_proxy_conninfo_opts(options);
    });
    PG_FINALLY(&mut pg_try);
    {
        if !error.is_null() {
            PQfreemem(error as *mut c_void);
        }
        if !options.is_null() {
            PQconninfoFree(options);
        }
    }
    PG_END_TRY(pg_try);
}

/*
 * Start a connection using PQconnectStartParams().
 *
 * See libpqsrv_connect_start() for the resource-lifetime rules.
 */
#[inline]
pub unsafe fn libpqsrv_connect_params_start(
    keywords: *const *const c_char,
    values: *const *const c_char,
    expand_dbname: c_int,
) -> *mut PGconn {
    libpqsrv_connect_prepare();

    return PQconnectStartParams(keywords, values, expand_dbname);
}

/*
 * PQfinish() wrapper that additionally releases the reserved file descriptor.
 *
 * It is allowed to call this with NULL only when the external FD reservation
 * has already been released, for example after calling
 * libpqsrv_connect_complete() with a NULL connection.
 */
#[inline]
pub unsafe fn libpqsrv_disconnect(conn: *mut PGconn) {
    /*
     * If no connection was established, we haven't reserved an FD for it (or
     * already released it). This rule makes it easier to write PG_CATCH()
     * handlers for this facility's users.
     *
     * See also libpqsrv_connect_complete().
     */
    if conn.is_null() {
        return;
    }

    ReleaseExternalFD();
    PQfinish(conn);
}

/* lower-level connection helper functions follow */

/*
 * Helper function for all connection establishment functions.
 */
#[inline]
pub unsafe fn libpqsrv_connect_prepare() {
    pg_func!(libpqsrv_connect_prepare);
    /*
     * We must obey fd.c's limit on non-virtual file descriptors.  Assume that
     * a PGconn represents one long-lived FD.  (Doing this here also ensures
     * that VFDs are closed if needed to make room.)
     */
    if !AcquireExternalFD() {
        #[cfg(not(windows))] /* can't write #if within ereport() macro */
        ereport!(
            ERROR,
            errcode(ERRCODE_SQLCLIENT_UNABLE_TO_ESTABLISH_SQLCONNECTION),
            errmsg!("could not establish connection"),
            errdetail!("There are too many open files on the local server."),
            errhint!("Raise the server's \"max_files_per_process\" and/or \"ulimit -n\" limits.")
        );
        #[cfg(windows)]
        ereport!(
            ERROR,
            errcode(ERRCODE_SQLCLIENT_UNABLE_TO_ESTABLISH_SQLCONNECTION),
            errmsg!("could not establish connection"),
            errdetail!("There are too many open files on the local server."),
            errhint!("Raise the server's \"max_files_per_process\" setting.")
        );
    }
}

/*
 * Complete a connection started by libpqsrv_connect_start() or
 * libpqsrv_connect_params_start().
 */
#[inline]
pub unsafe fn libpqsrv_connect_complete(conn: *mut PGconn, wait_event_info: uint32) {
    /*
     * With conn == NULL libpqsrv_disconnect() wouldn't release the FD. So do
     * that here.
     */
    if conn.is_null() {
        ReleaseExternalFD();
        return;
    }

    /*
     * Can't wait without a socket. Note that we don't want to close the libpq
     * connection yet, so callers can emit a useful error.
     */
    if PQstatus(conn) == CONNECTION_BAD {
        return;
    }

    /*
     * WaitLatchOrSocket() can conceivably fail, handle that case here instead
     * of requiring all callers to do so.
     */
    let mut pg_try = PG_TRY(|| {
        let mut status: PostgresPollingStatusType;

        /*
         * Poll connection until we have OK or FAILED status.
         *
         * Per spec for PQconnectPoll, first wait till socket is write-ready.
         */
        status = PGRES_POLLING_WRITING;
        while status != PGRES_POLLING_OK && status != PGRES_POLLING_FAILED {
            let io_flag: c_int;
            let rc: c_int;

            if status == PGRES_POLLING_READING {
                io_flag = WL_SOCKET_READABLE;
            }
            /* #ifdef WIN32 */
            /*
             * Windows needs a different test while waiting for
             * connection-made
             */
            else if cfg!(windows) && PQstatus(conn) == CONNECTION_STARTED {
                io_flag = WL_SOCKET_CONNECTED;
            }
            /* #endif */
            else {
                io_flag = WL_SOCKET_WRITEABLE;
            }

            rc = WaitLatchOrSocket(
                MyLatch,
                WL_EXIT_ON_PM_DEATH | WL_LATCH_SET | io_flag,
                PQsocket(conn),
                0,
                wait_event_info,
            );

            /* Interrupted? */
            if (rc & WL_LATCH_SET) != 0 {
                ResetLatch(MyLatch);
                CHECK_FOR_INTERRUPTS();
            }

            /* If socket is ready, advance the libpq state machine */
            if (rc & io_flag) != 0 {
                status = PQconnectPoll(conn);
            }
        }
    });
    if PG_CATCH(&mut pg_try) {
        /*
         * If an error is thrown here, the callers won't call
         * libpqsrv_disconnect() with a conn, so release resources
         * immediately.
         */
        ReleaseExternalFD();
        PQfinish(conn);

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);
}

/*
 * PQexec() wrapper that processes interrupts.
 *
 * Unless PQsetnonblocking(conn, 1) is in effect, this can't process
 * interrupts while pushing the query text to the server.  Consider that
 * setting if query strings can be long relative to TCP buffer size.
 *
 * This has the preconditions of PQsendQuery(), not those of PQexec().  Most
 * notably, PQexec() would silently discard any prior query results.
 */
#[inline]
pub unsafe fn libpqsrv_exec(
    conn: *mut PGconn,
    query: *const c_char,
    wait_event_info: uint32,
) -> *mut libpqsrv_PGresult {
    if PQsendQuery(conn, query) == 0 {
        return ptr::null_mut();
    }
    return libpqsrv_get_result_last(conn, wait_event_info);
}

/*
 * Like PQexec(), loop over PQgetResult() until it returns NULL or another
 * terminal state.  Return the last non-NULL result or the terminal state.
 */
#[inline]
pub unsafe fn libpqsrv_get_result_last(
    conn: *mut PGconn,
    wait_event_info: uint32,
) -> *mut libpqsrv_PGresult {
    let mut lastResult: *mut libpqsrv_PGresult = ptr::null_mut();

    loop {
        /* Wait for, and collect, the next PGresult. */
        let result: *mut libpqsrv_PGresult;

        result = libpqsrv_get_result(conn, wait_event_info);
        if result.is_null() {
            break; /* query is complete, or failure */
        }

        /*
         * Emulate PQexec()'s behavior of returning the last result when there
         * are many.
         */
        libpqsrv_PQclear(lastResult);
        lastResult = result;

        if libpqsrv_PQresultStatus(lastResult) == PGRES_COPY_IN
            || libpqsrv_PQresultStatus(lastResult) == PGRES_COPY_OUT
            || libpqsrv_PQresultStatus(lastResult) == PGRES_COPY_BOTH
            || PQstatus(conn) == CONNECTION_BAD
        {
            break;
        }
    }
    return lastResult;
}

/*
 * Perform the equivalent of PQgetResult(), but watch for interrupts.
 */
#[inline]
pub unsafe fn libpqsrv_get_result(
    conn: *mut PGconn,
    wait_event_info: uint32,
) -> *mut libpqsrv_PGresult {
    /*
     * Collect data until PQgetResult is ready to get the result without
     * blocking.
     */
    while PQisBusy(conn) != 0 {
        let rc: c_int;

        rc = WaitLatchOrSocket(
            MyLatch,
            WL_EXIT_ON_PM_DEATH | WL_LATCH_SET | WL_SOCKET_READABLE,
            PQsocket(conn),
            0,
            wait_event_info,
        );

        /* Interrupted? */
        if (rc & WL_LATCH_SET) != 0 {
            ResetLatch(MyLatch);
            CHECK_FOR_INTERRUPTS();
        }

        /* Consume whatever data is available from the socket */
        if PQconsumeInput(conn) == 0 {
            /* trouble; expect PQgetResult() to return NULL */
            break;
        }
    }

    /* Now we can collect and return the next PGresult */
    return libpqsrv_PQgetResult(conn);
}

/*
 * libpqsrv_notice_receiver
 *
 * Custom notice receiver for libpq connections.
 *
 * This function is intended to be set via PQsetNoticeReceiver() so that
 * NOTICE, WARNING, and similar messages from the connection are reported via
 * ereport(), instead of being printed to stderr.
 *
 * Because this will be called from libpq with a "real" (not wrapped)
 * PGresult, we need to temporarily ignore libpq-be-fe.h's wrapper macros
 * for PGresult and also PQresultErrorMessage, and put back the wrappers
 * afterwards.  That's not pretty, but there seems no better alternative.
 */
/* #undef PGresult */
/* #undef PQresultErrorMessage */

/// Passed to libpq as the PQnoticeReceiver; a function of the module.
pub unsafe extern "C" fn libpqsrv_notice_receiver(arg: *mut c_void, res: *const PGresult) {
    pg_func!(libpqsrv_notice_receiver);
    let message: *const c_char;
    let mut len: c_int;
    let prefix: *const c_char = arg as *const c_char;

    /*
     * Trim the trailing newline from the message text returned from
     * PQresultErrorMessage(), as it always includes one, to produce cleaner
     * log output.
     */
    message = PQresultErrorMessage(res);
    len = strlen(message) as c_int;
    /* len > 0, so len - 1 cannot overflow */
    if len > 0 && *message.offset((len - 1) as isize) == b'\n' as c_char {
        len -= 1;
    }

    /*
     * Omit the local statement and context from each remote message. They can
     * help identify the caller, but repeating them for every message could
     * greatly increase log volume.
     */
    ereport!(
        LOG,
        errmsg_internal!("%s: %.*s", prefix, len, message),
        errhidestmt(true),
        errhidecontext(true)
    );
}

/* #define PGresult libpqsrv_PGresult */
/* #define PQresultErrorMessage libpqsrv_PQresultErrorMessage */
