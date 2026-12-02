/*-------------------------------------------------------------------------
 *
 * backend_startup.rs
 *	  Backend startup code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/tcop/backend_startup.rs
 *
 * Ported from backend_startup.c.
 *
 * Port notes.
 *
 * The C's forward declarations of its static functions have no
 * counterpart.  process_startup_packet_die (a signal handler, through
 * pqsignal()) and StartupPacketTimeoutHandler (through RegisterTimeout())
 * are private `unsafe extern "C" fn`s with the C's parameter types; each
 * calls _exit(1) and nothing else, as the C's do.  Nothing compares their
 * addresses.  PendingCancelRequest is the C's private struct, #[repr(C)],
 * with its layout (from a C program compiled against the oracle's headers)
 * asserted below.  The two static const option tables of
 * validate_log_connections_options are immutable statics in a wrapper type
 * that is Sync: every name points to a string literal.
 *
 * #ifdef USE_SSL, ENABLE_GSS, EXEC_BACKEND and USE_INJECTION_POINTS are cfgs
 * of the same names (src/pg_sys/build.rs).  The C's `goto reject`, `goto
 * retry`, `goto fail` and `goto next` are labelled blocks and a labelled
 * loop: `break 'reject`, `continue 'retry`, `break 'fail`, `break 'next`.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{NI_MAXHOST, NI_NUMERICHOST, errno, memcpy, strcmp, strlen, strncmp, strspn};
use pg_sys::*;

pg_check_decl!(BackendMain(_, _));
pg_check_decl!(check_log_connections(_, _, _));
pg_check_decl!(assign_log_connections(_, _));

/* GUCs */
#[unsafe(no_mangle)]
pub static mut Trace_connection_negotiation: bool = false;
#[unsafe(no_mangle)]
pub static mut log_connections: uint32 = 0;
#[unsafe(no_mangle)]
pub static mut log_connections_string: *mut c_char = null_mut();

/* Other globals */

/*
 * ConnectionTiming stores timestamps of various points in connection
 * establishment and setup.
 * ready_for_use is initialized to a special value here so we can check if
 * we've already set it before doing so in PostgresMain().
 */
#[unsafe(no_mangle)]
pub static mut conn_timing: ConnectionTiming = ConnectionTiming {
    socket_create: 0,
    ready_for_use: TIMESTAMP_MINUS_INFINITY,
    fork_start: 0,
    fork_end: 0,
    auth_start: 0,
    auth_end: 0,
};

/* The exported variables have the types tcop/backend_startup.h declares. */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::Trace_connection_negotiation,
            &raw mut Trace_connection_negotiation,
        ];
        let _: [*mut uint32; 2] = [&raw mut pg_sys::log_connections, &raw mut log_connections];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::log_connections_string,
            &raw mut log_connections_string,
        ];
        let _: [*mut ConnectionTiming; 2] = [&raw mut pg_sys::conn_timing, &raw mut conn_timing];
    }
};

/*
 * Cancel request parsed from a startup packet.
 */
const STARTUP_CANCEL_KEY_MAX: c_int = 256;
#[repr(C)]
struct PendingCancelRequest {
    valid: bool,
    backendPID: c_int,
    cancel_key_len: c_int,
    cancel_key: [uint8; STARTUP_CANCEL_KEY_MAX as usize],
}

/* The C's layout (sizeof and offsetof against the oracle's headers). */
const _: () = assert!(size_of::<PendingCancelRequest>() == 268);
const _: () = assert!(offset_of!(PendingCancelRequest, valid) == 0);
const _: () = assert!(offset_of!(PendingCancelRequest, backendPID) == 4);
const _: () = assert!(offset_of!(PendingCancelRequest, cancel_key_len) == 8);
const _: () = assert!(offset_of!(PendingCancelRequest, cancel_key) == 12);

/*
 * Entry point for a new backend process.
 *
 * Initialize the connection, read the startup packet, authenticate the
 * client, and start the main processing loop.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackendMain(startup_data: *const c_void, startup_data_len: usize) {
    pg_func!(BackendMain);

    let bsdata: *const BackendStartupData = startup_data.cast();

    Assert!(startup_data_len == size_of::<BackendStartupData>());
    Assert!(!MyClientSocket.is_null());

    #[cfg(EXEC_BACKEND)]
    {
        /*
         * Need to reinitialize the SSL library in the backend, since the context
         * structures contain function pointers and cannot be passed through the
         * parameter file.
         *
         * If for some reason reload fails (maybe the user installed broken key
         * files), soldier on without SSL; that's better than all connections
         * becoming impossible.
         *
         * XXX should we do this in all child processes?  For the moment it's
         * enough to do it in backend children.
         */
        #[cfg(USE_SSL)]
        {
            if EnableSSL {
                if secure_initialize(false) == 0 {
                    LoadedSSL = true;
                } else {
                    ereport!(
                        LOG,
                        errmsg!("SSL configuration could not be loaded in child process")
                    );
                }
            }
        }
    }

    /* Perform additional initialization and collect startup packet */
    BackendInitialize(MyClientSocket, (*bsdata).canAcceptConnections);

    /*
     * Create a per-backend PGPROC struct in shared memory.  We must do this
     * before we can use LWLocks or access any shared memory.
     */
    InitProcess();

    /*
     * Make sure we aren't in PostmasterContext anymore.  (We can't delete it
     * just yet, though, because InitPostgres will need the HBA data.)
     */
    MemoryContextSwitchTo(TopMemoryContext);

    PostgresMain((*MyProcPort).database_name, (*MyProcPort).user_name);
}

/*
 * BackendInitialize -- initialize an interactive (postmaster-child)
 *				backend process, and collect the client's startup packet.
 *
 * returns: nothing.  Will not return at all if there's any failure.
 *
 * Note: this code does not depend on having any access to shared memory.
 * Indeed, our approach to SIGTERM/timeout handling *requires* that
 * shared memory not have been touched yet; see comments within.
 * In the EXEC_BACKEND case, we are physically attached to shared memory
 * but have not yet set up most of our local pointers to shmem structures.
 *
 * Kept out of line, as clang keeps the C's static function.  Left to itself
 * rustc inlines it into BackendMain, whose frame then holds remote_host and
 * remote_port (about 1.4 kB on arm64) for the whole life of the backend,
 * under PostgresMain: a recursive SQL function then reaches max_stack_depth
 * three levels sooner than in 19.0, and the regression test
 * infinite_recurse reports a shorter error context than the oracle.
 */
#[inline(never)]
unsafe fn BackendInitialize(client_sock: *mut ClientSocket, cac: CAC_state) {
    pg_func!(BackendInitialize);

    let mut status: c_int;
    let ret: c_int;
    let port: *mut Port;
    let mut remote_host: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize]; /* uninitialized in the C */
    let mut remote_port: [c_char; NI_MAXSERV as usize] = [0; NI_MAXSERV as usize]; /* uninitialized in the C */
    let mut ps_data: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let oldcontext: MemoryContext;
    let mut cancel_req: PendingCancelRequest = MaybeUninit::zeroed().assume_init(); /* = {0} */

    /* Tell fd.c about the long-lived FD associated with the client_sock */
    ReserveExternalFD();

    /*
     * PreAuthDelay is a debugging aid for investigating problems in the
     * authentication cycle: it can be set in postgresql.conf to allow time to
     * attach to the newly-forked backend with a debugger.  (See also
     * PostAuthDelay, which we allow clients to pass through PGOPTIONS, but it
     * is not honored until after authentication.)
     */
    if PreAuthDelay > 0 {
        pg_usleep((PreAuthDelay as c_long).wrapping_mul(1000000));
    }

    /* This flag will remain set until InitPostgres finishes authentication */
    ClientAuthInProgress = true; /* limit visibility of log messages */

    /*
     * Initialize libpq and enable reporting of ereport errors to the client.
     * Must do this now because authentication uses libpq to send messages.
     *
     * The Port structure and all data structures attached to it are allocated
     * in TopMemoryContext, so that they survive into PostgresMain execution.
     * We need not worry about leaking this storage on failure, since we
     * aren't in the postmaster process anymore.
     */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);
    MyProcPort = pq_init(client_sock);
    port = MyProcPort;
    MemoryContextSwitchTo(oldcontext);

    whereToSendOutput = DestRemote; /* now safe to ereport to client */

    /* set these to empty in case they are needed before we set them up */
    (*port).remote_host = c"".as_ptr().cast_mut();
    (*port).remote_port = c"".as_ptr().cast_mut();

    /*
     * We arrange to do _exit(1) if we receive SIGTERM or timeout while trying
     * to collect the startup packet; while SIGQUIT results in _exit(2).
     * Otherwise the postmaster cannot shutdown the database FAST or IMMED
     * cleanly if a buggy client fails to send the packet promptly.
     *
     * Exiting with _exit(1) is only possible because we have not yet touched
     * shared memory; therefore no outside-the-process state needs to get
     * cleaned up.
     */
    pqsignal(SIGTERM, Some(process_startup_packet_die));
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    InitializeTimeouts(); /* establishes SIGALRM handler */
    sigprocmask(SIG_SETMASK, &raw const StartupBlockSig, null_mut());

    /*
     * Get the remote host name and port for logging and status display.
     */
    remote_host[0] = b'\0' as c_char;
    remote_port[0] = b'\0' as c_char;
    ret = pg_getnameinfo_all(
        &raw const (*port).raddr.addr,
        (*port).raddr.salen as c_int,
        remote_host.as_mut_ptr(),
        size_of::<[c_char; NI_MAXHOST as usize]>() as c_int,
        remote_port.as_mut_ptr(),
        size_of::<[c_char; NI_MAXSERV as usize]>() as c_int,
        (if log_hostname { 0 } else { NI_NUMERICHOST }) | NI_NUMERICSERV,
    );
    if ret != 0 {
        ereport!(
            WARNING,
            errmsg_internal!("pg_getnameinfo_all() failed: %s", gai_strerror(ret))
        );
    }

    /*
     * Save remote_host and remote_port in port structure (after this, they
     * will appear in log_line_prefix data for log messages).
     */
    (*port).remote_host = MemoryContextStrdup(TopMemoryContext, remote_host.as_ptr());
    (*port).remote_port = MemoryContextStrdup(TopMemoryContext, remote_port.as_ptr());

    /* And now we can log that the connection was received, if enabled */
    if log_connections & LOG_CONNECTION_RECEIPT as uint32 != 0 {
        if remote_port[0] != 0 {
            ereport!(
                LOG,
                errmsg!(
                    "connection received: host=%s port=%s",
                    remote_host.as_ptr(),
                    remote_port.as_ptr()
                )
            );
        } else {
            ereport!(
                LOG,
                errmsg!("connection received: host=%s", remote_host.as_ptr())
            );
        }
    }

    /* For testing client error handling */
    #[cfg(USE_INJECTION_POINTS)]
    {
        INJECTION_POINT(c"backend-initialize".as_ptr(), null_mut());
        if IS_INJECTION_POINT_ATTACHED(c"backend-initialize-v2-error".as_ptr()) {
            /*
             * This simulates an early error from a pre-v14 server, which used the
             * version 2 protocol for any errors that occurred before processing
             * the startup packet.
             */
            FrontendProtocol = PG_PROTOCOL::<c_int>(2, 0) as ProtocolVersion;
            elog!(FATAL, "protocol version 2 error triggered");
        }
    }

    /*
     * If we did a reverse lookup to name, we might as well save the results
     * rather than possibly repeating the lookup during authentication.
     *
     * Note that we don't want to specify NI_NAMEREQD above, because then we'd
     * get nothing useful for a client without an rDNS entry.  Therefore, we
     * must check whether we got a numeric IPv4 or IPv6 address, and not save
     * it into remote_hostname if so.  (This test is conservative and might
     * sometimes classify a hostname as numeric, but an error in that
     * direction is safe; it only results in a possible extra lookup.)
     */
    if log_hostname
        && ret == 0
        && strspn(remote_host.as_ptr(), c"0123456789.".as_ptr()) < strlen(remote_host.as_ptr())
        && strspn(remote_host.as_ptr(), c"0123456789ABCDEFabcdef:".as_ptr())
            < strlen(remote_host.as_ptr())
    {
        (*port).remote_hostname = MemoryContextStrdup(TopMemoryContext, remote_host.as_ptr());
    }

    /*
     * Ready to begin client interaction.  We will give up and _exit(1) after
     * a time delay, so that a broken client can't hog a connection
     * indefinitely.  PreAuthDelay and any DNS interactions above don't count
     * against the time limit.
     *
     * Note: AuthenticationTimeout is applied here while waiting for the
     * startup packet, and then again in InitPostgres for the duration of any
     * authentication operations.  So a hostile client could tie up the
     * process for nearly twice AuthenticationTimeout before we kick him off.
     *
     * Note: because PostgresMain will call InitializeTimeouts again, the
     * registration of STARTUP_PACKET_TIMEOUT will be lost.  This is okay
     * since we never use it again after this function.
     */
    RegisterTimeout(STARTUP_PACKET_TIMEOUT, Some(StartupPacketTimeoutHandler));
    enable_timeout_after(
        STARTUP_PACKET_TIMEOUT,
        AuthenticationTimeout.wrapping_mul(1000),
    );

    /* Handle direct SSL handshake */
    status = ProcessSSLStartup(port);

    /*
     * Receive the startup packet, which may be a cancel request, in which
     * case it is delayed for later dispatch.
     */
    if status == STATUS_OK {
        status = ProcessStartupPacket(port, &raw mut cancel_req);
    }

    /*
     * If we're going to reject the connection due to database state, say so
     * now instead of wasting cycles on an authentication exchange. (This also
     * allows a pg_ping utility to be written.)
     */
    if status == STATUS_OK {
        match cac {
            CAC_STARTUP => {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_CANNOT_CONNECT_NOW),
                    errmsg!("the database system is starting up")
                );
            }
            CAC_NOTHOTSTANDBY => {
                if !EnableHotStandby {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_CANNOT_CONNECT_NOW),
                        errmsg!("the database system is not accepting connections"),
                        errdetail!("Hot standby mode is disabled.")
                    );
                } else if reachedConsistency {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_CANNOT_CONNECT_NOW),
                        errmsg!("the database system is not yet accepting connections"),
                        errdetail!("Recovery snapshot is not yet ready for hot standby."),
                        errhint!(
                            "To enable hot standby, close write transactions with more than %d subtransactions on the primary server.",
                            PGPROC_MAX_CACHED_SUBXIDS
                        )
                    );
                } else {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_CANNOT_CONNECT_NOW),
                        errmsg!("the database system is not yet accepting connections"),
                        errdetail!("Consistent recovery state has not been yet reached.")
                    );
                }
            }
            CAC_SHUTDOWN => {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_CANNOT_CONNECT_NOW),
                    errmsg!("the database system is shutting down")
                );
            }
            CAC_RECOVERY => {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_CANNOT_CONNECT_NOW),
                    errmsg!("the database system is in recovery mode")
                );
            }
            CAC_TOOMANY => {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_TOO_MANY_CONNECTIONS),
                    errmsg!("sorry, too many clients already")
                );
            }
            CAC_OK => {}
            _ => {}
        }
    }

    /*
     * Disable the timeout, and prevent SIGTERM again.
     */
    disable_timeout(STARTUP_PACKET_TIMEOUT, false);
    sigprocmask(SIG_SETMASK, &raw const BlockSig, null_mut());

    /*
     * As a safety check that nothing in startup has yet performed
     * shared-memory modifications that would need to be undone if we had
     * exited through SIGTERM or timeout above, check that no on_shmem_exit
     * handlers have been registered yet.  (This isn't terribly bulletproof,
     * since someone might misuse an on_proc_exit handler for shmem cleanup,
     * but it's a cheap and helpful check.  We cannot disallow on_proc_exit
     * handlers unfortunately, since pq_init() already registered one.)
     */
    check_on_shmem_exit_lists_are_empty();

    /*
     * Now that STARTUP_PACKET_TIMEOUT is disabled and SIGTERM is blocked, it
     * is safe to touch shared memory.  Fire the cancel request.
     */
    if cancel_req.valid {
        SendCancelRequest(
            cancel_req.backendPID,
            cancel_req.cancel_key.as_ptr(),
            cancel_req.cancel_key_len,
        );
    }

    /*
     * Stop here if it was bad or a cancel packet.  ProcessStartupPacket
     * already did any appropriate error reporting.
     */
    if status != STATUS_OK {
        proc_exit(0);
    }

    /*
     * Now that we have the user and database name, we can set the process
     * title for ps.  It's good to do this as early as possible in startup.
     */
    initStringInfo(ps_data.as_mut_ptr());
    if am_walsender {
        appendStringInfo!(
            ps_data.as_mut_ptr(),
            "%s ",
            GetBackendTypeDesc(B_WAL_SENDER)
        );
    }
    appendStringInfo!(ps_data.as_mut_ptr(), "%s ", (*port).user_name);
    if *(*port).database_name != b'\0' as c_char {
        appendStringInfo!(ps_data.as_mut_ptr(), "%s ", (*port).database_name);
    }
    appendStringInfoString(ps_data.as_mut_ptr(), (*port).remote_host);
    if *(*port).remote_port != b'\0' as c_char {
        appendStringInfo!(ps_data.as_mut_ptr(), "(%s)", (*port).remote_port);
    }

    init_ps_display((*ps_data.as_ptr()).data);
    pfree((*ps_data.as_ptr()).data.cast());

    set_ps_display(c"initializing".as_ptr());
}

/*
 * Check for a direct SSL connection.
 *
 * This happens before the startup packet so we are careful not to actually
 * read any bytes from the stream if it's not a direct SSL connection.
 */
unsafe fn ProcessSSLStartup(port: *mut Port) -> c_int {
    pg_func!(ProcessSSLStartup);

    let firstbyte: c_int;

    Assert!(!(*port).ssl_in_use);

    pq_startmsgread();
    firstbyte = pq_peekbyte();
    pq_endmsgread();
    if firstbyte == EOF {
        /*
         * Like in ProcessStartupPacket, if we get no data at all, don't
         * clutter the log with a complaint.
         */
        return STATUS_ERROR;
    }

    if firstbyte != 0x16 {
        /* Not an SSL handshake message */
        return STATUS_OK;
    }

    /*
     * First byte indicates standard SSL handshake message
     *
     * (It can't be a Postgres startup length because in network byte order
     * that would be a startup packet hundreds of megabytes long)
     */

    'reject: {
        #[cfg(USE_SSL)]
        {
            if !LoadedSSL || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
                /* SSL not supported */
                break 'reject;
            }

            if secure_open_server(port) == -1 {
                /*
                 * we assume secure_open_server() sent an appropriate TLS alert
                 * already
                 */
                break 'reject;
            }
            Assert!((*port).ssl_in_use);

            if !(*port).alpn_used {
                ereport!(
                    COMMERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!(
                        "received direct SSL connection request without ALPN protocol negotiation extension"
                    )
                );
                break 'reject;
            }

            if Trace_connection_negotiation {
                ereport!(LOG, errmsg!("direct SSL connection accepted"));
            }
            return STATUS_OK;
        }
        #[cfg(not(USE_SSL))]
        {
            /* SSL not supported by this build */
            break 'reject;
        }
    }

    /* reject: */
    if Trace_connection_negotiation {
        ereport!(LOG, errmsg!("direct SSL connection rejected"));
    }
    STATUS_ERROR
}

/*
 * Read a client's startup packet and do something according to it.
 *
 * Returns STATUS_OK or STATUS_ERROR, or might call ereport(FATAL) and
 * not return at all.
 *
 * (Note that ereport(FATAL) stuff is sent to the client, so only use it
 * if that's what you want.  Return STATUS_ERROR if you don't want to
 * send anything to the client, which would typically be appropriate
 * if we detect a communications failure.)
 *
 */
unsafe fn ProcessStartupPacket(port: *mut Port, cancel_req: *mut PendingCancelRequest) -> c_int {
    pg_func!(ProcessStartupPacket);

    let mut len: int32 = 0; /* uninitialized in the C */
    let mut buf: *mut c_char = null_mut();
    let mut proto: ProtocolVersion;
    let oldcontext: MemoryContext;
    let mut gss_done: bool;
    let mut ssl_done: bool;

    /*
     * Set ssl_done and/or gss_done when negotiation of an encrypted layer
     * (currently, TLS or GSSAPI) is completed.  A successful negotiation of
     * either encryption layer sets both flags, but a rejected negotiation
     * sets only the flag for that layer, since the client may wish to try the
     * other one.  We should make no assumption here about the order in which
     * the client may make requests.
     */
    gss_done = false;
    ssl_done = false;

    'fail: {
        'retry: loop {
            pq_startmsgread();

            /*
             * Grab the first byte of the length word separately, so that we can tell
             * whether we have no data at all or an incomplete packet.  (This might
             * sound inefficient, but it's not really, because of buffering in
             * pqcomm.c.)
             */
            if pq_getbytes((&raw mut len).cast(), 1) == EOF {
                /*
                 * If we get no data at all, don't clutter the log with a complaint;
                 * such cases often occur for legitimate reasons.  An example is that
                 * we might be here after responding to NEGOTIATE_SSL_CODE, and if the
                 * client didn't like our response, it'll probably just drop the
                 * connection.  Service-monitoring software also often just opens and
                 * closes a connection without sending anything.  (So do port
                 * scanners, which may be less benign, but it's not really our job to
                 * notice those.)
                 */
                break 'fail;
            }

            if pq_getbytes((&raw mut len).cast::<c_char>().add(1).cast(), 3) == EOF {
                /* Got a partial length word, so bleat about that */
                if !ssl_done && !gss_done {
                    ereport!(
                        COMMERROR,
                        errcode(ERRCODE_PROTOCOL_VIOLATION),
                        errmsg!("incomplete startup packet")
                    );
                }
                break 'fail;
            }

            len = pg_ntoh32(len as uint32) as int32;
            len = len.wrapping_sub(4);

            if len < size_of::<ProtocolVersion>() as int32 || len > MAX_STARTUP_PACKET_LENGTH {
                ereport!(
                    COMMERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("invalid length of startup packet")
                );
                break 'fail;
            }

            /*
             * Allocate space to hold the startup packet, plus one extra byte that's
             * initialized to be zero.  This ensures we will have null termination of
             * all strings inside the packet.
             */
            /* len is in [4, MAX_STARTUP_PACKET_LENGTH] here */
            buf = palloc((len + 1) as Size) as *mut c_char;
            *buf.add(len as usize) = b'\0' as c_char;

            if pq_getbytes(buf.cast(), len as usize) == EOF {
                ereport!(
                    COMMERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("incomplete startup packet")
                );
                break 'fail;
            }
            pq_endmsgread();

            /*
             * The first field is either a protocol version number or a special
             * request code.
             */
            proto = pg_ntoh32(*(buf as *const ProtocolVersion));
            (*port).proto = proto;

            if proto == CANCEL_REQUEST_CODE as ProtocolVersion {
                ProcessCancelRequestPacket(port, buf.cast(), len, cancel_req);
                /* Not really an error, but we don't want to proceed further */
                break 'fail;
            }

            if proto == NEGOTIATE_SSL_CODE as ProtocolVersion && !ssl_done {
                let SSLok: c_char;

                #[cfg(USE_SSL)]
                {
                    /*
                     * No SSL when disabled or on Unix sockets.
                     *
                     * Also no SSL negotiation if we already have a direct SSL connection
                     */
                    if !LoadedSSL
                        || (*port).laddr.addr.ss_family as c_int == AF_UNIX
                        || (*port).ssl_in_use
                    {
                        SSLok = b'N' as c_char;
                    } else {
                        SSLok = b'S' as c_char; /* Support for SSL */
                    }
                }
                #[cfg(not(USE_SSL))]
                {
                    SSLok = b'N' as c_char; /* No support for SSL */
                }

                if Trace_connection_negotiation {
                    if SSLok == b'S' as c_char {
                        ereport!(LOG, errmsg!("SSLRequest accepted"));
                    } else {
                        ereport!(LOG, errmsg!("SSLRequest rejected"));
                    }
                }

                while secure_write(port, (&raw const SSLok).cast(), 1) != 1 {
                    if *errno() == EINTR {
                        continue; /* if interrupted, just retry */
                    }
                    ereport!(
                        COMMERROR,
                        errcode_for_socket_access(),
                        errmsg!("failed to send SSL negotiation response: %m")
                    );
                    break 'fail; /* close the connection */
                }

                #[cfg(USE_SSL)]
                {
                    if SSLok == b'S' as c_char && secure_open_server(port) == -1 {
                        break 'fail;
                    }
                }

                pfree(buf.cast());
                buf = null_mut();

                /*
                 * At this point we should have no data already buffered.  If we do,
                 * it was received before we performed the SSL handshake, so it wasn't
                 * encrypted and indeed may have been injected by a man-in-the-middle.
                 * We report this case to the client.
                 */
                if pq_buffer_remaining_data() > 0 {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_PROTOCOL_VIOLATION),
                        errmsg!("received unencrypted data after SSL request"),
                        errdetail!(
                            "This could be either a client-software bug or evidence of an attempted man-in-the-middle attack."
                        )
                    );
                }

                /*
                 * regular startup packet, cancel, etc packet should follow, but not
                 * another SSL negotiation request, and a GSS request should only
                 * follow if SSL was rejected (client may negotiate in either order)
                 */
                ssl_done = true;
                if SSLok == b'S' as c_char {
                    /*
                     * We are done with SSL and negotiated correctly, so consider the
                     * same for GSS.
                     */
                    gss_done = true;
                }
                continue 'retry;
            } else if proto == NEGOTIATE_GSS_CODE as ProtocolVersion && !gss_done {
                #[cfg_attr(not(ENABLE_GSS), allow(unused_mut))]
                let mut GSSok: c_char = b'N' as c_char;

                #[cfg(ENABLE_GSS)]
                {
                    /*
                     * No GSSAPI encryption when on Unix socket.
                     *
                     * Also no GSS negotiation if we already have a direct SSL connection.
                     */
                    if (*port).laddr.addr.ss_family as c_int != AF_UNIX && !(*port).ssl_in_use {
                        GSSok = b'G' as c_char;
                    }
                }

                if Trace_connection_negotiation {
                    if GSSok == b'G' as c_char {
                        ereport!(LOG, errmsg!("GSSENCRequest accepted"));
                    } else {
                        ereport!(LOG, errmsg!("GSSENCRequest rejected"));
                    }
                }

                while secure_write(port, (&raw const GSSok).cast(), 1) != 1 {
                    if *errno() == EINTR {
                        continue;
                    }
                    ereport!(
                        COMMERROR,
                        errcode_for_socket_access(),
                        errmsg!("failed to send GSSAPI negotiation response: %m")
                    );
                    break 'fail; /* close the connection */
                }

                #[cfg(ENABLE_GSS)]
                {
                    if GSSok == b'G' as c_char && secure_open_gssapi(port) == -1 {
                        break 'fail;
                    }
                }

                pfree(buf.cast());
                buf = null_mut();

                /*
                 * At this point we should have no data already buffered.  If we do,
                 * it was received before we performed the GSS handshake, so it wasn't
                 * encrypted and indeed may have been injected by a man-in-the-middle.
                 * We report this case to the client.
                 */
                if pq_buffer_remaining_data() > 0 {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_PROTOCOL_VIOLATION),
                        errmsg!("received unencrypted data after GSSAPI encryption request"),
                        errdetail!(
                            "This could be either a client-software bug or evidence of an attempted man-in-the-middle attack."
                        )
                    );
                }

                /*
                 * regular startup packet, cancel, etc packet should follow, but not
                 * another GSS negotiation request, and an SSL request should only
                 * follow if GSS was rejected (client may negotiate in either order)
                 */
                gss_done = true;
                if GSSok == b'G' as c_char {
                    /*
                     * We are done with GSS and negotiated correctly, so consider the
                     * same for SSL.
                     */
                    ssl_done = true;
                }
                continue 'retry;
            }

            /* Could add additional special packet types here */

            /*
             * Set FrontendProtocol now so that ereport() knows what format to send if
             * we fail during startup. We use the protocol version requested by the
             * client unless it's higher than the latest version we support. It's
             * possible that error message fields might look different in newer
             * protocol versions, but that's something those new clients should be
             * able to deal with.
             */
            /* Min(uint32, int): the int is converted to unsigned, as in the C */
            FrontendProtocol = Min(proto, PG_PROTOCOL_LATEST as ProtocolVersion);

            /* Check that the major protocol version is in range. */
            if PG_PROTOCOL_MAJOR(proto) < PG_PROTOCOL_MAJOR(PG_PROTOCOL_EARLIEST) as ProtocolVersion
                || PG_PROTOCOL_MAJOR(proto)
                    > PG_PROTOCOL_MAJOR(PG_PROTOCOL_LATEST) as ProtocolVersion
            {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unsupported frontend protocol %u.%u: server supports %u.0 to %u.%u",
                        PG_PROTOCOL_MAJOR(proto),
                        PG_PROTOCOL_MINOR(proto),
                        PG_PROTOCOL_MAJOR(PG_PROTOCOL_EARLIEST) as c_uint,
                        PG_PROTOCOL_MAJOR(PG_PROTOCOL_LATEST) as c_uint,
                        PG_PROTOCOL_MINOR(PG_PROTOCOL_LATEST) as c_uint
                    )
                );
            }

            /*
             * Now fetch parameters out of startup packet and save them into the Port
             * structure.
             */
            oldcontext = MemoryContextSwitchTo(TopMemoryContext);

            /* Handle protocol version 3 startup packet */
            {
                let mut offset: int32 = size_of::<ProtocolVersion>() as int32;
                let mut unrecognized_protocol_options: *mut List = NIL;

                /*
                 * Scan packet body for name/option pairs.  We can assume any string
                 * beginning within the packet body is null-terminated, thanks to
                 * zeroing extra byte above.
                 */
                (*port).guc_options = NIL;

                while offset < len {
                    /* 0 < offset < len here */
                    let nameptr: *mut c_char = buf.add(offset as usize);
                    let valoffset: int32;
                    let valptr: *mut c_char;

                    if *nameptr == b'\0' as c_char {
                        break; /* found packet terminator */
                    }
                    /* int32 + size_t + 1, computed in size_t and converted to int32 */
                    valoffset = (offset as usize)
                        .wrapping_add(strlen(nameptr))
                        .wrapping_add(1) as int32;
                    if valoffset >= len {
                        break; /* missing value, will complain below */
                    }
                    valptr = buf.add(valoffset as usize);

                    if strcmp(nameptr, c"database".as_ptr()) == 0 {
                        (*port).database_name = pstrdup(valptr);
                    } else if strcmp(nameptr, c"user".as_ptr()) == 0 {
                        (*port).user_name = pstrdup(valptr);
                    } else if strcmp(nameptr, c"options".as_ptr()) == 0 {
                        (*port).cmdline_options = pstrdup(valptr);
                    } else if strcmp(nameptr, c"replication".as_ptr()) == 0 {
                        /*
                         * Due to backward compatibility concerns the replication
                         * parameter is a hybrid beast which allows the value to be
                         * either boolean or the string 'database'. The latter
                         * connects to a specific database which is e.g. required for
                         * logical decoding while.
                         */
                        if strcmp(valptr, c"database".as_ptr()) == 0 {
                            am_walsender = true;
                            am_db_walsender = true;
                        } else if !parse_bool(valptr, &raw mut am_walsender) {
                            ereport!(
                                FATAL,
                                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                                errmsg!(
                                    "invalid value for parameter \"%s\": \"%s\"",
                                    c"replication".as_ptr(),
                                    valptr
                                ),
                                errhint!(
                                    "Valid values are: \"false\", 0, \"true\", 1, \"database\"."
                                )
                            );
                        }
                    } else if strncmp(nameptr, c"_pq_.".as_ptr(), 5) == 0 {
                        /*
                         * Any option beginning with _pq_. is reserved for use as a
                         * protocol-level option, but at present no such options are
                         * defined.
                         */
                        unrecognized_protocol_options =
                            lappend(unrecognized_protocol_options, pstrdup(nameptr).cast());
                    } else {
                        /* Assume it's a generic GUC option */
                        (*port).guc_options = lappend((*port).guc_options, pstrdup(nameptr).cast());
                        (*port).guc_options = lappend((*port).guc_options, pstrdup(valptr).cast());

                        /*
                         * Copy application_name to port if we come across it.  This
                         * is done so we can log the application_name in the
                         * connection authorization message.  Note that the GUC would
                         * be used but we haven't gone through GUC setup yet.
                         */
                        if strcmp(nameptr, c"application_name".as_ptr()) == 0 {
                            (*port).application_name = pg_clean_ascii(valptr, 0);
                        }
                    }
                    /* as for valoffset */
                    offset = (valoffset as usize)
                        .wrapping_add(strlen(valptr))
                        .wrapping_add(1) as int32;
                }

                /*
                 * If we didn't find a packet terminator exactly at the end of the
                 * given packet length, complain.
                 */
                /* len >= 4 here */
                if offset != len - 1 {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_PROTOCOL_VIOLATION),
                        errmsg!("invalid startup packet layout: expected terminator as last byte")
                    );
                }

                /*
                 * If the client requested a newer protocol version or if the client
                 * requested any protocol options we didn't recognize, let them know
                 * the newest minor protocol version we do support and the names of
                 * any unrecognized options.
                 */
                if PG_PROTOCOL_MINOR(proto)
                    > PG_PROTOCOL_MINOR(PG_PROTOCOL_LATEST) as ProtocolVersion
                    || unrecognized_protocol_options != NIL
                {
                    SendNegotiateProtocolVersion(unrecognized_protocol_options);
                }

                list_free_deep(unrecognized_protocol_options);
            }

            /* Check a user name was given. */
            if (*port).user_name.is_null() || *(*port).user_name == b'\0' as c_char {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                    errmsg!("no PostgreSQL user name specified in startup packet")
                );
            }

            /* The database defaults to the user name. */
            if (*port).database_name.is_null() || *(*port).database_name == b'\0' as c_char {
                (*port).database_name = pstrdup((*port).user_name);
            }

            /*
             * Truncate given database and user names to length of a Postgres name.
             * This avoids lookup failures when overlength names are given.
             */
            if strlen((*port).database_name) >= NAMEDATALEN as usize {
                *(*port).database_name.add((NAMEDATALEN - 1) as usize) = b'\0' as c_char;
            }
            if strlen((*port).user_name) >= NAMEDATALEN as usize {
                *(*port).user_name.add((NAMEDATALEN - 1) as usize) = b'\0' as c_char;
            }

            Assert!(MyBackendType == B_BACKEND || MyBackendType == B_DEAD_END_BACKEND);
            if am_walsender {
                MyBackendType = B_WAL_SENDER;
            }

            /*
             * Normal walsender backends, e.g. for streaming replication, are not
             * connected to a particular database. But walsenders used for logical
             * replication need to connect to a specific database. We allow streaming
             * replication commands to be issued even if connected to a database as it
             * can make sense to first make a basebackup and then stream changes
             * starting from that.
             */
            if am_walsender && !am_db_walsender {
                *(*port).database_name = b'\0' as c_char;
            }

            /*
             * Done filling the Port structure
             */
            MemoryContextSwitchTo(oldcontext);

            pfree(buf.cast());

            return STATUS_OK;
        }
    }

    /* fail: */
    /* be tidy, just to avoid Valgrind complaints */
    if !buf.is_null() {
        pfree(buf.cast());
    }

    STATUS_ERROR
}

/*
 * The client has sent a cancel request packet, not a normal
 * start-a-new-connection packet.  Parse, validate, then stash the parsed
 * request in *cancel_req so that BackendInitialize() can dispatch it later
 * to SendCancelRequest().  Nothing is sent back to the client.
 */
unsafe fn ProcessCancelRequestPacket(
    _port: *mut Port,
    pkt: *mut c_void,
    pktlen: c_int,
    cancel_req: *mut PendingCancelRequest,
) {
    pg_func!(ProcessCancelRequestPacket);

    let canc: *mut CancelRequestPacket;
    let len: c_int;

    /* int < size_t: pktlen is converted to size_t, as in the C */
    if (pktlen as usize) < offset_of!(CancelRequestPacket, cancelAuthCode) {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid length of cancel request packet")
        );
        return;
    }
    /* computed in size_t and converted to int, as in the C */
    len = (pktlen as usize).wrapping_sub(offset_of!(CancelRequestPacket, cancelAuthCode)) as c_int;
    if len == 0 || len > STARTUP_CANCEL_KEY_MAX {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid length of cancel key in cancel request packet")
        );
        return;
    }

    canc = pkt as *mut CancelRequestPacket;
    (*cancel_req).backendPID = pg_ntoh32((*canc).backendPID) as c_int;
    (*cancel_req).cancel_key_len = len;
    memcpy(
        (&raw mut (*cancel_req).cancel_key).cast(),
        (*canc).cancelAuthCode.as_ptr().cast(),
        len as usize,
    );
    (*cancel_req).valid = true;
}

/*
 * Send a NegotiateProtocolVersion to the client.  This lets the client know
 * that they have either requested a newer minor protocol version than we are
 * able to speak, or at least one protocol option that we don't understand, or
 * possibly both. FrontendProtocol has already been set to the version
 * requested by the client or the highest version we know how to speak,
 * whichever is older. If the highest version that we know how to speak is too
 * old for the client, it can abandon the connection.
 *
 * We also include in the response a list of protocol options we didn't
 * understand.  This allows clients to include optional parameters that might
 * be present either in newer protocol versions or third-party protocol
 * extensions without fear of having to reconnect if those options are not
 * understood, while at the same time making certain that the client is aware
 * of which options were actually accepted.
 */
unsafe fn SendNegotiateProtocolVersion(unrecognized_protocol_options: *mut List) {
    let mut buf: MaybeUninit<StringInfoData> = MaybeUninit::uninit();
    let mut lc: *mut ListCell;

    pq_beginmessage(buf.as_mut_ptr(), PqMsg_NegotiateProtocolVersion as c_char);
    pq_sendint32(buf.as_mut_ptr(), FrontendProtocol);
    /* list_length() is converted to uint32, the parameter's type */
    pq_sendint32(
        buf.as_mut_ptr(),
        list_length(unrecognized_protocol_options) as uint32,
    );
    foreach!(lc, unrecognized_protocol_options, {
        pq_sendstring(buf.as_mut_ptr(), *lfirst(lc) as *const c_char);
    });
    pq_endmessage(buf.as_mut_ptr());

    /* no need to flush, some other message will follow */
}

/*
 * SIGTERM while processing startup packet.
 *
 * Running proc_exit() from a signal handler would be quite unsafe.
 * However, since we have not yet touched shared memory, we can just
 * pull the plug and exit without running any atexit handlers.
 *
 * One might be tempted to try to send a message, or log one, indicating
 * why we are disconnecting.  However, that would be quite unsafe in itself.
 * Also, it seems undesirable to provide clues about the database's state
 * to a client that has not yet completed authentication, or even sent us
 * a startup packet.
 */
unsafe extern "C" fn process_startup_packet_die(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    _exit(1);
}

/*
 * Timeout while processing startup packet.
 * As for process_startup_packet_die(), we exit via _exit(1).
 */
unsafe extern "C" fn StartupPacketTimeoutHandler() {
    _exit(1);
}

/*
 * The option tables below are static const in the C.  A Rust static must be
 * Sync, which config_enum_entry (it holds a raw pointer) is not; every name
 * points to a string literal and nothing writes through it.
 */
struct ConfigEnumEntries<const N: usize>([config_enum_entry; N]);

unsafe impl<const N: usize> Sync for ConfigEnumEntries<N> {}

/*
 * Helper for the log_connections GUC check hook.
 *
 * `elemlist` is a listified version of the string input passed to the
 * log_connections GUC check hook, check_log_connections().
 * check_log_connections() is responsible for cleaning up `elemlist`.
 *
 * validate_log_connections_options() returns false if an error was
 * encountered and the GUC input could not be validated and true otherwise.
 *
 * `flags` returns the flags that should be stored in the log_connections GUC
 * by its assign hook.
 */
unsafe fn validate_log_connections_options(elemlist: *mut List, flags: *mut uint32) -> bool {
    let mut l: *mut ListCell;
    let mut item: *mut c_char;

    /*
     * For backwards compatibility, we accept these tokens by themselves.
     *
     * Prior to PostgreSQL 18, log_connections was a boolean GUC that accepted
     * any unambiguous substring of 'true', 'false', 'yes', 'no', 'on', and
     * 'off'. Since log_connections became a list of strings in 18, we only
     * accept complete option strings.
     */
    static compat_options: ConfigEnumEntries<8> = ConfigEnumEntries([
        config_enum_entry {
            name: c"off".as_ptr(),
            val: 0,
            hidden: false,
        },
        config_enum_entry {
            name: c"false".as_ptr(),
            val: 0,
            hidden: false,
        },
        config_enum_entry {
            name: c"no".as_ptr(),
            val: 0,
            hidden: false,
        },
        config_enum_entry {
            name: c"0".as_ptr(),
            val: 0,
            hidden: false,
        },
        config_enum_entry {
            name: c"on".as_ptr(),
            val: LOG_CONNECTION_ON as c_int,
            hidden: false,
        },
        config_enum_entry {
            name: c"true".as_ptr(),
            val: LOG_CONNECTION_ON as c_int,
            hidden: false,
        },
        config_enum_entry {
            name: c"yes".as_ptr(),
            val: LOG_CONNECTION_ON as c_int,
            hidden: false,
        },
        config_enum_entry {
            name: c"1".as_ptr(),
            val: LOG_CONNECTION_ON as c_int,
            hidden: false,
        },
    ]);

    *flags = 0;

    /* If an empty string was passed, we're done */
    if list_length(elemlist) == 0 {
        return true;
    }

    /*
     * Now check for the backwards compatibility options. They must always be
     * specified on their own, so we error out if the first option is a
     * backwards compatibility option and other options are also specified.
     */
    item = *linitial(elemlist) as *mut c_char;

    let mut i: usize = 0;
    while i < compat_options.0.len() {
        let option: config_enum_entry = compat_options.0[i];

        if pg_strcasecmp(item, option.name) != 0 {
            i += 1;
            continue;
        }

        if list_length(elemlist) > 1 {
            GUC_check_errdetail!(
                "Cannot specify log_connections option \"%s\" in a list with other options.",
                item
            );
            return false;
        }

        *flags = option.val as uint32;
        return true;
    }

    /* Now check the aspect options. The empty string was already handled */
    foreach!(l, elemlist, {
        static options: ConfigEnumEntries<5> = ConfigEnumEntries([
            config_enum_entry {
                name: c"receipt".as_ptr(),
                val: LOG_CONNECTION_RECEIPT as c_int,
                hidden: false,
            },
            config_enum_entry {
                name: c"authentication".as_ptr(),
                val: LOG_CONNECTION_AUTHENTICATION as c_int,
                hidden: false,
            },
            config_enum_entry {
                name: c"authorization".as_ptr(),
                val: LOG_CONNECTION_AUTHORIZATION as c_int,
                hidden: false,
            },
            config_enum_entry {
                name: c"setup_durations".as_ptr(),
                val: LOG_CONNECTION_SETUP_DURATIONS as c_int,
                hidden: false,
            },
            config_enum_entry {
                name: c"all".as_ptr(),
                val: LOG_CONNECTION_ALL as c_int,
                hidden: false,
            },
        ]);

        item = *lfirst(l) as *mut c_char;
        'next: {
            let mut i: usize = 0;
            while i < options.0.len() {
                let option: config_enum_entry = options.0[i];

                if pg_strcasecmp(item, option.name) == 0 {
                    *flags |= option.val as uint32;
                    break 'next;
                }
                i += 1;
            }

            GUC_check_errdetail!("Invalid option \"%s\".", item);
            return false;
        }
        /* next: ; */
    });

    true
}

/*
 * GUC check hook for log_connections
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_log_connections(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    let mut flags: uint32 = 0; /* uninitialized in the C */
    let rawstring: *mut c_char;
    let mut elemlist: *mut List = NIL; /* uninitialized in the C */
    let success: bool;

    /* Need a modifiable copy of string */
    rawstring = pstrdup(*newval);

    if !SplitIdentifierString(rawstring, b',' as c_char, &raw mut elemlist) {
        GUC_check_errdetail!(
            "Invalid list syntax in parameter \"%s\".",
            c"log_connections".as_ptr()
        );
        pfree(rawstring.cast());
        list_free(elemlist);
        return false;
    }

    /* Validation logic is all in the helper */
    success = validate_log_connections_options(elemlist, &raw mut flags);

    /* Time for cleanup */
    pfree(rawstring.cast());
    list_free(elemlist);

    if !success {
        return false;
    }

    /*
     * We succeeded, so allocate `extra` and save the flags there for use by
     * assign_log_connections().
     */
    *extra = guc_malloc(LOG, size_of::<c_int>());
    if (*extra).is_null() {
        return false;
    }
    *((*extra) as *mut c_int) = flags as c_int;

    true
}

/*
 * GUC assign hook for log_connections
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_log_connections(_newval: *const c_char, extra: *mut c_void) {
    log_connections = *(extra as *mut c_int) as uint32;
}
