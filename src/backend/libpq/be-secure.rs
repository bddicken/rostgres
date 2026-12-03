/*-------------------------------------------------------------------------
 *
 * be-secure.rs
 *	  functions related to setting up a secure connection to the frontend.
 *	  Secure connections are expected to provide confidentiality,
 *	  message integrity and endpoint authentication.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/libpq/be-secure.rs
 *
 * Ported from be-secure.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::libc::{errno, memcpy};
use pg_sys::*;

pg_check_decl!(secure_initialize(_));
pg_check_decl!(secure_destroy());
pg_check_decl!(secure_loaded_verify_locations());
pg_check_decl!(secure_open_server(_));
pg_check_decl!(secure_close(_));
pg_check_decl!(secure_read(_, _, _));
pg_check_decl!(secure_raw_read(_, _, _));
pg_check_decl!(secure_write(_, _, _));
pg_check_decl!(secure_raw_write(_, _, _));

/*
 * The variables without an initializer are tentative definitions in the C
 * (common symbols), so zero-initialized.
 */
#[unsafe(no_mangle)]
pub static mut ssl_library: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut ssl_cert_file: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut ssl_key_file: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut ssl_ca_file: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut ssl_crl_file: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut ssl_crl_dir: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut ssl_dh_params_file: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut ssl_passphrase_command: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut ssl_passphrase_command_supports_reload: bool = false;

#[cfg(USE_SSL)]
#[unsafe(no_mangle)]
pub static mut ssl_loaded_verify_locations: bool = false;

/* GUC variable controlling SSL cipher list */
#[unsafe(no_mangle)]
pub static mut SSLCipherSuites: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut SSLCipherList: *mut c_char = null_mut();

/* GUC variable for default ECDH curve. */
#[unsafe(no_mangle)]
pub static mut SSLECDHCurve: *mut c_char = null_mut();

/* GUC variable: if false, prefer client ciphers */
#[unsafe(no_mangle)]
pub static mut SSLPreferServerCiphers: bool = false;

/* enum ssl_protocol_versions constants converted to int */
#[unsafe(no_mangle)]
pub static mut ssl_min_protocol_version: c_int = PG_TLS1_2_VERSION as c_int;
#[unsafe(no_mangle)]
pub static mut ssl_max_protocol_version: c_int = PG_TLS_ANY as c_int;

/* GUC variable: if false, discards hostname extensions in handshake */
#[unsafe(no_mangle)]
pub static mut ssl_sni: bool = false;

/* ------------------------------------------------------------ */
/*			 Procedures common to all secure sessions			*/
/* ------------------------------------------------------------ */

/*
 *	Initialize global context.
 *
 * If isServerStart is true, report any errors as FATAL (so we don't return).
 * Otherwise, log errors at LOG level and return -1 to indicate trouble,
 * preserving the old SSL state if any.  Returns 0 if OK.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_initialize(isServerStart: bool) -> c_int {
    #[cfg(USE_SSL)]
    {
        be_tls_init(isServerStart)
    }
    #[cfg(not(USE_SSL))]
    {
        let _ = isServerStart;
        0
    }
}

/*
 *	Destroy global context, if any.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_destroy() {
    #[cfg(USE_SSL)]
    be_tls_destroy();
}

/*
 * Indicate if we have loaded the root CA store to verify certificates
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_loaded_verify_locations() -> bool {
    #[cfg(USE_SSL)]
    {
        ssl_loaded_verify_locations
    }
    #[cfg(not(USE_SSL))]
    {
        false
    }
}

/*
 *	Attempt to negotiate secure session.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_open_server(port: *mut Port) -> c_int {
    #[cfg(USE_SSL)]
    {
        pg_func!(secure_open_server);
        #[allow(unused_assignments)]
        let mut r: c_int = 0;
        let len: isize;

        /* push unencrypted buffered data back through SSL setup */
        len = pq_buffer_remaining_data();
        if len > 0 {
            /* ssize_t converted to Size; len is positive */
            let buf: *mut c_char = palloc(len as Size) as *mut c_char;

            pq_startmsgread();
            if pq_getbytes(buf as *mut c_void, len as usize) == EOF {
                return STATUS_ERROR; /* shouldn't be possible */
            }
            pq_endmsgread();
            (*port).raw_buf = buf;
            (*port).raw_buf_remaining = len;
            (*port).raw_buf_consumed = 0;
        }
        Assert!(pq_buffer_remaining_data() == 0);

        INJECTION_POINT(c"backend-ssl-startup".as_ptr(), null_mut());

        r = be_tls_open_server(port);

        if (*port).raw_buf_remaining > 0 {
            /*
             * This shouldn't be possible -- it would mean the client sent
             * encrypted data before we established a session key...
             */
            elog!(
                LOG,
                "buffered unencrypted data remains after negotiating SSL connection"
            );
            return STATUS_ERROR;
        }
        if !(*port).raw_buf.is_null() {
            pfree((*port).raw_buf as *mut c_void);
            (*port).raw_buf = null_mut();
        }

        ereport!(
            DEBUG2,
            errmsg_internal!(
                "SSL connection from DN:\"%s\" CN:\"%s\"",
                if !(*port).peer_dn.is_null() {
                    (*port).peer_dn.cast_const()
                } else {
                    c"(anonymous)".as_ptr()
                },
                if !(*port).peer_cn.is_null() {
                    (*port).peer_cn.cast_const()
                } else {
                    c"(anonymous)".as_ptr()
                }
            )
        );
        r
    }
    #[cfg(not(USE_SSL))]
    {
        let _ = port;
        0
    }
}

/*
 *	Close secure session.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_close(port: *mut Port) {
    #[cfg(USE_SSL)]
    if (*port).ssl_in_use {
        be_tls_close(port);
    }
    #[cfg(not(USE_SSL))]
    let _ = port;
}

/*
 *	Read data from a secure connection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_read(port: *mut Port, ptr: *mut c_void, len: usize) -> isize {
    pg_func!(secure_read);
    let mut n: isize;
    let mut waitfor: c_int;

    /* Deal with any already-pending interrupt condition. */
    ProcessClientReadInterrupt(false);

    /* retry: */
    loop {
        #[cfg(USE_SSL)]
        {
            waitfor = 0;
        }
        /* the C's chain of "if ... else" under #ifdefs; without SSL and
         * GSS nothing leaves the block early */
        #[allow(unused_labels)]
        'chain: {
            #[cfg(USE_SSL)]
            if (*port).ssl_in_use {
                n = be_tls_read(port, ptr, len, &raw mut waitfor);
                break 'chain;
            }
            #[cfg(ENABLE_GSS)]
            if !(*port).gss.is_null() && (*(*port).gss).enc {
                n = be_gssapi_read(port, ptr, len);
                waitfor = WL_SOCKET_READABLE;
                break 'chain;
            }
            {
                n = secure_raw_read(port, ptr, len);
                waitfor = WL_SOCKET_READABLE;
            }
        }

        /* In blocking mode, wait until the socket is ready */
        if n < 0 && !(*port).noblock && (*errno() == EWOULDBLOCK || *errno() == EAGAIN) {
            let mut event: MaybeUninit<WaitEvent> = MaybeUninit::uninit();

            Assert!(waitfor != 0);

            /* int converted to uint32 */
            ModifyWaitEvent(
                FeBeWaitSet,
                FeBeWaitSetSocketPos,
                waitfor as uint32,
                null_mut(),
            );

            WaitEventSetWait(
                FeBeWaitSet,
                -1, /* no timeout */
                event.as_mut_ptr(),
                1,
                WAIT_EVENT_CLIENT_READ as uint32,
            );

            /*
             * If the postmaster has died, it's not safe to continue running,
             * because it is the postmaster's job to kill us if some other backend
             * exits uncleanly.  Moreover, we won't run very well in this state;
             * helper processes like walwriter and the bgwriter will exit, so
             * performance may be poor.  Finally, if we don't exit, pg_ctl will be
             * unable to restart the postmaster without manual intervention, so no
             * new connections can be accepted.  Exiting clears the deck for a
             * postmaster restart.
             *
             * (Note that we only make this check when we would otherwise sleep on
             * our latch.  We might still continue running for a while if the
             * postmaster is killed in mid-query, or even through multiple queries
             * if we never have to wait for read.  We don't want to burn too many
             * cycles checking for this very rare condition, and this should cause
             * us to exit quickly in most cases.)
             */
            if (*event.as_ptr()).events & WL_POSTMASTER_DEATH as uint32 != 0 {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_ADMIN_SHUTDOWN),
                    errmsg!("terminating connection due to unexpected postmaster exit")
                );
            }

            /* Handle interrupt. */
            if (*event.as_ptr()).events & WL_LATCH_SET as uint32 != 0 {
                ResetLatch(MyLatch);
                ProcessClientReadInterrupt(true);

                /*
                 * We'll retry the read. Most likely it will return immediately
                 * because there's still no data available, and we'll wait for the
                 * socket to become ready again.
                 */
            }
            continue; /* goto retry */
        }
        break;
    }

    /*
     * Process interrupts that happened during a successful (or non-blocking,
     * or hard-failed) read.
     */
    ProcessClientReadInterrupt(false);

    n
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_raw_read(
    port: *mut Port,
    ptr: *mut c_void,
    mut len: usize,
) -> isize {
    let n: isize;

    /* Read from the "unread" buffered data first. c.f. libpq-be.h */
    if (*port).raw_buf_remaining > 0 {
        /* consume up to len bytes from the raw_buf */
        /* (size_t against ssize_t: compared and assigned as size_t) */
        if len > (*port).raw_buf_remaining as usize {
            len = (*port).raw_buf_remaining as usize;
        }
        Assert!(!(*port).raw_buf.is_null());
        memcpy(
            ptr,
            (*port).raw_buf.offset((*port).raw_buf_consumed) as *const c_void,
            len,
        );
        /* ssize_t += size_t is computed in size_t and converted back */
        (*port).raw_buf_consumed = ((*port).raw_buf_consumed as usize).wrapping_add(len) as isize;
        (*port).raw_buf_remaining = ((*port).raw_buf_remaining as usize).wrapping_sub(len) as isize;
        /* size_t converted to ssize_t */
        return len as isize;
    }

    /*
     * Try to read from the socket without blocking. If it succeeds we're
     * done, otherwise we'll wait for the socket using the latch mechanism.
     */
    #[cfg(windows)]
    {
        pgwin32_noblock = true;
    }
    n = recv((*port).sock, ptr, len, 0);
    #[cfg(windows)]
    {
        pgwin32_noblock = false;
    }

    n
}

/*
 *	Write data to a secure connection.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_write(port: *mut Port, ptr: *const c_void, len: usize) -> isize {
    pg_func!(secure_write);
    let mut n: isize;
    let mut waitfor: c_int;

    /* Deal with any already-pending interrupt condition. */
    ProcessClientWriteInterrupt(false);

    /* retry: */
    loop {
        waitfor = 0;
        /* the C's chain of "if ... else" under #ifdefs; without SSL and
         * GSS nothing leaves the block early */
        #[allow(unused_labels)]
        'chain: {
            #[cfg(USE_SSL)]
            if (*port).ssl_in_use {
                n = be_tls_write(port, ptr, len, &raw mut waitfor);
                break 'chain;
            }
            #[cfg(ENABLE_GSS)]
            if !(*port).gss.is_null() && (*(*port).gss).enc {
                n = be_gssapi_write(port, ptr, len);
                waitfor = WL_SOCKET_WRITEABLE;
                break 'chain;
            }
            {
                n = secure_raw_write(port, ptr, len);
                waitfor = WL_SOCKET_WRITEABLE;
            }
        }

        if n < 0 && !(*port).noblock && (*errno() == EWOULDBLOCK || *errno() == EAGAIN) {
            let mut event: MaybeUninit<WaitEvent> = MaybeUninit::uninit();

            Assert!(waitfor != 0);

            /* int converted to uint32 */
            ModifyWaitEvent(
                FeBeWaitSet,
                FeBeWaitSetSocketPos,
                waitfor as uint32,
                null_mut(),
            );

            WaitEventSetWait(
                FeBeWaitSet,
                -1, /* no timeout */
                event.as_mut_ptr(),
                1,
                WAIT_EVENT_CLIENT_WRITE as uint32,
            );

            /* See comments in secure_read. */
            if (*event.as_ptr()).events & WL_POSTMASTER_DEATH as uint32 != 0 {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_ADMIN_SHUTDOWN),
                    errmsg!("terminating connection due to unexpected postmaster exit")
                );
            }

            /* Handle interrupt. */
            if (*event.as_ptr()).events & WL_LATCH_SET as uint32 != 0 {
                ResetLatch(MyLatch);
                ProcessClientWriteInterrupt(true);

                /*
                 * We'll retry the write. Most likely it will return immediately
                 * because there's still no buffer space available, and we'll wait
                 * for the socket to become ready again.
                 */
            }
            continue; /* goto retry */
        }
        break;
    }

    /*
     * Process interrupts that happened during a successful (or non-blocking,
     * or hard-failed) write.
     */
    ProcessClientWriteInterrupt(false);

    n
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_raw_write(
    port: *mut Port,
    ptr: *const c_void,
    len: usize,
) -> isize {
    let n: isize;

    #[cfg(windows)]
    {
        pgwin32_noblock = true;
    }
    n = send((*port).sock, ptr, len, 0);
    #[cfg(windows)]
    {
        pgwin32_noblock = false;
    }

    n
}
