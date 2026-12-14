/*-------------------------------------------------------------------------
 *
 * pqcomm.rs
 *	  Communication functions between the Frontend and the Backend
 *
 * These routines handle the low-level details of communication between
 * frontend and backend.  They just shove data across the communication
 * channel, and are ignorant of the semantics of the data.
 *
 * To emit an outgoing message, use the routines in pqformat.c to construct
 * the message in a buffer and then emit it in one call to pq_putmessage.
 * There are no functions to send raw bytes or partial messages; this
 * ensures that the channel will not be clogged by an incomplete message if
 * execution is aborted by ereport(ERROR) partway through the message.
 *
 * At one time, libpq was shared between frontend and backend, but now
 * the backend's "backend/libpq" is quite separate from "interfaces/libpq".
 * All that remains is similarities of names to trap the unwary...
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *	src/backend/libpq/pqcomm.rs
 *
 * Ported from pqcomm.c.
 *
 *-------------------------------------------------------------------------
 */

/*------------------------
 * INTERFACE ROUTINES
 *
 * setup/teardown:
 *		ListenServerPort	- Open postmaster's server port
 *		AcceptConnection	- Accept new connection with client
 *		TouchSocketFiles	- Protect socket files against /tmp cleaners
 *		pq_init				- initialize libpq at backend startup
 *		socket_comm_reset	- reset libpq during error recovery
 *		socket_close		- shutdown libpq at backend exit
 *
 * low-level I/O:
 *		pq_getbytes		- get a known number of bytes from connection
 *		pq_getmessage	- get a message with length word from connection
 *		pq_getbyte		- get next byte from connection
 *		pq_peekbyte		- peek at next byte from connection
 *		pq_flush		- flush pending output
 *		pq_flush_if_writable - flush pending output if writable without blocking
 *		pq_getbyte_if_available - get a byte if available without blocking
 *
 * message-level I/O
 *		pq_putmessage	- send a normal message (suppressed in COPY OUT mode)
 *		pq_putmessage_noblock - buffer a normal message (suppressed in COPY OUT)
 *
 *------------------------
 */

#[cfg(any(TCP_KEEPIDLE, TCP_KEEPALIVE_THRESHOLD, all(TCP_KEEPALIVE, __darwin__)))]
use core::ffi::CStr;
use core::ffi::{c_char, c_int, c_long, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::{null_mut, write_volatile};

#[cfg(ENABLE_GSS)]
use pg_sys::libc::{GSS_C_NO_CONTEXT, GSS_C_NO_CREDENTIAL};
use pg_sys::libc::{IPPROTO_IPV6, IPPROTO_TCP};
use pg_sys::libc::{errno, memcpy, memmove, strlen, strtoul};
use pg_sys::*;

pg_check_decl!(pq_init(_));
pg_check_decl!(ListenServerPort(_, _, _, _, _, _, _));
pg_check_decl!(AcceptConnection(_, _));
pg_check_decl!(TouchSocketFiles());
pg_check_decl!(RemoveSocketFiles());
pg_check_decl!(pq_getbyte());
pg_check_decl!(pq_peekbyte());
pg_check_decl!(pq_getbyte_if_available(_));
pg_check_decl!(pq_getbytes(_, _));
pg_check_decl!(pq_buffer_remaining_data());
pg_check_decl!(pq_startmsgread());
pg_check_decl!(pq_endmsgread());
pg_check_decl!(pq_is_reading_msg());
pg_check_decl!(pq_getmessage(_, _));
pg_check_decl!(pq_putmessage_v2(_, _, _));
pg_check_decl!(pq_getkeepalivesidle(_));
pg_check_decl!(pq_setkeepalivesidle(_, _));
pg_check_decl!(pq_getkeepalivesinterval(_));
pg_check_decl!(pq_setkeepalivesinterval(_, _));
pg_check_decl!(pq_getkeepalivescount(_));
pg_check_decl!(pq_setkeepalivescount(_, _));
pg_check_decl!(pq_gettcpusertimeout(_));
pg_check_decl!(pq_settcpusertimeout(_, _));
pg_check_decl!(assign_tcp_keepalives_idle(_, _));
pg_check_decl!(show_tcp_keepalives_idle());
pg_check_decl!(assign_tcp_keepalives_interval(_, _));
pg_check_decl!(show_tcp_keepalives_interval());
pg_check_decl!(assign_tcp_keepalives_count(_, _));
pg_check_decl!(show_tcp_keepalives_count());
pg_check_decl!(assign_tcp_user_timeout(_, _));
pg_check_decl!(show_tcp_user_timeout());
pg_check_decl!(pq_check_connection());

/*
 * Cope with the various platform-specific ways to spell TCP keepalive socket
 * options.  This doesn't cover Windows, which as usual does its own thing.
 *
 * Each #if below tests a symbol of the system headers; manual_cfgs.h in
 * pg_sys makes each a cfg of the same name when it is defined (MANUAL_CFGS).
 * "defined(PG_TCP_KEEPALIVE_IDLE)" is written out as the disjunction of
 * the three branches: any(TCP_KEEPIDLE, TCP_KEEPALIVE_THRESHOLD,
 * all(TCP_KEEPALIVE, __darwin__)).
 */
/* #if defined(TCP_KEEPIDLE) */
/* TCP_KEEPIDLE is the name of this option on Linux and *BSD */
#[cfg(TCP_KEEPIDLE)]
const PG_TCP_KEEPALIVE_IDLE: c_int = TCP_KEEPIDLE;
#[cfg(TCP_KEEPIDLE)]
const PG_TCP_KEEPALIVE_IDLE_STR: &CStr = c"TCP_KEEPIDLE";
/* #elif defined(TCP_KEEPALIVE_THRESHOLD) */
/* TCP_KEEPALIVE_THRESHOLD is the name of this option on Solaris >= 11 */
#[cfg(all(not(TCP_KEEPIDLE), TCP_KEEPALIVE_THRESHOLD))]
const PG_TCP_KEEPALIVE_IDLE: c_int = TCP_KEEPALIVE_THRESHOLD;
#[cfg(all(not(TCP_KEEPIDLE), TCP_KEEPALIVE_THRESHOLD))]
const PG_TCP_KEEPALIVE_IDLE_STR: &CStr = c"TCP_KEEPALIVE_THRESHOLD";
/* #elif defined(TCP_KEEPALIVE) && defined(__darwin__) */
/* TCP_KEEPALIVE is the name of this option on macOS */
/* Caution: Solaris has this symbol but it means something different */
#[cfg(all(
    not(TCP_KEEPIDLE),
    not(TCP_KEEPALIVE_THRESHOLD),
    TCP_KEEPALIVE,
    __darwin__
))]
const PG_TCP_KEEPALIVE_IDLE: c_int = TCP_KEEPALIVE;
#[cfg(all(
    not(TCP_KEEPIDLE),
    not(TCP_KEEPALIVE_THRESHOLD),
    TCP_KEEPALIVE,
    __darwin__
))]
const PG_TCP_KEEPALIVE_IDLE_STR: &CStr = c"TCP_KEEPALIVE";
/* #endif */

/*
 * SOCK_STREAM is a macro in the macOS SDK (an int in the bindings) but an
 * enumerator in glibc (<bits/socket_type.h>), where the bindings give it
 * the enum's unsigned type: each use converts with `as _`, as the C's
 * implicit conversion to int does (the value is small).  IPPROTO_TCP and
 * IPPROTO_IPV6 come from libc.rs (see there) and are converted the same
 * way.
 */

/*
 * Configuration options
 */
/* uninitialized in the C: tentative definitions, so zero and NULL */
#[unsafe(no_mangle)]
pub static mut Unix_socket_permissions: c_int = 0;
#[unsafe(no_mangle)]
pub static mut Unix_socket_group: *mut c_char = null_mut();

/* Where the Unix socket files are (list of palloc'd strings) */
static mut sock_paths: *mut List = NIL;

/*
 * Buffers for low-level I/O.
 *
 * The receive buffer is fixed size. Send buffer is usually 8k, but can be
 * enlarged by pq_putmessage_noblock() if the message doesn't fit otherwise.
 */

const PQ_SEND_BUFFER_SIZE: c_int = 8192;
const PQ_RECV_BUFFER_SIZE: c_int = 8192;

static mut PqSendBuffer: *mut c_char = null_mut();
static mut PqSendBufferSize: c_int = 0; /* Size send buffer */
static mut PqSendPointer: usize = 0; /* Next index to store a byte in PqSendBuffer */
static mut PqSendStart: usize = 0; /* Next index to send a byte in PqSendBuffer */

static mut PqRecvBuffer: [c_char; PQ_RECV_BUFFER_SIZE as usize] = [0; PQ_RECV_BUFFER_SIZE as usize];
static mut PqRecvPointer: c_int = 0; /* Next index to read a byte from PqRecvBuffer */
static mut PqRecvLength: c_int = 0; /* End of data available in PqRecvBuffer */

/// `PqRecvBuffer + i`: the address the C computes, without a bounds check.
#[inline(always)]
unsafe fn PqRecvBuffer_at(i: c_int) -> *mut c_char {
    (&raw mut PqRecvBuffer).cast::<c_char>().offset(i as isize)
}

/*
 * Message status
 */
static mut PqCommBusy: bool = false; /* busy sending data to the client */
static mut PqCommReadingMsg: bool = false; /* in the middle of reading a message */

/*
 * The static functions of the method table below are called through its
 * function pointers, so they have the C ABI: socket_comm_reset,
 * socket_flush, socket_flush_if_writable, socket_is_send_pending,
 * socket_putmessage, socket_putmessage_noblock.  socket_close is passed to
 * on_proc_exit() and has it too.
 */
static PqCommSocketMethods: PQcommMethods = PQcommMethods {
    comm_reset: Some(socket_comm_reset),
    flush: Some(socket_flush),
    flush_if_writable: Some(socket_flush_if_writable),
    is_send_pending: Some(socket_is_send_pending),
    putmessage: Some(socket_putmessage),
    putmessage_noblock: Some(socket_putmessage_noblock),
};

#[unsafe(no_mangle)]
pub static mut PqCommMethods: *const PQcommMethods = &raw const PqCommSocketMethods;

/* uninitialized in the C: a tentative definition, so NULL */
#[unsafe(no_mangle)]
pub static mut FeBeWaitSet: *mut WaitEventSet = null_mut();

/* --------------------------------
 *		pq_init - initialize libpq at backend startup
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_init(client_sock: *mut ClientSocket) -> *mut Port {
    pg_func!(pq_init);

    let port: *mut Port;
    let socket_pos: c_int; /* PG_USED_FOR_ASSERTS_ONLY */
    let latch_pos: c_int; /* PG_USED_FOR_ASSERTS_ONLY */

    /* allocate the Port struct and copy the ClientSocket contents to it */
    port = palloc0_object::<Port>();
    (*port).sock = (*client_sock).sock;
    memcpy(
        (&raw mut (*port).raddr.addr).cast::<c_void>(),
        (&raw const (*client_sock).raddr.addr).cast::<c_void>(),
        (*client_sock).raddr.salen as usize,
    );
    (*port).raddr.salen = (*client_sock).raddr.salen;

    /* fill in the server (local) address */
    (*port).laddr.salen = size_of::<sockaddr_storage>() as socklen_t;
    if getsockname(
        (*port).sock,
        (&raw mut (*port).laddr.addr).cast::<sockaddr>(),
        &raw mut (*port).laddr.salen,
    ) < 0
    {
        ereport!(FATAL, errmsg!("%s() failed: %m", c"getsockname".as_ptr()));
    }

    /* select NODELAY and KEEPALIVE options if it's a TCP connection */
    if (*port).laddr.addr.ss_family as c_int != AF_UNIX {
        let mut on: c_int;
        #[cfg(windows)]
        let mut oldopt: c_int = 0; /* uninitialized in the C */
        #[cfg(windows)]
        let mut optlen: c_int;
        #[cfg(windows)]
        let newopt: c_int;

        #[cfg(TCP_NODELAY)]
        {
            on = 1;
            if setsockopt(
                (*port).sock,
                IPPROTO_TCP as _,
                TCP_NODELAY,
                (&raw const on).cast::<c_void>(),
                size_of::<c_int>() as socklen_t,
            ) < 0
            {
                ereport!(
                    FATAL,
                    errmsg!(
                        "%s(%s) failed: %m",
                        c"setsockopt".as_ptr(),
                        c"TCP_NODELAY".as_ptr()
                    )
                );
            }
        }
        on = 1;
        if setsockopt(
            (*port).sock,
            SOL_SOCKET,
            SO_KEEPALIVE,
            (&raw const on).cast::<c_void>(),
            size_of::<c_int>() as socklen_t,
        ) < 0
        {
            ereport!(
                FATAL,
                errmsg!(
                    "%s(%s) failed: %m",
                    c"setsockopt".as_ptr(),
                    c"SO_KEEPALIVE".as_ptr()
                )
            );
        }

        #[cfg(windows)]
        {
            /*
             * This is a Win32 socket optimization.  The OS send buffer should be
             * large enough to send the whole Postgres send buffer in one go, or
             * performance suffers.  The Postgres send buffer can be enlarged if a
             * very large message needs to be sent, but we won't attempt to
             * enlarge the OS buffer if that happens, so somewhat arbitrarily
             * ensure that the OS buffer is at least PQ_SEND_BUFFER_SIZE * 4.
             * (That's 32kB with the current default).
             *
             * The default OS buffer size used to be 8kB in earlier Windows
             * versions, but was raised to 64kB in Windows 2012.  So it shouldn't
             * be necessary to change it in later versions anymore.  Changing it
             * unnecessarily can even reduce performance, because setting
             * SO_SNDBUF in the application disables the "dynamic send buffering"
             * feature that was introduced in Windows 7.  So before fiddling with
             * SO_SNDBUF, check if the current buffer size is already large enough
             * and only increase it if necessary.
             *
             * See https://support.microsoft.com/kb/823764/EN-US/ and
             * https://msdn.microsoft.com/en-us/library/bb736549%28v=vs.85%29.aspx
             */
            optlen = size_of::<c_int>() as c_int;
            if getsockopt(
                (*port).sock,
                SOL_SOCKET,
                SO_SNDBUF,
                (&raw mut oldopt).cast::<c_char>(),
                &raw mut optlen,
            ) < 0
            {
                ereport!(
                    FATAL,
                    errmsg!(
                        "%s(%s) failed: %m",
                        c"getsockopt".as_ptr(),
                        c"SO_SNDBUF".as_ptr()
                    )
                );
            }
            newopt = PQ_SEND_BUFFER_SIZE * 4;
            if oldopt < newopt {
                if setsockopt(
                    (*port).sock,
                    SOL_SOCKET,
                    SO_SNDBUF,
                    (&raw const newopt).cast::<c_char>(),
                    size_of::<c_int>() as c_int,
                ) < 0
                {
                    ereport!(
                        FATAL,
                        errmsg!(
                            "%s(%s) failed: %m",
                            c"setsockopt".as_ptr(),
                            c"SO_SNDBUF".as_ptr()
                        )
                    );
                }
            }
        }

        /*
         * Also apply the current keepalive parameters.  If we fail to set a
         * parameter, don't error out, because these aren't universally
         * supported.  (Note: you might think we need to reset the GUC
         * variables to 0 in such a case, but it's not necessary because the
         * show hooks for these variables report the truth anyway.)
         */
        let _ = pq_setkeepalivesidle(tcp_keepalives_idle, port);
        let _ = pq_setkeepalivesinterval(tcp_keepalives_interval, port);
        let _ = pq_setkeepalivescount(tcp_keepalives_count, port);
        let _ = pq_settcpusertimeout(tcp_user_timeout, port);
    }

    /* initialize state variables */
    PqSendBufferSize = PQ_SEND_BUFFER_SIZE;
    PqSendBuffer = MemoryContextAlloc(TopMemoryContext, PqSendBufferSize as Size).cast::<c_char>();
    /* PqSendPointer = PqSendStart = PqRecvPointer = PqRecvLength = 0; */
    PqRecvLength = 0;
    PqRecvPointer = 0;
    PqSendStart = 0;
    PqSendPointer = 0;
    PqCommBusy = false;
    PqCommReadingMsg = false;

    /* set up process-exit hook to close the socket */
    on_proc_exit(Some(socket_close), 0);

    /*
     * In backends (as soon as forked) we operate the underlying socket in
     * nonblocking mode and use latches to implement blocking semantics if
     * needed. That allows us to provide safely interruptible reads and
     * writes.
     */
    #[cfg(not(windows))]
    if !pg_set_noblock((*port).sock) {
        ereport!(
            FATAL,
            errmsg!("could not set socket to nonblocking mode: %m")
        );
    }

    /* Don't give the socket to any subprograms we execute. */
    #[cfg(not(windows))]
    if fcntl((*port).sock, F_SETFD, FD_CLOEXEC) < 0 {
        elog!(FATAL, "fcntl(F_SETFD) failed on socket: %m");
    }

    FeBeWaitSet = CreateWaitEventSet(null_mut(), FeBeWaitSetNEvents);
    socket_pos = AddWaitEventToSet(
        FeBeWaitSet,
        WL_SOCKET_WRITEABLE as uint32,
        (*port).sock,
        null_mut(),
        null_mut(),
    );
    latch_pos = AddWaitEventToSet(
        FeBeWaitSet,
        WL_LATCH_SET as uint32,
        PGINVALID_SOCKET,
        MyLatch,
        null_mut(),
    );
    AddWaitEventToSet(
        FeBeWaitSet,
        WL_POSTMASTER_DEATH as uint32,
        PGINVALID_SOCKET,
        null_mut(),
        null_mut(),
    );

    /*
     * The event positions match the order we added them, but let's sanity
     * check them to be sure.
     */
    Assert!(socket_pos == FeBeWaitSetSocketPos);
    Assert!(latch_pos == FeBeWaitSetLatchPos);

    port
}

/* --------------------------------
 *		socket_comm_reset - reset libpq during error recovery
 *
 * This is called from error recovery at the outer idle loop.  It's
 * just to get us out of trouble if we somehow manage to elog() from
 * inside a pqcomm.c routine (which ideally will never happen, but...)
 * --------------------------------
 */
unsafe extern "C" fn socket_comm_reset() {
    /* Do not throw away pending data, but do reset the busy flag */
    PqCommBusy = false;
}

/* --------------------------------
 *		socket_close - shutdown libpq at backend exit
 *
 * This is the one pg_on_exit_callback in place during BackendInitialize().
 * That function's unusual signal handling constrains that this callback be
 * safe to run at any instant.
 * --------------------------------
 */
#[allow(unused_variables)]
unsafe extern "C" fn socket_close(code: c_int, arg: Datum) {
    /* Nothing to do in a standalone backend, where MyProcPort is NULL. */
    if !MyProcPort.is_null() {
        #[cfg(ENABLE_GSS)]
        {
            /*
             * Shutdown GSSAPI layer.  This section does nothing when interrupting
             * BackendInitialize(), because pg_GSS_recvauth() makes first use of
             * "ctx" and "cred".
             *
             * Note that we don't bother to free MyProcPort->gss, since we're
             * about to exit anyway.
             */
            if !(*MyProcPort).gss.is_null() {
                let mut min_s: OM_uint32 = 0; /* uninitialized in the C */

                if (*(*MyProcPort).gss).ctx != GSS_C_NO_CONTEXT {
                    gss_delete_sec_context(
                        &raw mut min_s,
                        &raw mut (*(*MyProcPort).gss).ctx,
                        null_mut(),
                    );
                }

                if (*(*MyProcPort).gss).cred != GSS_C_NO_CREDENTIAL {
                    gss_release_cred(&raw mut min_s, &raw mut (*(*MyProcPort).gss).cred);
                }
            }
        } /* ENABLE_GSS */

        /*
         * Cleanly shut down SSL layer.  Nowhere else does a postmaster child
         * call this, so this is safe when interrupting BackendInitialize().
         */
        secure_close(MyProcPort);

        /*
         * Formerly we did an explicit close() here, but it seems better to
         * leave the socket open until the process dies.  This allows clients
         * to perform a "synchronous close" if they care --- wait till the
         * transport layer reports connection closure, and you can be sure the
         * backend has exited.
         *
         * We do set sock to PGINVALID_SOCKET to prevent any further I/O,
         * though.
         */
        (*MyProcPort).sock = PGINVALID_SOCKET;
    }
}

/* --------------------------------
 * Postmaster functions to handle sockets.
 * --------------------------------
 */

/*
 * ListenServerPort -- open a "listening" port to accept connections.
 *
 * family should be AF_UNIX or AF_UNSPEC; portNumber is the port number.
 * For AF_UNIX ports, hostName should be NULL and unixSocketDir must be
 * specified.  For TCP ports, hostName is either NULL for all interfaces or
 * the interface to listen on, and unixSocketDir is ignored (can be NULL).
 *
 * Successfully opened sockets are appended to the ListenSockets[] array.  On
 * entry, *NumListenSockets holds the number of elements currently in the
 * array, and it is updated to reflect the opened sockets.  MaxListen is the
 * allocated size of the array.
 *
 * RETURNS: STATUS_OK or STATUS_ERROR
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ListenServerPort(
    family: c_int,
    hostName: *const c_char,
    portNumber: u16,
    unixSocketDir: *const c_char,
    ListenSockets: *mut pgsocket,
    NumListenSockets: *mut c_int,
    MaxListen: c_int,
) -> c_int {
    pg_func!(ListenServerPort);

    let mut fd: pgsocket;
    let mut err: c_int;
    let mut maxconn: c_int;
    let ret: c_int;
    let mut portNumberStr: [c_char; 32] = [0; 32]; /* uninitialized in the C */
    let mut familyDesc: *const c_char;
    let mut familyDescBuf: [c_char; 64] = [0; 64]; /* uninitialized in the C */
    let mut addrDesc: *const c_char;
    let mut addrBuf: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize]; /* uninitialized in the C */
    let service: *mut c_char;
    let mut addrs: *mut addrinfo = null_mut();
    let mut addr: *mut addrinfo;
    /* uninitialized in the C; MemSet below */
    let mut hint: addrinfo = core::mem::zeroed();
    let mut added: c_int = 0;
    let mut unixSocketPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    #[cfg(any(not(windows), IPV6_V6ONLY))]
    let one: c_int = 1;

    /* Initialize hint structure */
    MemSet(&raw mut hint, 0, size_of::<addrinfo>());
    hint.ai_family = family;
    hint.ai_flags = AI_PASSIVE;
    hint.ai_socktype = SOCK_STREAM as _;

    if family == AF_UNIX {
        /*
         * Create unixSocketPath from portNumber and unixSocketDir and lock
         * that file path
         */
        UNIXSOCK_PATH(&raw mut unixSocketPath, portNumber as c_int, unixSocketDir);
        if strlen(unixSocketPath.as_ptr()) >= UNIXSOCK_PATH_BUFLEN {
            ereport!(
                LOG,
                errmsg!(
                    "Unix-domain socket path \"%s\" is too long (maximum %zu bytes)",
                    unixSocketPath.as_ptr(),
                    UNIXSOCK_PATH_BUFLEN - 1
                )
            );
            return STATUS_ERROR;
        }
        if Lock_AF_UNIX(unixSocketDir, unixSocketPath.as_ptr()) != STATUS_OK {
            return STATUS_ERROR;
        }
        service = unixSocketPath.as_mut_ptr();
    } else {
        snprintf!(
            portNumberStr.as_mut_ptr(),
            size_of::<[c_char; 32]>(),
            "%d",
            portNumber as c_int
        );
        service = portNumberStr.as_mut_ptr();
    }

    ret = pg_getaddrinfo_all(hostName, service, &raw const hint, &raw mut addrs);
    if ret != 0 || addrs.is_null() {
        if !hostName.is_null() {
            ereport!(
                LOG,
                errmsg!(
                    "could not translate host name \"%s\", service \"%s\" to address: %s",
                    hostName,
                    service,
                    gai_strerror(ret)
                )
            );
        } else {
            ereport!(
                LOG,
                errmsg!(
                    "could not translate service \"%s\" to address: %s",
                    service,
                    gai_strerror(ret)
                )
            );
        }
        if !addrs.is_null() {
            pg_freeaddrinfo_all(hint.ai_family, addrs);
        }
        return STATUS_ERROR;
    }

    addr = addrs;
    while !addr.is_null() {
        if family != AF_UNIX && (*addr).ai_family == AF_UNIX {
            /*
             * Only set up a unix domain socket when they really asked for it.
             * The service/port is different in that case.
             */
            addr = (*addr).ai_next;
            continue;
        }

        /* See if there is still room to add 1 more socket. */
        if *NumListenSockets == MaxListen {
            ereport!(
                LOG,
                errmsg!(
                    "could not bind to all requested addresses: MAXLISTEN (%d) exceeded",
                    MaxListen
                )
            );
            break;
        }

        /* set up address family name for log messages */
        match (*addr).ai_family {
            f if f == AF_INET => {
                familyDesc = gettext(c"IPv4".as_ptr());
            }
            f if f == AF_INET6 => {
                familyDesc = gettext(c"IPv6".as_ptr());
            }
            f if f == AF_UNIX => {
                familyDesc = gettext(c"Unix".as_ptr());
            }
            _ => {
                snprintf!(
                    familyDescBuf.as_mut_ptr(),
                    size_of::<[c_char; 64]>(),
                    _("unrecognized address family %d"),
                    (*addr).ai_family
                );
                familyDesc = familyDescBuf.as_ptr();
            }
        }

        /* set up text form of address for log messages */
        if (*addr).ai_family == AF_UNIX {
            addrDesc = unixSocketPath.as_ptr();
        } else {
            pg_getnameinfo_all(
                (*addr).ai_addr as *const sockaddr_storage,
                (*addr).ai_addrlen as c_int,
                addrBuf.as_mut_ptr(),
                size_of::<[c_char; NI_MAXHOST as usize]>() as c_int,
                null_mut(),
                0,
                NI_NUMERICHOST,
            );
            addrDesc = addrBuf.as_ptr();
        }

        fd = socket((*addr).ai_family, SOCK_STREAM as _, 0);
        if fd == PGINVALID_SOCKET {
            ereport!(
                LOG,
                errcode_for_socket_access(),
                /* translator: first %s is IPv4, IPv6, or Unix */
                errmsg!(
                    "could not create %s socket for address \"%s\": %m",
                    familyDesc,
                    addrDesc
                )
            );
            addr = (*addr).ai_next;
            continue;
        }

        #[cfg(not(windows))]
        {
            /* Don't give the listen socket to any subprograms we execute. */
            if fcntl(fd, F_SETFD, FD_CLOEXEC) < 0 {
                elog!(FATAL, "fcntl(F_SETFD) failed on socket: %m");
            }

            /*
             * Without the SO_REUSEADDR flag, a new postmaster can't be started
             * right away after a stop or crash, giving "address already in use"
             * error on TCP ports.
             *
             * On win32, however, this behavior only happens if the
             * SO_EXCLUSIVEADDRUSE is set. With SO_REUSEADDR, win32 allows
             * multiple servers to listen on the same address, resulting in
             * unpredictable behavior. With no flags at all, win32 behaves as Unix
             * with SO_REUSEADDR.
             */
            if (*addr).ai_family != AF_UNIX {
                if setsockopt(
                    fd,
                    SOL_SOCKET,
                    SO_REUSEADDR,
                    (&raw const one).cast::<c_void>(),
                    size_of::<c_int>() as socklen_t,
                ) == -1
                {
                    ereport!(
                        LOG,
                        errcode_for_socket_access(),
                        /* translator: third %s is IPv4 or IPv6 */
                        errmsg!(
                            "%s(%s) failed for %s address \"%s\": %m",
                            c"setsockopt".as_ptr(),
                            c"SO_REUSEADDR".as_ptr(),
                            familyDesc,
                            addrDesc
                        )
                    );
                    closesocket(fd);
                    addr = (*addr).ai_next;
                    continue;
                }
            }
        }

        #[cfg(IPV6_V6ONLY)]
        if (*addr).ai_family == AF_INET6 {
            if setsockopt(
                fd,
                IPPROTO_IPV6 as _,
                IPV6_V6ONLY,
                (&raw const one).cast::<c_void>(),
                size_of::<c_int>() as socklen_t,
            ) == -1
            {
                ereport!(
                    LOG,
                    errcode_for_socket_access(),
                    /* translator: third %s is IPv6 */
                    errmsg!(
                        "%s(%s) failed for %s address \"%s\": %m",
                        c"setsockopt".as_ptr(),
                        c"IPV6_V6ONLY".as_ptr(),
                        familyDesc,
                        addrDesc
                    )
                );
                closesocket(fd);
                addr = (*addr).ai_next;
                continue;
            }
        }

        /*
         * Note: This might fail on some OS's, like Linux older than
         * 2.4.21-pre3, that don't have the IPV6_V6ONLY socket option, and map
         * ipv4 addresses to ipv6.  It will show ::ffff:ipv4 for all ipv4
         * connections.
         */
        err = bind(fd, (*addr).ai_addr, (*addr).ai_addrlen);
        if err < 0 {
            let saved_errno: c_int = *errno();

            ereport!(
                LOG,
                errcode_for_socket_access(),
                /* translator: first %s is IPv4, IPv6, or Unix */
                errmsg!("could not bind %s address \"%s\": %m", familyDesc, addrDesc),
                if saved_errno == EADDRINUSE {
                    if (*addr).ai_family == AF_UNIX {
                        errhint!(
                            "Is another postmaster already running on port %d?",
                            portNumber as c_int
                        )
                    } else {
                        errhint!(
                            "Is another postmaster already running on port %d? If not, wait a few seconds and retry.",
                            portNumber as c_int
                        )
                    }
                } else {
                    0
                }
            );
            closesocket(fd);
            addr = (*addr).ai_next;
            continue;
        }

        if (*addr).ai_family == AF_UNIX {
            if Setup_AF_UNIX(service) != STATUS_OK {
                closesocket(fd);
                break;
            }
        }

        /*
         * Select appropriate accept-queue length limit.  It seems reasonable
         * to use a value similar to the maximum number of child processes
         * that the postmaster will permit.
         */
        maxconn = MaxConnections.wrapping_mul(2);

        err = listen(fd, maxconn);
        if err < 0 {
            ereport!(
                LOG,
                errcode_for_socket_access(),
                /* translator: first %s is IPv4, IPv6, or Unix */
                errmsg!(
                    "could not listen on %s address \"%s\": %m",
                    familyDesc,
                    addrDesc
                )
            );
            closesocket(fd);
            addr = (*addr).ai_next;
            continue;
        }

        if (*addr).ai_family == AF_UNIX {
            ereport!(LOG, errmsg!("listening on Unix socket \"%s\"", addrDesc));
        } else {
            ereport!(
                LOG,
                /* translator: first %s is IPv4 or IPv6 */
                errmsg!(
                    "listening on %s address \"%s\", port %d",
                    familyDesc,
                    addrDesc,
                    portNumber as c_int
                )
            );
        }

        /* *NumListenSockets < MaxListen, checked above */
        *ListenSockets.offset(*NumListenSockets as isize) = fd;
        *NumListenSockets += 1;
        added += 1;
        addr = (*addr).ai_next;
    }

    pg_freeaddrinfo_all(hint.ai_family, addrs);

    if added == 0 {
        return STATUS_ERROR;
    }

    STATUS_OK
}

/*
 * Lock_AF_UNIX -- configure unix socket file path
 */
unsafe fn Lock_AF_UNIX(unixSocketDir: *const c_char, unixSocketPath: *const c_char) -> c_int {
    /* no lock file for abstract sockets */
    if *unixSocketPath.add(0) == b'@' as c_char {
        return STATUS_OK;
    }

    /*
     * Grab an interlock file associated with the socket file.
     *
     * Note: there are two reasons for using a socket lock file, rather than
     * trying to interlock directly on the socket itself.  First, it's a lot
     * more portable, and second, it lets us remove any pre-existing socket
     * file without race conditions.
     */
    CreateSocketLockFile(unixSocketPath, true, unixSocketDir);

    /*
     * Once we have the interlock, we can safely delete any pre-existing
     * socket file to avoid failure at bind() time.
     */
    let _ = unlink(unixSocketPath);

    /*
     * Remember socket file pathnames for later maintenance.
     */
    sock_paths = lappend(sock_paths, pstrdup(unixSocketPath).cast());

    STATUS_OK
}

/*
 * Setup_AF_UNIX -- configure unix socket permissions
 */
unsafe fn Setup_AF_UNIX(sock_path: *const c_char) -> c_int {
    pg_func!(Setup_AF_UNIX);

    /* no file system permissions for abstract sockets */
    if *sock_path.add(0) == b'@' as c_char {
        return STATUS_OK;
    }

    /*
     * Fix socket ownership/permission if requested.  Note we must do this
     * before we listen() to avoid a window where unwanted connections could
     * get accepted.
     */
    Assert!(!Unix_socket_group.is_null());
    if *Unix_socket_group.add(0) != b'\0' as c_char {
        #[cfg(windows)]
        elog!(
            WARNING,
            "configuration item \"unix_socket_group\" is not supported on this platform"
        );
        #[cfg(not(windows))]
        {
            let mut endptr: *mut c_char = null_mut(); /* uninitialized in the C */
            let val: core::ffi::c_ulong;
            let gid: gid_t;

            val = strtoul(Unix_socket_group, &raw mut endptr, 10);
            if *endptr == b'\0' as c_char {
                /* numeric group id */
                gid = val as gid_t;
            } else {
                /* convert group name to id */
                let gr: *mut group;

                gr = getgrnam(Unix_socket_group);
                if gr.is_null() {
                    ereport!(
                        LOG,
                        errmsg!("group \"%s\" does not exist", Unix_socket_group)
                    );
                    return STATUS_ERROR;
                }
                gid = (*gr).gr_gid;
            }
            /* -1 converted to uid_t: leave the owner unchanged */
            if chown(sock_path, -1 as c_int as uid_t, gid) == -1 {
                ereport!(
                    LOG,
                    errcode_for_file_access(),
                    errmsg!("could not set group of file \"%s\": %m", sock_path)
                );
                return STATUS_ERROR;
            }
        }
    }

    if chmod(sock_path, Unix_socket_permissions as mode_t) == -1 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!("could not set permissions of file \"%s\": %m", sock_path)
        );
        return STATUS_ERROR;
    }
    STATUS_OK
}

/*
 * AcceptConnection -- accept a new connection with client using
 *		server port.  Fills *client_sock with the FD and endpoint info
 *		of the new connection.
 *
 * ASSUME: that this doesn't need to be non-blocking because
 *		the Postmaster waits for the socket to be ready to accept().
 *
 * RETURNS: STATUS_OK or STATUS_ERROR
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AcceptConnection(
    server_fd: pgsocket,
    client_sock: *mut ClientSocket,
) -> c_int {
    pg_func!(AcceptConnection);

    /* accept connection and fill in the client (remote) address */
    (*client_sock).raddr.salen = size_of::<sockaddr_storage>() as socklen_t;
    (*client_sock).sock = accept(
        server_fd,
        (&raw mut (*client_sock).raddr.addr).cast::<sockaddr>(),
        &raw mut (*client_sock).raddr.salen,
    );
    if (*client_sock).sock == PGINVALID_SOCKET {
        ereport!(
            LOG,
            errcode_for_socket_access(),
            errmsg!("could not accept new connection: %m")
        );

        /*
         * If accept() fails then postmaster.c will still see the server
         * socket as read-ready, and will immediately try again.  To avoid
         * uselessly sucking lots of CPU, delay a bit before trying again.
         * (The most likely reason for failure is being out of kernel file
         * table slots; we can do little except hope some will get freed up.)
         */
        pg_usleep(100000 as c_long); /* wait 0.1 sec */
        return STATUS_ERROR;
    }

    STATUS_OK
}

/*
 * TouchSocketFiles -- mark socket files as recently accessed
 *
 * This routine should be called every so often to ensure that the socket
 * files have a recent mod date (ordinary operations on sockets usually won't
 * change the mod date).  That saves them from being removed by
 * overenthusiastic /tmp-directory-cleaner daemons.  (Another reason we should
 * never have put the socket file in /tmp...)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TouchSocketFiles() {
    let mut l: *mut ListCell;

    /* Loop through all created sockets... */
    foreach!(l, sock_paths, {
        let sock_path: *mut c_char = (*lfirst(l)).cast::<c_char>();

        /* Ignore errors; there's no point in complaining */
        let _ = utime(sock_path, null_mut());
    });
}

/*
 * RemoveSocketFiles -- unlink socket files at postmaster shutdown
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveSocketFiles() {
    let mut l: *mut ListCell;

    /* Loop through all created sockets... */
    foreach!(l, sock_paths, {
        let sock_path: *mut c_char = (*lfirst(l)).cast::<c_char>();

        /* Ignore any error. */
        let _ = unlink(sock_path);
    });
    /* Since we're about to exit, no need to reclaim storage */
}

/* --------------------------------
 * Low-level I/O routines begin here.
 *
 * These routines communicate with a frontend client across a connection
 * already established by the preceding routines.
 * --------------------------------
 */

/* --------------------------------
 *			  socket_set_nonblocking - set socket blocking/non-blocking
 *
 * Sets the socket non-blocking if nonblocking is true, or sets it
 * blocking otherwise.
 * --------------------------------
 */
unsafe fn socket_set_nonblocking(nonblocking: bool) {
    pg_func!(socket_set_nonblocking);

    if MyProcPort.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_DOES_NOT_EXIST),
            errmsg!("there is no client connection")
        );
    }

    (*MyProcPort).noblock = nonblocking;
}

/* --------------------------------
 *		pq_recvbuf - load some bytes into the input buffer
 *
 *		returns 0 if OK, EOF if trouble
 * --------------------------------
 */
unsafe fn pq_recvbuf() -> c_int {
    pg_func!(pq_recvbuf);

    if PqRecvPointer > 0 {
        if PqRecvLength > PqRecvPointer {
            /* still some unread data, left-justify it in the buffer */
            /* PqRecvLength > PqRecvPointer: the differences are positive */
            memmove(
                PqRecvBuffer_at(0).cast::<c_void>(),
                PqRecvBuffer_at(PqRecvPointer).cast::<c_void>(),
                (PqRecvLength - PqRecvPointer) as usize,
            );
            PqRecvLength -= PqRecvPointer;
            PqRecvPointer = 0;
        } else {
            /* PqRecvLength = PqRecvPointer = 0; */
            PqRecvPointer = 0;
            PqRecvLength = 0;
        }
    }

    /* Ensure that we're in blocking mode */
    socket_set_nonblocking(false);

    /* Can fill buffer from PqRecvLength and upwards */
    loop {
        let r: c_int;

        *errno() = 0;

        r = secure_read(
            MyProcPort,
            PqRecvBuffer_at(PqRecvLength).cast::<c_void>(),
            PQ_RECV_BUFFER_SIZE.wrapping_sub(PqRecvLength) as usize,
        ) as c_int;

        if r < 0 {
            if *errno() == EINTR {
                continue; /* Ok if interrupted */
            }

            /*
             * Careful: an ereport() that tries to write to the client would
             * cause recursion to here, leading to stack overflow and core
             * dump!  This message must go *only* to the postmaster log.
             *
             * If errno is zero, assume it's EOF and let the caller complain.
             */
            if *errno() != 0 {
                ereport!(
                    COMMERROR,
                    errcode_for_socket_access(),
                    errmsg!("could not receive data from client: %m")
                );
            }
            return EOF;
        }
        if r == 0 {
            /*
             * EOF detected.  We used to write a log message here, but it's
             * better to expect the ultimate caller to do that.
             */
            return EOF;
        }
        /* r contains number of bytes read, so just incr length */
        PqRecvLength = PqRecvLength.wrapping_add(r);
        return 0;
    }
}

/* --------------------------------
 *		pq_getbyte	- get a single byte from connection, or return EOF
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getbyte() -> c_int {
    Assert!(PqCommReadingMsg);

    while PqRecvPointer >= PqRecvLength {
        if pq_recvbuf() != 0 {
            /* If nothing in buffer, then recv some */
            return EOF; /* Failed to recv data */
        }
    }
    /* PqRecvBuffer[PqRecvPointer++]: PqRecvPointer < PqRecvLength here */
    let c: c_char = *PqRecvBuffer_at(PqRecvPointer);
    PqRecvPointer += 1;
    c as c_uchar as c_int
}

/* --------------------------------
 *		pq_peekbyte		- peek at next byte from connection
 *
 *	 Same as pq_getbyte() except we don't advance the pointer.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_peekbyte() -> c_int {
    Assert!(PqCommReadingMsg);

    while PqRecvPointer >= PqRecvLength {
        if pq_recvbuf() != 0 {
            /* If nothing in buffer, then recv some */
            return EOF; /* Failed to recv data */
        }
    }
    *PqRecvBuffer_at(PqRecvPointer) as c_uchar as c_int
}

/* --------------------------------
 *		pq_getbyte_if_available - get a single byte from connection,
 *			if available
 *
 * The received byte is stored in *c. Returns 1 if a byte was read,
 * 0 if no data was available, or EOF if trouble.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getbyte_if_available(c: *mut c_uchar) -> c_int {
    pg_func!(pq_getbyte_if_available);

    let mut r: c_int;

    Assert!(PqCommReadingMsg);

    if PqRecvPointer < PqRecvLength {
        /* *c = PqRecvBuffer[PqRecvPointer++]; */
        *c = *PqRecvBuffer_at(PqRecvPointer) as c_uchar;
        PqRecvPointer += 1;
        return 1;
    }

    /* Put the socket into non-blocking mode */
    socket_set_nonblocking(true);

    *errno() = 0;

    r = secure_read(MyProcPort, c.cast::<c_void>(), 1) as c_int;
    if r < 0 {
        /*
         * Ok if no data available without blocking or interrupted (though
         * EINTR really shouldn't happen with a non-blocking socket). Report
         * other errors.
         */
        if *errno() == EAGAIN || *errno() == EWOULDBLOCK || *errno() == EINTR {
            r = 0;
        } else {
            /*
             * Careful: an ereport() that tries to write to the client would
             * cause recursion to here, leading to stack overflow and core
             * dump!  This message must go *only* to the postmaster log.
             *
             * If errno is zero, assume it's EOF and let the caller complain.
             */
            if *errno() != 0 {
                ereport!(
                    COMMERROR,
                    errcode_for_socket_access(),
                    errmsg!("could not receive data from client: %m")
                );
            }
            r = EOF;
        }
    } else if r == 0 {
        /* EOF detected */
        r = EOF;
    }

    r
}

/* --------------------------------
 *		pq_getbytes		- get a known number of bytes from connection
 *
 *		returns 0 if OK, EOF if trouble
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getbytes(b: *mut c_void, mut len: usize) -> c_int {
    let mut s: *mut c_char = b.cast::<c_char>();
    let mut amount: usize;

    Assert!(PqCommReadingMsg);

    while len > 0 {
        while PqRecvPointer >= PqRecvLength {
            if pq_recvbuf() != 0 {
                /* If nothing in buffer, then recv some */
                return EOF; /* Failed to recv data */
            }
        }
        /* PqRecvLength > PqRecvPointer: the int difference is positive */
        amount = (PqRecvLength - PqRecvPointer) as usize;
        if amount > len {
            amount = len;
        }
        memcpy(
            s.cast::<c_void>(),
            PqRecvBuffer_at(PqRecvPointer).cast::<c_void>(),
            amount,
        );
        /* PqRecvPointer += amount: amount <= PqRecvLength - PqRecvPointer */
        PqRecvPointer = (PqRecvPointer as usize + amount) as c_int;
        s = s.add(amount);
        len -= amount; /* amount <= len */
    }
    0
}

/* --------------------------------
 *		pq_discardbytes		- throw away a known number of bytes
 *
 *		same as pq_getbytes except we do not copy the data to anyplace.
 *		this is used for resynchronizing after read errors.
 *
 *		returns 0 if OK, EOF if trouble
 * --------------------------------
 */
unsafe fn pq_discardbytes(mut len: usize) -> c_int {
    let mut amount: usize;

    Assert!(PqCommReadingMsg);

    while len > 0 {
        while PqRecvPointer >= PqRecvLength {
            if pq_recvbuf() != 0 {
                /* If nothing in buffer, then recv some */
                return EOF; /* Failed to recv data */
            }
        }
        /* PqRecvLength > PqRecvPointer: the int difference is positive */
        amount = (PqRecvLength - PqRecvPointer) as usize;
        if amount > len {
            amount = len;
        }
        /* PqRecvPointer += amount: amount <= PqRecvLength - PqRecvPointer */
        PqRecvPointer = (PqRecvPointer as usize + amount) as c_int;
        len -= amount; /* amount <= len */
    }
    0
}

/* --------------------------------
 *		pq_buffer_remaining_data	- return number of bytes in receive buffer
 *
 * This will *not* attempt to read more data. And reading up to that number of
 * bytes should not cause reading any more data either.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_buffer_remaining_data() -> isize {
    Assert!(PqRecvLength >= PqRecvPointer);
    PqRecvLength.wrapping_sub(PqRecvPointer) as isize
}

/* --------------------------------
 *		pq_startmsgread - begin reading a message from the client.
 *
 *		This must be called before any of the pq_get* functions.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_startmsgread() {
    pg_func!(pq_startmsgread);

    /*
     * There shouldn't be a read active already, but let's check just to be
     * sure.
     */
    if PqCommReadingMsg {
        ereport!(
            FATAL,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("terminating connection because protocol synchronization was lost")
        );
    }

    PqCommReadingMsg = true;
}

/* --------------------------------
 *		pq_endmsgread	- finish reading message.
 *
 *		This must be called after reading a message with pq_getbytes()
 *		and friends, to indicate that we have read the whole message.
 *		pq_getmessage() does this implicitly.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_endmsgread() {
    Assert!(PqCommReadingMsg);

    PqCommReadingMsg = false;
}

/* --------------------------------
 *		pq_is_reading_msg - are we currently reading a message?
 *
 * This is used in error recovery at the outer idle loop to detect if we have
 * lost protocol sync, and need to terminate the connection. pq_startmsgread()
 * will check for that too, but it's nicer to detect it earlier.
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_is_reading_msg() -> bool {
    PqCommReadingMsg
}

/* --------------------------------
 *		pq_getmessage	- get a message with length word from connection
 *
 *		The return value is placed in an expansible StringInfo, which has
 *		already been initialized by the caller.
 *		Only the message body is placed in the StringInfo; the length word
 *		is removed.  Also, s->cursor is initialized to zero for convenience
 *		in scanning the message contents.
 *
 *		maxlen is the upper limit on the length of the
 *		message we are willing to accept.  We abort the connection (by
 *		returning EOF) if client tries to send more than that.
 *
 *		returns 0 if OK, EOF if trouble
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_getmessage(s: StringInfo, maxlen: c_int) -> c_int {
    pg_func!(pq_getmessage);

    let mut len: int32 = 0; /* uninitialized in the C; filled in by pq_getbytes() */

    Assert!(PqCommReadingMsg);

    resetStringInfo(s);

    /* Read message length word */
    if pq_getbytes((&raw mut len).cast::<c_void>(), 4) == EOF {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("unexpected EOF within message length word")
        );
        return EOF;
    }

    len = pg_ntoh32(len as uint32) as int32;

    if len < 4 || len > maxlen {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid message length")
        );
        return EOF;
    }

    len -= 4; /* discount length itself; len >= 4, checked just above */

    if len > 0 {
        /*
         * Allocate space for message.  If we run out of room (ridiculously
         * large message), we will elog(ERROR), but we want to discard the
         * message body so as not to lose communication sync.
         *
         * PERF: when the buffer, just reset, already has room for the
         * message, enlargeStringInfo() would return at once without any
         * error (its tests: len < MaxAllocSize - 0, then len + 0 + 1 <=
         * maxlen), so the TRY block, a sigsetjmp() for every message, is
         * skipped.
         */
        if !((len as Size) < MaxAllocSize && len < (*s).maxlen) {
            let mut pg_try = PG_TRY(|| {
                enlargeStringInfo(s, len);
            });
            if PG_CATCH(&mut pg_try) {
                if pq_discardbytes(len as usize) == EOF {
                    ereport!(
                        COMMERROR,
                        errcode(ERRCODE_PROTOCOL_VIOLATION),
                        errmsg!("incomplete message from client")
                    );
                }

                /* we discarded the rest of the message so we're back in sync. */
                PqCommReadingMsg = false;
                PG_RE_THROW();
            }
            PG_END_TRY(pg_try);
        }

        /* And grab the message */
        if pq_getbytes((*s).data.cast::<c_void>(), len as usize) == EOF {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("incomplete message from client")
            );
            return EOF;
        }
        (*s).len = len;
        /* Place a trailing null per StringInfo convention */
        *(*s).data.offset(len as isize) = b'\0' as c_char;
    }

    /* finished reading the message. */
    PqCommReadingMsg = false;

    0
}

#[inline(always)]
unsafe fn internal_putbytes(b: *const c_void, mut len: usize) -> c_int {
    let mut s: *const c_char = b.cast::<c_char>();

    while len > 0 {
        /* If buffer is full, then flush it out */
        if PqSendPointer >= PqSendBufferSize as usize {
            socket_set_nonblocking(false);
            if internal_flush() != 0 {
                return EOF;
            }
        }

        /*
         * If the buffer is empty and data length is larger than the buffer
         * size, send it without buffering.  Otherwise, copy as much data as
         * possible into the buffer.
         */
        if len >= PqSendBufferSize as usize && PqSendStart == PqSendPointer {
            let mut start: usize = 0;

            socket_set_nonblocking(false);
            if internal_flush_buffer(s, &raw mut start, &raw mut len) != 0 {
                return EOF;
            }
        } else {
            /* computed in size_t, as the C's int - size_t is */
            let mut amount: usize = (PqSendBufferSize as usize).wrapping_sub(PqSendPointer);

            if amount > len {
                amount = len;
            }
            memcpy(
                PqSendBuffer.add(PqSendPointer).cast::<c_void>(),
                s.cast::<c_void>(),
                amount,
            );
            PqSendPointer = PqSendPointer.wrapping_add(amount);
            s = s.add(amount);
            len -= amount; /* amount <= len */
        }
    }

    0
}

/* --------------------------------
 *		socket_flush		- flush pending output
 *
 *		returns 0 if OK, EOF if trouble
 * --------------------------------
 */
unsafe extern "C" fn socket_flush() -> c_int {
    let res: c_int;

    /* No-op if reentrant call */
    if PqCommBusy {
        return 0;
    }
    PqCommBusy = true;
    socket_set_nonblocking(false);
    res = internal_flush();
    PqCommBusy = false;
    res
}

/* --------------------------------
 *		internal_flush - flush pending output
 *
 * Returns 0 if OK (meaning everything was sent, or operation would block
 * and the socket is in non-blocking mode), or EOF if trouble.
 * --------------------------------
 */
#[inline(always)]
unsafe fn internal_flush() -> c_int {
    internal_flush_buffer(PqSendBuffer, &raw mut PqSendStart, &raw mut PqSendPointer)
}

/* --------------------------------
 *		internal_flush_buffer - flush the given buffer content
 *
 * Returns 0 if OK (meaning everything was sent, or operation would block
 * and the socket is in non-blocking mode), or EOF if trouble.
 * --------------------------------
 */
#[inline(never)] /* pg_noinline */
unsafe fn internal_flush_buffer(buf: *const c_char, start: *mut usize, end: *mut usize) -> c_int {
    pg_func!(internal_flush_buffer);

    static mut last_reported_send_errno: c_int = 0;

    let mut bufptr: *const c_char = buf.add(*start);
    let bufend: *const c_char = buf.add(*end);

    while bufptr < bufend {
        let r: c_int;

        r = secure_write(
            MyProcPort,
            bufptr.cast::<c_void>(),
            bufend.offset_from(bufptr) as usize,
        ) as c_int;

        if r <= 0 {
            if *errno() == EINTR {
                continue; /* Ok if we were interrupted */
            }

            /*
             * Ok if no data writable without blocking, and the socket is in
             * non-blocking mode.
             */
            if *errno() == EAGAIN || *errno() == EWOULDBLOCK {
                return 0;
            }

            /*
             * Careful: an ereport() that tries to write to the client would
             * cause recursion to here, leading to stack overflow and core
             * dump!  This message must go *only* to the postmaster log.
             *
             * If a client disconnects while we're in the midst of output, we
             * might write quite a bit of data before we get to a safe query
             * abort point.  So, suppress duplicate log messages.
             */
            if *errno() != last_reported_send_errno {
                last_reported_send_errno = *errno();
                ereport!(
                    COMMERROR,
                    errcode_for_socket_access(),
                    errmsg!("could not send data to client: %m")
                );
            }

            /*
             * We drop the buffered data anyway so that processing can
             * continue, even though we'll probably quit soon. We also set a
             * flag that'll cause the next CHECK_FOR_INTERRUPTS to terminate
             * the connection.
             */
            /* *start = *end = 0; */
            *end = 0;
            *start = 0;
            write_volatile(&raw mut ClientConnectionLost, 1);
            write_volatile(&raw mut InterruptPending, 1);
            return EOF;
        }

        last_reported_send_errno = 0; /* reset after any successful send */
        bufptr = bufptr.offset(r as isize);
        *start = (*start).wrapping_add(r as usize);
    }

    /* *start = *end = 0; */
    *end = 0;
    *start = 0;
    0
}

/* --------------------------------
 *		pq_flush_if_writable - flush pending output if writable without blocking
 *
 * Returns 0 if OK, or EOF if trouble.
 * --------------------------------
 */
unsafe extern "C" fn socket_flush_if_writable() -> c_int {
    let res: c_int;

    /* Quick exit if nothing to do */
    if PqSendPointer == PqSendStart {
        return 0;
    }

    /* No-op if reentrant call */
    if PqCommBusy {
        return 0;
    }

    /* Temporarily put the socket into non-blocking mode */
    socket_set_nonblocking(true);

    PqCommBusy = true;
    res = internal_flush();
    PqCommBusy = false;
    res
}

/* --------------------------------
 *	socket_is_send_pending	- is there any pending data in the output buffer?
 * --------------------------------
 */
unsafe extern "C" fn socket_is_send_pending() -> bool {
    PqSendStart < PqSendPointer
}

/* --------------------------------
 * Message-level I/O routines begin here.
 * --------------------------------
 */

/* --------------------------------
 *		socket_putmessage - send a normal message (suppressed in COPY OUT mode)
 *
 *		msgtype is a message type code to place before the message body.
 *
 *		len is the length of the message body data at *s.  A message length
 *		word (equal to len+4 because it counts itself too) is inserted by this
 *		routine.
 *
 *		We suppress messages generated while pqcomm.c is busy.  This
 *		avoids any possibility of messages being inserted within other
 *		messages.  The only known trouble case arises if SIGQUIT occurs
 *		during a pqcomm.c routine --- quickdie() will try to send a warning
 *		message, and the most reasonable approach seems to be to drop it.
 *
 *		returns 0 if OK, EOF if trouble
 * --------------------------------
 */
unsafe extern "C" fn socket_putmessage(msgtype: c_char, s: *const c_char, len: usize) -> c_int {
    let n32: uint32;

    Assert!(msgtype as c_int != 0);

    if PqCommBusy {
        return 0;
    }
    PqCommBusy = true;

    /*
     * PERF: 19.0 always makes three internal_putbytes calls (type byte,
     * length word, body), two of them a memcpy of 1 and 4 bytes.  When the
     * whole message fits in the free part of the buffer, none of the three
     * can flush (the buffer is full only at PqSendPointer >= size, and the
     * unbuffered send needs a body at least as large as the buffer), so each
     * copies its bytes straight after the previous ones: the same bytes land
     * at the same places here, stored directly.
     */
    let room: usize = (PqSendBufferSize as usize).wrapping_sub(PqSendPointer);
    if PqSendPointer <= PqSendBufferSize as usize && room >= 5 && len <= room - 5 {
        let p: *mut u8 = PqSendBuffer.add(PqSendPointer).cast::<u8>();

        *p = msgtype as u8;
        core::ptr::write_unaligned(
            p.add(1).cast::<uint32>(),
            pg_hton32(len.wrapping_add(4) as uint32),
        );
        if len > 0 {
            memcpy(p.add(5).cast::<c_void>(), s.cast::<c_void>(), len);
        }
        PqSendPointer += 5 + len;
        PqCommBusy = false;
        return 0;
    }

    /* goto fail: a break out of this block */
    'fail: {
        if internal_putbytes((&raw const msgtype).cast::<c_void>(), 1) != 0 {
            break 'fail;
        }

        n32 = pg_hton32(len.wrapping_add(4) as uint32);
        if internal_putbytes((&raw const n32).cast::<c_void>(), 4) != 0 {
            break 'fail;
        }

        if internal_putbytes(s.cast::<c_void>(), len) != 0 {
            break 'fail;
        }
        PqCommBusy = false;
        return 0;
    }

    /* fail: */
    PqCommBusy = false;
    EOF
}

/* --------------------------------
 *		pq_putmessage_noblock	- like pq_putmessage, but never blocks
 *
 *		If the output buffer is too small to hold the message, the buffer
 *		is enlarged.
 */
unsafe extern "C" fn socket_putmessage_noblock(msgtype: c_char, s: *const c_char, len: usize) {
    let res: c_int; /* PG_USED_FOR_ASSERTS_ONLY */
    let required: c_int;

    /*
     * Ensure we have enough space in the output buffer for the message header
     * as well as the message itself.
     */
    /* computed in size_t, then converted to int, as the C's assignment does */
    required = PqSendPointer
        .wrapping_add(1)
        .wrapping_add(4)
        .wrapping_add(len) as c_int;
    if required > PqSendBufferSize {
        PqSendBuffer = repalloc(PqSendBuffer.cast::<c_void>(), required as Size).cast::<c_char>();
        PqSendBufferSize = required;
    }
    res = pq_putmessage(msgtype, s, len);
    Assert!(res == 0); /* should not fail when the message fits in
     * buffer */
}

/* --------------------------------
 *		pq_putmessage_v2 - send a message in protocol version 2
 *
 *		msgtype is a message type code to place before the message body.
 *
 *		We no longer support protocol version 2, but we have kept this
 *		function so that if a client tries to connect with protocol version 2,
 *		as a courtesy we can still send the "unsupported protocol version"
 *		error to the client in the old format.
 *
 *		Like in pq_putmessage(), we suppress messages generated while
 *		pqcomm.c is busy.
 *
 *		returns 0 if OK, EOF if trouble
 * --------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_putmessage_v2(msgtype: c_char, s: *const c_char, len: usize) -> c_int {
    Assert!(msgtype as c_int != 0);

    if PqCommBusy {
        return 0;
    }
    PqCommBusy = true;
    /* goto fail: a break out of this block */
    'fail: {
        if internal_putbytes((&raw const msgtype).cast::<c_void>(), 1) != 0 {
            break 'fail;
        }

        if internal_putbytes(s.cast::<c_void>(), len) != 0 {
            break 'fail;
        }
        PqCommBusy = false;
        return 0;
    }

    /* fail: */
    PqCommBusy = false;
    EOF
}

/*
 * Support for TCP Keepalive parameters
 */

/*
 * On Windows, we need to set both idle and interval at the same time.
 * We also cannot reset them to the default (setting to zero will
 * actually set them to zero, not default), therefore we fallback to
 * the out-of-the-box default instead.
 */
#[cfg(all(windows, SIO_KEEPALIVE_VALS))]
unsafe fn pq_setkeepaliveswin32(port: *mut Port, mut idle: c_int, mut interval: c_int) -> c_int {
    pg_func!(pq_setkeepaliveswin32);

    let mut ka: tcp_keepalive = core::mem::zeroed(); /* uninitialized in the C */
    let mut retsize: DWORD = 0; /* uninitialized in the C */

    if idle <= 0 {
        idle = 2 * 60 * 60; /* default = 2 hours */
    }
    if interval <= 0 {
        interval = 1; /* default = 1 second */
    }

    ka.onoff = 1;
    ka.keepalivetime = idle.wrapping_mul(1000) as ULONG;
    ka.keepaliveinterval = interval.wrapping_mul(1000) as ULONG;

    if WSAIoctl(
        (*port).sock,
        SIO_KEEPALIVE_VALS,
        (&raw mut ka).cast::<c_void>(),
        size_of::<tcp_keepalive>() as DWORD,
        null_mut(),
        0,
        &raw mut retsize,
        null_mut(),
        None,
    ) != 0
    {
        ereport!(
            LOG,
            errmsg!(
                "%s(%s) failed: error code %d",
                c"WSAIoctl".as_ptr(),
                c"SIO_KEEPALIVE_VALS".as_ptr(),
                WSAGetLastError()
            )
        );
        return STATUS_ERROR;
    }
    if (*port).keepalives_idle != idle {
        (*port).keepalives_idle = idle;
    }
    if (*port).keepalives_interval != interval {
        (*port).keepalives_interval = interval;
    }
    STATUS_OK
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pq_getkeepalivesidle(port: *mut Port) -> c_int {
    pg_func!(pq_getkeepalivesidle);

    /* #if defined(PG_TCP_KEEPALIVE_IDLE) || defined(SIO_KEEPALIVE_VALS) */
    #[cfg(any(
        TCP_KEEPIDLE,
        TCP_KEEPALIVE_THRESHOLD,
        all(TCP_KEEPALIVE, __darwin__),
        SIO_KEEPALIVE_VALS
    ))]
    {
        if port.is_null() || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
            return 0;
        }

        if (*port).keepalives_idle != 0 {
            return (*port).keepalives_idle;
        }

        if (*port).default_keepalives_idle == 0 {
            #[cfg(not(windows))]
            {
                let mut size: socklen_t = size_of::<c_int>() as socklen_t;

                if getsockopt(
                    (*port).sock,
                    IPPROTO_TCP as _,
                    PG_TCP_KEEPALIVE_IDLE,
                    (&raw mut (*port).default_keepalives_idle).cast::<c_void>(),
                    &raw mut size,
                ) < 0
                {
                    ereport!(
                        LOG,
                        errmsg!(
                            "%s(%s) failed: %m",
                            c"getsockopt".as_ptr(),
                            PG_TCP_KEEPALIVE_IDLE_STR.as_ptr()
                        )
                    );
                    (*port).default_keepalives_idle = -1; /* don't know */
                }
            }
            /* WIN32 */
            #[cfg(windows)]
            {
                /* We can't get the defaults on Windows, so return "don't know" */
                (*port).default_keepalives_idle = -1;
            }
        }

        return (*port).default_keepalives_idle;
    }
    /* #else */
    #[cfg(not(any(
        TCP_KEEPIDLE,
        TCP_KEEPALIVE_THRESHOLD,
        all(TCP_KEEPALIVE, __darwin__),
        SIO_KEEPALIVE_VALS
    )))]
    return 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_setkeepalivesidle(mut idle: c_int, port: *mut Port) -> c_int {
    pg_func!(pq_setkeepalivesidle);

    if port.is_null() || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
        return STATUS_OK;
    }

    /* check SIO_KEEPALIVE_VALS here, not just WIN32, as some toolchains lack it */
    /* #if defined(PG_TCP_KEEPALIVE_IDLE) || defined(SIO_KEEPALIVE_VALS) */
    #[cfg(any(
        TCP_KEEPIDLE,
        TCP_KEEPALIVE_THRESHOLD,
        all(TCP_KEEPALIVE, __darwin__),
        SIO_KEEPALIVE_VALS
    ))]
    {
        if idle == (*port).keepalives_idle {
            return STATUS_OK;
        }

        #[cfg(not(windows))]
        {
            if (*port).default_keepalives_idle <= 0 {
                if pq_getkeepalivesidle(port) < 0 {
                    if idle == 0 {
                        return STATUS_OK; /* default is set but unknown */
                    } else {
                        return STATUS_ERROR;
                    }
                }
            }

            if idle == 0 {
                idle = (*port).default_keepalives_idle;
            }

            if setsockopt(
                (*port).sock,
                IPPROTO_TCP as _,
                PG_TCP_KEEPALIVE_IDLE,
                (&raw const idle).cast::<c_void>(),
                size_of::<c_int>() as socklen_t,
            ) < 0
            {
                ereport!(
                    LOG,
                    errmsg!(
                        "%s(%s) failed: %m",
                        c"setsockopt".as_ptr(),
                        PG_TCP_KEEPALIVE_IDLE_STR.as_ptr()
                    )
                );
                return STATUS_ERROR;
            }

            (*port).keepalives_idle = idle;
        }
        /* WIN32 */
        #[cfg(windows)]
        {
            return pq_setkeepaliveswin32(port, idle, (*port).keepalives_interval);
        }
    }
    /* #else */
    #[cfg(not(any(
        TCP_KEEPIDLE,
        TCP_KEEPALIVE_THRESHOLD,
        all(TCP_KEEPALIVE, __darwin__),
        SIO_KEEPALIVE_VALS
    )))]
    {
        if idle != 0 {
            ereport!(
                LOG,
                errmsg!("setting the keepalive idle time is not supported")
            );
            return STATUS_ERROR;
        }
    }

    STATUS_OK
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pq_getkeepalivesinterval(port: *mut Port) -> c_int {
    pg_func!(pq_getkeepalivesinterval);

    /* #if defined(TCP_KEEPINTVL) || defined(SIO_KEEPALIVE_VALS) */
    #[cfg(any(TCP_KEEPINTVL, SIO_KEEPALIVE_VALS))]
    {
        if port.is_null() || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
            return 0;
        }

        if (*port).keepalives_interval != 0 {
            return (*port).keepalives_interval;
        }

        if (*port).default_keepalives_interval == 0 {
            #[cfg(not(windows))]
            {
                let mut size: socklen_t = size_of::<c_int>() as socklen_t;

                if getsockopt(
                    (*port).sock,
                    IPPROTO_TCP as _,
                    TCP_KEEPINTVL,
                    (&raw mut (*port).default_keepalives_interval).cast::<c_void>(),
                    &raw mut size,
                ) < 0
                {
                    ereport!(
                        LOG,
                        errmsg!(
                            "%s(%s) failed: %m",
                            c"getsockopt".as_ptr(),
                            c"TCP_KEEPINTVL".as_ptr()
                        )
                    );
                    (*port).default_keepalives_interval = -1; /* don't know */
                }
            }
            #[cfg(windows)]
            {
                /* We can't get the defaults on Windows, so return "don't know" */
                (*port).default_keepalives_interval = -1;
            } /* WIN32 */
        }

        return (*port).default_keepalives_interval;
    }
    /* #else */
    #[cfg(not(any(TCP_KEEPINTVL, SIO_KEEPALIVE_VALS)))]
    return 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_setkeepalivesinterval(mut interval: c_int, port: *mut Port) -> c_int {
    pg_func!(pq_setkeepalivesinterval);

    if port.is_null() || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
        return STATUS_OK;
    }

    /* #if defined(TCP_KEEPINTVL) || defined(SIO_KEEPALIVE_VALS) */
    #[cfg(any(TCP_KEEPINTVL, SIO_KEEPALIVE_VALS))]
    {
        if interval == (*port).keepalives_interval {
            return STATUS_OK;
        }

        #[cfg(not(windows))]
        {
            if (*port).default_keepalives_interval <= 0 {
                if pq_getkeepalivesinterval(port) < 0 {
                    if interval == 0 {
                        return STATUS_OK; /* default is set but unknown */
                    } else {
                        return STATUS_ERROR;
                    }
                }
            }

            if interval == 0 {
                interval = (*port).default_keepalives_interval;
            }

            if setsockopt(
                (*port).sock,
                IPPROTO_TCP as _,
                TCP_KEEPINTVL,
                (&raw const interval).cast::<c_void>(),
                size_of::<c_int>() as socklen_t,
            ) < 0
            {
                ereport!(
                    LOG,
                    errmsg!(
                        "%s(%s) failed: %m",
                        c"setsockopt".as_ptr(),
                        c"TCP_KEEPINTVL".as_ptr()
                    )
                );
                return STATUS_ERROR;
            }

            (*port).keepalives_interval = interval;
        }
        /* WIN32 */
        #[cfg(windows)]
        {
            return pq_setkeepaliveswin32(port, (*port).keepalives_idle, interval);
        }
    }
    /* #else */
    #[cfg(not(any(TCP_KEEPINTVL, SIO_KEEPALIVE_VALS)))]
    {
        if interval != 0 {
            ereport!(
                LOG,
                errmsg!(
                    "%s(%s) not supported",
                    c"setsockopt".as_ptr(),
                    c"TCP_KEEPINTVL".as_ptr()
                )
            );
            return STATUS_ERROR;
        }
    }

    STATUS_OK
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pq_getkeepalivescount(port: *mut Port) -> c_int {
    pg_func!(pq_getkeepalivescount);

    /* #ifdef TCP_KEEPCNT */
    #[cfg(TCP_KEEPCNT)]
    {
        if port.is_null() || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
            return 0;
        }

        if (*port).keepalives_count != 0 {
            return (*port).keepalives_count;
        }

        if (*port).default_keepalives_count == 0 {
            let mut size: socklen_t = size_of::<c_int>() as socklen_t;

            if getsockopt(
                (*port).sock,
                IPPROTO_TCP as _,
                TCP_KEEPCNT,
                (&raw mut (*port).default_keepalives_count).cast::<c_void>(),
                &raw mut size,
            ) < 0
            {
                ereport!(
                    LOG,
                    errmsg!(
                        "%s(%s) failed: %m",
                        c"getsockopt".as_ptr(),
                        c"TCP_KEEPCNT".as_ptr()
                    )
                );
                (*port).default_keepalives_count = -1; /* don't know */
            }
        }

        return (*port).default_keepalives_count;
    }
    /* #else */
    #[cfg(not(TCP_KEEPCNT))]
    return 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_setkeepalivescount(mut count: c_int, port: *mut Port) -> c_int {
    pg_func!(pq_setkeepalivescount);

    if port.is_null() || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
        return STATUS_OK;
    }

    /* #ifdef TCP_KEEPCNT */
    #[cfg(TCP_KEEPCNT)]
    {
        if count == (*port).keepalives_count {
            return STATUS_OK;
        }

        if (*port).default_keepalives_count <= 0 {
            if pq_getkeepalivescount(port) < 0 {
                if count == 0 {
                    return STATUS_OK; /* default is set but unknown */
                } else {
                    return STATUS_ERROR;
                }
            }
        }

        if count == 0 {
            count = (*port).default_keepalives_count;
        }

        if setsockopt(
            (*port).sock,
            IPPROTO_TCP as _,
            TCP_KEEPCNT,
            (&raw const count).cast::<c_void>(),
            size_of::<c_int>() as socklen_t,
        ) < 0
        {
            ereport!(
                LOG,
                errmsg!(
                    "%s(%s) failed: %m",
                    c"setsockopt".as_ptr(),
                    c"TCP_KEEPCNT".as_ptr()
                )
            );
            return STATUS_ERROR;
        }

        (*port).keepalives_count = count;
    }
    /* #else */
    #[cfg(not(TCP_KEEPCNT))]
    {
        if count != 0 {
            ereport!(
                LOG,
                errmsg!(
                    "%s(%s) not supported",
                    c"setsockopt".as_ptr(),
                    c"TCP_KEEPCNT".as_ptr()
                )
            );
            return STATUS_ERROR;
        }
    }

    STATUS_OK
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pq_gettcpusertimeout(port: *mut Port) -> c_int {
    pg_func!(pq_gettcpusertimeout);

    /* #ifdef TCP_USER_TIMEOUT */
    #[cfg(TCP_USER_TIMEOUT)]
    {
        if port.is_null() || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
            return 0;
        }

        if (*port).tcp_user_timeout != 0 {
            return (*port).tcp_user_timeout;
        }

        if (*port).default_tcp_user_timeout == 0 {
            let mut size: socklen_t = size_of::<c_int>() as socklen_t;

            if getsockopt(
                (*port).sock,
                IPPROTO_TCP as _,
                TCP_USER_TIMEOUT,
                (&raw mut (*port).default_tcp_user_timeout).cast::<c_void>(),
                &raw mut size,
            ) < 0
            {
                ereport!(
                    LOG,
                    errmsg!(
                        "%s(%s) failed: %m",
                        c"getsockopt".as_ptr(),
                        c"TCP_USER_TIMEOUT".as_ptr()
                    )
                );
                (*port).default_tcp_user_timeout = -1; /* don't know */
            }
        }

        return (*port).default_tcp_user_timeout;
    }
    /* #else */
    #[cfg(not(TCP_USER_TIMEOUT))]
    return 0;
}

#[unsafe(no_mangle)]
/* timeout is assigned only under TCP_USER_TIMEOUT */
#[cfg_attr(not(TCP_USER_TIMEOUT), allow(unused_mut))]
pub unsafe extern "C" fn pq_settcpusertimeout(mut timeout: c_int, port: *mut Port) -> c_int {
    pg_func!(pq_settcpusertimeout);

    if port.is_null() || (*port).laddr.addr.ss_family as c_int == AF_UNIX {
        return STATUS_OK;
    }

    /* #ifdef TCP_USER_TIMEOUT */
    #[cfg(TCP_USER_TIMEOUT)]
    {
        if timeout == (*port).tcp_user_timeout {
            return STATUS_OK;
        }

        if (*port).default_tcp_user_timeout <= 0 {
            if pq_gettcpusertimeout(port) < 0 {
                if timeout == 0 {
                    return STATUS_OK; /* default is set but unknown */
                } else {
                    return STATUS_ERROR;
                }
            }
        }

        if timeout == 0 {
            timeout = (*port).default_tcp_user_timeout;
        }

        if setsockopt(
            (*port).sock,
            IPPROTO_TCP as _,
            TCP_USER_TIMEOUT,
            (&raw const timeout).cast::<c_void>(),
            size_of::<c_int>() as socklen_t,
        ) < 0
        {
            ereport!(
                LOG,
                errmsg!(
                    "%s(%s) failed: %m",
                    c"setsockopt".as_ptr(),
                    c"TCP_USER_TIMEOUT".as_ptr()
                )
            );
            return STATUS_ERROR;
        }

        (*port).tcp_user_timeout = timeout;
    }
    /* #else */
    #[cfg(not(TCP_USER_TIMEOUT))]
    {
        if timeout != 0 {
            ereport!(
                LOG,
                errmsg!(
                    "%s(%s) not supported",
                    c"setsockopt".as_ptr(),
                    c"TCP_USER_TIMEOUT".as_ptr()
                )
            );
            return STATUS_ERROR;
        }
    }

    STATUS_OK
}

/*
 * GUC assign_hook for tcp_keepalives_idle
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_tcp_keepalives_idle(newval: c_int, extra: *mut c_void) {
    /*
     * The kernel API provides no way to test a value without setting it; and
     * once we set it we might fail to unset it.  So there seems little point
     * in fully implementing the check-then-assign GUC API for these
     * variables.  Instead we just do the assignment on demand.
     * pq_setkeepalivesidle reports any problems via ereport(LOG).
     *
     * This approach means that the GUC value might have little to do with the
     * actual kernel value, so we use a show_hook that retrieves the kernel
     * value rather than trusting GUC's copy.
     */
    let _ = pq_setkeepalivesidle(newval, MyProcPort);
}

/*
 * GUC show_hook for tcp_keepalives_idle
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_tcp_keepalives_idle() -> *const c_char {
    /* See comments in assign_tcp_keepalives_idle */
    static mut nbuf: [c_char; 16] = [0; 16];

    snprintf!(
        (&raw mut nbuf).cast::<c_char>(),
        size_of::<[c_char; 16]>(),
        "%d",
        pq_getkeepalivesidle(MyProcPort)
    );
    (&raw const nbuf).cast::<c_char>()
}

/*
 * GUC assign_hook for tcp_keepalives_interval
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_tcp_keepalives_interval(newval: c_int, extra: *mut c_void) {
    /* See comments in assign_tcp_keepalives_idle */
    let _ = pq_setkeepalivesinterval(newval, MyProcPort);
}

/*
 * GUC show_hook for tcp_keepalives_interval
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_tcp_keepalives_interval() -> *const c_char {
    /* See comments in assign_tcp_keepalives_idle */
    static mut nbuf: [c_char; 16] = [0; 16];

    snprintf!(
        (&raw mut nbuf).cast::<c_char>(),
        size_of::<[c_char; 16]>(),
        "%d",
        pq_getkeepalivesinterval(MyProcPort)
    );
    (&raw const nbuf).cast::<c_char>()
}

/*
 * GUC assign_hook for tcp_keepalives_count
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_tcp_keepalives_count(newval: c_int, extra: *mut c_void) {
    /* See comments in assign_tcp_keepalives_idle */
    let _ = pq_setkeepalivescount(newval, MyProcPort);
}

/*
 * GUC show_hook for tcp_keepalives_count
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_tcp_keepalives_count() -> *const c_char {
    /* See comments in assign_tcp_keepalives_idle */
    static mut nbuf: [c_char; 16] = [0; 16];

    snprintf!(
        (&raw mut nbuf).cast::<c_char>(),
        size_of::<[c_char; 16]>(),
        "%d",
        pq_getkeepalivescount(MyProcPort)
    );
    (&raw const nbuf).cast::<c_char>()
}

/*
 * GUC assign_hook for tcp_user_timeout
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn assign_tcp_user_timeout(newval: c_int, extra: *mut c_void) {
    /* See comments in assign_tcp_keepalives_idle */
    let _ = pq_settcpusertimeout(newval, MyProcPort);
}

/*
 * GUC show_hook for tcp_user_timeout
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_tcp_user_timeout() -> *const c_char {
    /* See comments in assign_tcp_keepalives_idle */
    static mut nbuf: [c_char; 16] = [0; 16];

    snprintf!(
        (&raw mut nbuf).cast::<c_char>(),
        size_of::<[c_char; 16]>(),
        "%d",
        pq_gettcpusertimeout(MyProcPort)
    );
    (&raw const nbuf).cast::<c_char>()
}

/*
 * Check if the client is still connected.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pq_check_connection() -> bool {
    /* uninitialized in the C; WaitEventSetWait() fills in what it returns */
    let mut events = MaybeUninit::<[WaitEvent; FeBeWaitSetNEvents as usize]>::uninit();
    let mut rc: c_int;

    /*
     * It's OK to modify the socket event filter without restoring, because
     * all FeBeWaitSet socket wait sites do the same.
     */
    ModifyWaitEvent(
        FeBeWaitSet,
        FeBeWaitSetSocketPos,
        WL_SOCKET_CLOSED as uint32,
        null_mut(),
    );

    /* retry: a backward goto, a labelled loop */
    'retry: loop {
        rc = WaitEventSetWait(
            FeBeWaitSet,
            0,
            events.as_mut_ptr().cast::<WaitEvent>(),
            /* lengthof(events), a size_t converted to int */
            (size_of::<[WaitEvent; FeBeWaitSetNEvents as usize]>() / size_of::<WaitEvent>())
                as c_int,
            0,
        );
        let mut i: c_int = 0;
        while i < rc {
            /* events[i], i < rc <= lengthof(events) */
            let ev: *const WaitEvent = events.as_ptr().cast::<WaitEvent>().offset(i as isize);

            if (*ev).events & WL_SOCKET_CLOSED as uint32 != 0 {
                return false;
            }
            if (*ev).events & WL_LATCH_SET as uint32 != 0 {
                /*
                 * A latch event might be preventing other events from being
                 * reported.  Reset it and poll again.  No need to restore it
                 * because no code should expect latches to survive across
                 * CHECK_FOR_INTERRUPTS().
                 */
                ResetLatch(MyLatch);
                continue 'retry;
            }
            i += 1;
        }
        break;
    }

    true
}
