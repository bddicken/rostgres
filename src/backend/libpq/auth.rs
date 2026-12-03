/*-------------------------------------------------------------------------
 *
 * auth.rs
 *	  Routines to handle network authentication
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/libpq/auth.rs
 *
 * Ported from auth.c.
 *
 * Port notes.
 *
 * The C's forward declarations of its static functions have no
 * counterpart.  Each #ifdef of the C is a cfg of the same name
 * (src/pg_sys/build.rs: USE_PAM, USE_BSD_AUTH, USE_LDAP,
 * HAVE_LDAP_INITIALIZE and ENABLE_GSS from pg_config.h; USE_SSL and
 * ENABLE_SSPI from the headers derived from it; _PAM_LEGACY_NONCONST,
 * LDAP_OPT_DIAGNOSTIC_MESSAGE, LDAP_NO_ATTRS and LDAPS_PORT from the PAM and
 * LDAP headers, see src/pg_sys/system_headers.h); WIN32 is `windows`, as in
 * the other ports.  The PAM, LDAP, GSSAPI and BSD-auth names come from the
 * bindings of the libraries' own headers.  The Windows API names of the
 * SSPI code and of the WIN32 branches have no bindings: that code is
 * carried over for review and has never been compiled.
 *
 * OpenPAM (macOS) defines the PAM_ constants as enumerators of anonymous
 * enums and Linux-PAM as int macros, so each is converted to int where the
 * C compares or passes it, which is the conversion the C applies.
 *
 * Three static functions are called through C function pointers and are
 * `extern "C"`: md5_password_warning_enabled (a ConnectionWarningFilter),
 * pam_passwd_conv_proc (the conversation function of pam_passw_conv) and
 * dummy_ldap_password_mutator (the initial value of ldap_password_hook).
 * Nothing compares their addresses.
 *
 * `goto ident_inet_done` (ident_inet) and `goto fail`
 * (pam_passwd_conv_proc) jump forward to the end of the function; each is a
 * labelled block left with `break`, after which the code at the label
 * follows.
 *
 *-------------------------------------------------------------------------
 */

#[cfg(any(USE_LDAP, USE_PAM))]
use core::ffi::CStr;
#[cfg(any(ENABLE_GSS, ENABLE_SSPI))]
use core::ffi::c_uint;
#[cfg(any(USE_LDAP, ENABLE_SSPI))]
use core::ffi::c_ulong;
use core::ffi::{c_char, c_int, c_long, c_void};
#[cfg(any(USE_PAM, ENABLE_GSS, ENABLE_SSPI))]
use core::mem::size_of;
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::{null, null_mut};

#[cfg(ENABLE_GSS)]
use pg_sys::libc::memcpy;
#[cfg(all(USE_LDAP, not(windows), HAVE_LDAP_INITIALIZE))]
use pg_sys::libc::strcspn;
#[cfg(USE_LDAP)]
use pg_sys::libc::strncmp;
#[cfg(ENABLE_GSS)]
use pg_sys::libc::{
    GSS_C_NO_BUFFER, GSS_C_NO_CHANNEL_BINDINGS, GSS_C_NO_CONTEXT, GSS_C_NO_CREDENTIAL,
};
use pg_sys::libc::{NI_MAXHOST, NI_NUMERICHOST, errno, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(set_authn_id(_, _));
pg_check_decl!(ClientAuthentication(_));
pg_check_decl!(sendAuthRequest(_, _, _, _));

/*----------------------------------------------------------------
 * Ident authentication
 *----------------------------------------------------------------
 */
/* Max size of username ident server can return (per RFC 1413) */
const IDENT_USERNAME_MAX: c_int = 512;

/* Standard TCP port number for Ident service.  Assigned by IANA */
const IDENT_PORT: c_int = 113;

/*----------------------------------------------------------------
 * PAM authentication
 *----------------------------------------------------------------
 */
#[cfg(USE_PAM)]
const PGSQL_PAM_SERVICE: &CStr = c"postgresql"; /* Service name passed to PAM */

/*
 * Work around original Solaris' lack of "const" in the conv_proc signature
 *
 * #ifdef _PAM_LEGACY_NONCONST
 * #define PG_PAM_CONST
 * #else
 * #define PG_PAM_CONST const
 * #endif
 *
 * PG_PAM_CONST qualifies only the struct pam_message that msg points to:
 * this is the type of msg's elements.
 */
#[cfg(all(USE_PAM, _PAM_LEGACY_NONCONST))]
type PG_PAM_CONST_pam_message_ptr = *mut pam_message;
#[cfg(all(USE_PAM, not(_PAM_LEGACY_NONCONST)))]
type PG_PAM_CONST_pam_message_ptr = *const pam_message;

#[cfg(USE_PAM)]
static mut pam_passw_conv: pam_conv = pam_conv {
    conv: Some(pam_passwd_conv_proc),
    appdata_ptr: null_mut(),
};

/* Workaround for Solaris 2.6 brokenness */
#[cfg(USE_PAM)]
static mut pam_passwd: *const c_char = null();
/* Workaround for passing "Port *port" into pam_passwd_conv_proc */
#[cfg(USE_PAM)]
static mut pam_port_cludge: *mut Port = null_mut();
/* For detecting no-password-given */
#[cfg(USE_PAM)]
static mut pam_no_password: bool = false;

/*----------------------------------------------------------------
 * LDAP authentication
 *----------------------------------------------------------------
 */

/* LDAP_OPT_DIAGNOSTIC_MESSAGE is the newer spelling */
/* #ifndef LDAP_OPT_DIAGNOSTIC_MESSAGE */
#[cfg(all(USE_LDAP, not(LDAP_OPT_DIAGNOSTIC_MESSAGE)))]
const LDAP_OPT_DIAGNOSTIC_MESSAGE: c_int = LDAP_OPT_ERROR_STRING;

/* Default LDAP password mutator hook, can be overridden by a shared library */
#[cfg(USE_LDAP)]
#[unsafe(no_mangle)]
pub static mut ldap_password_hook: auth_password_hook_typ = Some(dummy_ldap_password_mutator);

/*----------------------------------------------------------------
 * Kerberos and GSSAPI GUCs
 *----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub static mut pg_krb_server_keyfile: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut pg_krb_caseins_users: bool = false;
#[unsafe(no_mangle)]
pub static mut pg_gss_accept_delegation: bool = false;

/*----------------------------------------------------------------
 * SSPI Authentication
 *----------------------------------------------------------------
 */
/*
 * typedef SECURITY_STATUS
 *			(WINAPI * QUERY_SECURITY_CONTEXT_TOKEN_FN) (PCtxtHandle, void **);
 *
 * Nothing in the file uses the type.
 */
#[cfg(ENABLE_SSPI)]
#[allow(dead_code)]
type QUERY_SECURITY_CONTEXT_TOKEN_FN =
    Option<unsafe extern "system" fn(PCtxtHandle, *mut *mut c_void) -> SECURITY_STATUS>;

/*----------------------------------------------------------------
 * Global authentication functions
 *----------------------------------------------------------------
 */

/*
 * This hook allows plugins to get control following client authentication,
 * but before the user has been informed about the results.  It could be used
 * to record login events, insert a delay after failed authentication, etc.
 */
#[unsafe(no_mangle)]
pub static mut ClientAuthentication_hook: ClientAuthentication_hook_type = None;

/*
 * Tell the user the authentication failed, but not (much about) why.
 *
 * There is a tradeoff here between security concerns and making life
 * unnecessarily difficult for legitimate users.  We would not, for example,
 * want to report the password we were expecting to receive...
 * But it seems useful to report the username and authorization method
 * in use, and these are items that must be presumed known to an attacker
 * anyway.
 * Note that many sorts of failure report additional information in the
 * postmaster log, which we hope is only readable by good guys.  In
 * particular, if logdetail isn't NULL, we send that string to the log
 * when the elevel allows.
 */
unsafe fn auth_failed(port: *mut Port, elevel: c_int, status: c_int, mut logdetail: *const c_char) {
    pg_func!(auth_failed);
    let errstr: *const c_char;
    let cdetail: *mut c_char;
    let mut errcode_return: c_int = ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION;

    Assert!(elevel >= FATAL); /* we must exit here */

    /*
     * If we failed due to EOF from client, just quit; there's no point in
     * trying to send a message to the client, and not much point in logging
     * the failure in the postmaster log.  (Logging the failure might be
     * desirable, were it not for the fact that libpq closes the connection
     * unceremoniously if challenged for a password when it hasn't got one to
     * send.  We'll get a useless log entry for every psql connection under
     * password auth, even if it's perfectly successful, if we log STATUS_EOF
     * events.)
     */
    if status == STATUS_EOF {
        proc_exit(0);
    }

    match (*(*port).hba).auth_method {
        uaReject | uaImplicitReject => {
            errstr = c"authentication failed for user \"%s\": host rejected".as_ptr(); /* gettext_noop */
        }
        uaTrust => {
            errstr = c"\"trust\" authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaIdent => {
            errstr = c"Ident authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaPeer => {
            errstr = c"Peer authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaPassword | uaMD5 | uaSCRAM => {
            errstr = c"password authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
            /* We use it to indicate if a .pgpass password failed. */
            errcode_return = ERRCODE_INVALID_PASSWORD;
        }
        uaGSS => {
            errstr = c"GSSAPI authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaSSPI => {
            errstr = c"SSPI authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaPAM => {
            errstr = c"PAM authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaBSD => {
            errstr = c"BSD authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaLDAP => {
            errstr = c"LDAP authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaCert => {
            errstr = c"certificate authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        uaOAuth => {
            errstr = c"OAuth bearer authentication failed for user \"%s\"".as_ptr(); /* gettext_noop */
        }
        _ => {
            errstr =
                c"authentication failed for user \"%s\": invalid authentication method".as_ptr(); /* gettext_noop */
        }
    }

    cdetail = psprintf!(
        _("Connection matched file \"%s\" line %d: \"%s\""),
        (*(*port).hba).sourcefile,
        (*(*port).hba).linenumber,
        (*(*port).hba).rawline
    );
    if !logdetail.is_null() {
        logdetail = psprintf!("%s\n%s", logdetail, cdetail);
    } else {
        logdetail = cdetail;
    }

    /*
     * The format is the variable errstr, so errmsg() is called directly:
     * errmsg! takes only a literal.  Every format the switch above can choose
     * has exactly one %s, for port->user_name.
     */
    ereport!(
        elevel,
        errcode(errcode_return),
        errmsg(errstr, (*port).user_name),
        if !logdetail.is_null() {
            errdetail_log!("%s", logdetail)
        } else {
            0
        }
    );

    /* doesn't return */
    pg_unreachable();
}

/*
 * Sets the authenticated identity for the current user.  The provided string
 * will be stored into MyClientConnectionInfo, alongside the current HBA
 * method in use.  The ID will be logged if log_connections has the
 * 'authentication' option specified.
 *
 * Auth methods should call this routine exactly once, as soon as the user is
 * successfully authenticated, even if they have reasons to know that
 * authorization will fail later.
 *
 * The provided string will be copied into TopMemoryContext, to match the
 * lifetime of MyClientConnectionInfo, so it is safe to pass a string that is
 * managed by an external library.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_authn_id(port: *mut Port, id: *const c_char) {
    pg_func!(set_authn_id);
    Assert!(!id.is_null());

    if !MyClientConnectionInfo.authn_id.is_null() {
        /*
         * An existing authn_id should never be overwritten; that means two
         * authentication providers are fighting (or one is fighting itself).
         * Don't leak any authn details to the client, but don't let the
         * connection continue, either.
         */
        ereport!(
            FATAL,
            errmsg!("authentication identifier set more than once"),
            errdetail_log!(
                "previous identifier: \"%s\"; new identifier: \"%s\"",
                MyClientConnectionInfo.authn_id,
                id
            )
        );
    }

    MyClientConnectionInfo.authn_id = MemoryContextStrdup(TopMemoryContext, id);
    MyClientConnectionInfo.auth_method = (*(*port).hba).auth_method;

    if (log_connections & LOG_CONNECTION_AUTHENTICATION as uint32) != 0 {
        ereport!(
            LOG,
            errmsg!(
                "connection authenticated: identity=\"%s\" method=%s (%s:%d)",
                MyClientConnectionInfo.authn_id,
                hba_authname(MyClientConnectionInfo.auth_method),
                (*(*port).hba).sourcefile,
                (*(*port).hba).linenumber
            )
        );
    }
}

/*
 * #define HOSTNAME_LOOKUP_DETAIL(port) \
 *		(port->remote_hostname ? \
 *		 (port->remote_hostname_resolv == +1 ? \
 *		  errdetail_log("Client IP address resolved to \"%s\", forward lookup matches.", \
 *						port->remote_hostname) : \
 *		  port->remote_hostname_resolv == 0 ? \
 *		  errdetail_log("Client IP address resolved to \"%s\", forward lookup not checked.", \
 *						port->remote_hostname) : \
 *		  port->remote_hostname_resolv == -1 ? \
 *		  errdetail_log("Client IP address resolved to \"%s\", forward lookup does not match.", \
 *						port->remote_hostname) : \
 *		  port->remote_hostname_resolv == -2 ? \
 *		  errdetail_log("Could not translate client host name \"%s\" to IP address: %s.", \
 *						port->remote_hostname, \
 *						gai_strerror(port->remote_hostname_errcode)) : \
 *		  0) \
 *		 : (port->remote_hostname_resolv == -2 ? \
 *			errdetail_log("Could not resolve client IP address to a host name: %s.", \
 *						  gai_strerror(port->remote_hostname_errcode)) : \
 *			0))
 *
 * A macro of ClientAuthentication(), used as an argument of ereport(); its
 * value is that of the errdetail_log() call it makes, or 0.
 */
unsafe fn HOSTNAME_LOOKUP_DETAIL(port: *mut Port) -> c_int {
    if !(*port).remote_hostname.is_null() {
        if (*port).remote_hostname_resolv == 1 {
            errdetail_log!(
                "Client IP address resolved to \"%s\", forward lookup matches.",
                (*port).remote_hostname
            )
        } else if (*port).remote_hostname_resolv == 0 {
            errdetail_log!(
                "Client IP address resolved to \"%s\", forward lookup not checked.",
                (*port).remote_hostname
            )
        } else if (*port).remote_hostname_resolv == -1 {
            errdetail_log!(
                "Client IP address resolved to \"%s\", forward lookup does not match.",
                (*port).remote_hostname
            )
        } else if (*port).remote_hostname_resolv == -2 {
            errdetail_log!(
                "Could not translate client host name \"%s\" to IP address: %s.",
                (*port).remote_hostname,
                gai_strerror((*port).remote_hostname_errcode)
            )
        } else {
            0
        }
    } else if (*port).remote_hostname_resolv == -2 {
        errdetail_log!(
            "Could not resolve client IP address to a host name: %s.",
            gai_strerror((*port).remote_hostname_errcode)
        )
    } else {
        0
    }
}

/*
 * The encryption_state expression of the two reject cases of
 * ClientAuthentication(), written out in each as the C has it:
 *
 *	encryption_state =
 * #ifdef ENABLE_GSS
 *		(port->gss && port->gss->enc) ? _("GSS encryption") :
 * #endif
 * #ifdef USE_SSL
 *		port->ssl_in_use ? _("SSL encryption") :
 * #endif
 *		_("no encryption");
 *
 * Each arm that is compiled in leaves the labelled block with its value,
 * in the C's order.
 */

/*
 * Client authentication starts here.  If there is an error, this
 * function does not return and the backend process is terminated.
 */
/*
 * The labels of the encryption_state blocks are unused in a build with
 * neither ENABLE_GSS nor USE_SSL.
 */
#[allow(unused_labels)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ClientAuthentication(port: *mut Port) {
    pg_func!(ClientAuthentication);
    let mut status: c_int = STATUS_ERROR;
    let mut logdetail: *const c_char = null();

    /*
     * "Abandoned" is a SASL-specific state similar to STATUS_EOF, in that we
     * don't want to generate any server logs. But it's caused by an in-band
     * client action that requires a server response, not an out-of-band
     * connection closure, so we can't just proc_exit() like we do with
     * STATUS_EOF.
     */
    let mut abandoned: bool = false;

    /*
     * Get the authentication method to use for this frontend/database
     * combination.  Note: we do not parse the file at this point; this has
     * already been done elsewhere.  hba.c dropped an error message into the
     * server logfile if parsing the hba config file failed.
     */
    hba_getauthmethod(port);

    CHECK_FOR_INTERRUPTS();

    /*
     * This is the first point where we have access to the hba record for the
     * current connection, so perform any verifications based on the hba
     * options field that should be done *before* the authentication here.
     */
    if (*(*port).hba).clientcert != clientCertOff {
        /* If we haven't loaded a root certificate store, fail */
        if !secure_loaded_verify_locations() {
            ereport!(
                FATAL,
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "client certificates can only be checked if a root certificate store is available"
                )
            );
        }

        /*
         * If we loaded a root certificate store, and if a certificate is
         * present on the client, then it has been verified against our root
         * certificate store, and the connection would have been aborted
         * already if it didn't verify ok.
         */
        if !(*port).peer_cert_valid {
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                errmsg!("connection requires a valid client certificate")
            );
        }
    }

    /*
     * Now proceed to do the actual authentication check
     */
    match (*(*port).hba).auth_method {
        uaReject => {
            /*
             * An explicit "reject" entry in pg_hba.conf.  This report exposes
             * the fact that there's an explicit reject entry, which is
             * perhaps not so desirable from a security standpoint; but the
             * message for an implicit reject could confuse the DBA a lot when
             * the true situation is a match to an explicit reject.  And we
             * don't want to change the message for an implicit reject.  As
             * noted below, the additional information shown here doesn't
             * expose anything not known to an attacker.
             */
            {
                let mut hostinfo: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
                let encryption_state: *const c_char;

                pg_getnameinfo_all(
                    &raw const (*port).raddr.addr,
                    (*port).raddr.salen as c_int,
                    hostinfo.as_mut_ptr(),
                    size_of_val(&hostinfo) as c_int,
                    null_mut(),
                    0,
                    NI_NUMERICHOST,
                );

                encryption_state = 'encryption_state: {
                    #[cfg(ENABLE_GSS)]
                    if !(*port).gss.is_null() && (*(*port).gss).enc {
                        break 'encryption_state gettext(c"GSS encryption".as_ptr());
                    }
                    #[cfg(USE_SSL)]
                    if (*port).ssl_in_use {
                        break 'encryption_state gettext(c"SSL encryption".as_ptr());
                    }
                    gettext(c"no encryption".as_ptr())
                };

                if am_walsender && !am_db_walsender {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                        /* translator: last %s describes encryption state */
                        errmsg!(
                            "pg_hba.conf rejects replication connection for host \"%s\", user \"%s\", %s",
                            hostinfo.as_ptr(),
                            (*port).user_name,
                            encryption_state
                        )
                    );
                } else {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                        /* translator: last %s describes encryption state */
                        errmsg!(
                            "pg_hba.conf rejects connection for host \"%s\", user \"%s\", database \"%s\", %s",
                            hostinfo.as_ptr(),
                            (*port).user_name,
                            (*port).database_name,
                            encryption_state
                        )
                    );
                }
                /* break; (unreachable after the FATAL) */
            }
        }

        uaImplicitReject => {
            /*
             * No matching entry, so tell the user we fell through.
             *
             * NOTE: the extra info reported here is not a security breach,
             * because all that info is known at the frontend and must be
             * assumed known to bad guys.  We're merely helping out the less
             * clueful good guys.
             */
            {
                let mut hostinfo: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
                let encryption_state: *const c_char;

                pg_getnameinfo_all(
                    &raw const (*port).raddr.addr,
                    (*port).raddr.salen as c_int,
                    hostinfo.as_mut_ptr(),
                    size_of_val(&hostinfo) as c_int,
                    null_mut(),
                    0,
                    NI_NUMERICHOST,
                );

                encryption_state = 'encryption_state: {
                    #[cfg(ENABLE_GSS)]
                    if !(*port).gss.is_null() && (*(*port).gss).enc {
                        break 'encryption_state gettext(c"GSS encryption".as_ptr());
                    }
                    #[cfg(USE_SSL)]
                    if (*port).ssl_in_use {
                        break 'encryption_state gettext(c"SSL encryption".as_ptr());
                    }
                    gettext(c"no encryption".as_ptr())
                };

                /* HOSTNAME_LOOKUP_DETAIL(port): see the function above */

                if am_walsender && !am_db_walsender {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                        /* translator: last %s describes encryption state */
                        errmsg!(
                            "no pg_hba.conf entry for replication connection from host \"%s\", user \"%s\", %s",
                            hostinfo.as_ptr(),
                            (*port).user_name,
                            encryption_state
                        ),
                        HOSTNAME_LOOKUP_DETAIL(port)
                    );
                } else {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                        /* translator: last %s describes encryption state */
                        errmsg!(
                            "no pg_hba.conf entry for host \"%s\", user \"%s\", database \"%s\", %s",
                            hostinfo.as_ptr(),
                            (*port).user_name,
                            (*port).database_name,
                            encryption_state
                        ),
                        HOSTNAME_LOOKUP_DETAIL(port)
                    );
                }
                /* break; (unreachable after the FATAL) */
            }
        }

        uaGSS => {
            #[cfg(ENABLE_GSS)]
            {
                /* We might or might not have the gss workspace already */
                if (*port).gss.is_null() {
                    (*port).gss = MemoryContextAllocZero(TopMemoryContext, size_of::<pg_gssinfo>())
                        as *mut pg_gssinfo;
                }
                (*(*port).gss).auth = true;

                /*
                 * If GSS state was set up while enabling encryption, we can just
                 * check the client's principal.  Otherwise, ask for it.
                 */
                if (*(*port).gss).enc {
                    status = pg_GSS_checkauth(port);
                } else {
                    sendAuthRequest(port, AUTH_REQ_GSS as AuthRequest, null(), 0);
                    status = pg_GSS_recvauth(port);
                }
            }
            #[cfg(not(ENABLE_GSS))]
            Assert!(false);
        }

        uaSSPI => {
            #[cfg(ENABLE_SSPI)]
            {
                if (*port).gss.is_null() {
                    (*port).gss = MemoryContextAllocZero(TopMemoryContext, size_of::<pg_gssinfo>())
                        as *mut pg_gssinfo;
                }
                sendAuthRequest(port, AUTH_REQ_SSPI as AuthRequest, null(), 0);
                status = pg_SSPI_recvauth(port);
            }
            #[cfg(not(ENABLE_SSPI))]
            Assert!(false);
        }

        uaPeer => {
            status = auth_peer(port);
        }

        uaIdent => {
            status = ident_inet(port);
        }

        uaMD5 | uaSCRAM => {
            status = CheckPWChallengeAuth(port, &raw mut logdetail);
        }

        uaPassword => {
            status = CheckPasswordAuth(port, &raw mut logdetail);
        }

        uaPAM => {
            #[cfg(USE_PAM)]
            {
                status = CheckPAMAuth(port, (*port).user_name, c"".as_ptr());
            }
            #[cfg(not(USE_PAM))]
            Assert!(false);
            /* USE_PAM */
        }

        uaBSD => {
            #[cfg(USE_BSD_AUTH)]
            {
                status = CheckBSDAuth(port, (*port).user_name);
            }
            #[cfg(not(USE_BSD_AUTH))]
            Assert!(false);
            /* USE_BSD_AUTH */
        }

        uaLDAP => {
            #[cfg(USE_LDAP)]
            {
                status = CheckLDAPAuth(port);
            }
            #[cfg(not(USE_LDAP))]
            Assert!(false);
        }
        /* uaCert will be treated as if clientcert=verify-full (uaTrust) */
        uaCert | uaTrust => {
            status = STATUS_OK;
        }
        uaOAuth => {
            status = CheckSASLAuth(
                &raw const pg_be_oauth_mech,
                port,
                null_mut(),
                &raw mut logdetail,
                &raw mut abandoned,
            );
        }
        /* the C's switch has no default */
        _ => {}
    }

    if (status == STATUS_OK && (*(*port).hba).clientcert == clientCertFull)
        || (*(*port).hba).auth_method == uaCert
    {
        /*
         * Make sure we only check the certificate if we use the cert method
         * or verify-full option.
         */
        #[cfg(USE_SSL)]
        {
            status = CheckCertAuth(port);
        }
        #[cfg(not(USE_SSL))]
        Assert!(false);
    }

    if (log_connections & LOG_CONNECTION_AUTHENTICATION as uint32) != 0
        && status == STATUS_OK
        && MyClientConnectionInfo.authn_id.is_null()
    {
        /*
         * Normally, if log_connections is set, the call to set_authn_id()
         * will log the connection.  However, if that function is never
         * called, perhaps because the trust method is in use, then we handle
         * the logging here instead.
         */
        ereport!(
            LOG,
            errmsg!(
                "connection authenticated: user=\"%s\" method=%s (%s:%d)",
                (*port).user_name,
                hba_authname((*(*port).hba).auth_method),
                (*(*port).hba).sourcefile,
                (*(*port).hba).linenumber
            )
        );
    }

    if let Some(hook) = ClientAuthentication_hook {
        hook(port, status);
    }

    if status == STATUS_OK {
        sendAuthRequest(port, AUTH_REQ_OK as AuthRequest, null(), 0);
    } else {
        auth_failed(
            port,
            if abandoned { FATAL_CLIENT_ONLY } else { FATAL },
            status,
            logdetail,
        );
    }
}

/*
 * Send an authentication request packet to the frontend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendAuthRequest(
    port: *mut Port,
    areq: AuthRequest,
    extradata: *const c_void,
    extralen: c_int,
) {
    let _ = port; /* unused in the C */
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    CHECK_FOR_INTERRUPTS();

    pq_beginmessage(buf.as_mut_ptr(), PqMsg_AuthenticationRequest as c_char);
    pq_sendint32(buf.as_mut_ptr(), areq as int32 as uint32);
    if extralen > 0 {
        pq_sendbytes(buf.as_mut_ptr(), extradata, extralen);
    }

    pq_endmessage(buf.as_mut_ptr());

    /*
     * Flush message so client will see it, except for AUTH_REQ_OK and
     * AUTH_REQ_SASL_FIN, which need not be sent until we are ready for
     * queries.
     */
    if areq != AUTH_REQ_OK as AuthRequest && areq != AUTH_REQ_SASL_FIN as AuthRequest {
        pq_flush();
    }

    CHECK_FOR_INTERRUPTS();
}

/*
 * Collect password response packet from frontend.
 *
 * Returns NULL if couldn't get password, else palloc'd string.
 */
unsafe fn recv_password_packet(port: *mut Port) -> *mut c_char {
    pg_func!(recv_password_packet);
    let _ = port; /* unused in the C */
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();
    let mtype: c_int;

    pq_startmsgread();

    /* Expect 'p' message type */
    mtype = pq_getbyte();
    if mtype != PqMsg_PasswordMessage as c_int {
        /*
         * If the client just disconnects without offering a password, don't
         * make a log entry.  This is legal per protocol spec and in fact
         * commonly done by psql, so complaining just clutters the log.
         */
        if mtype != EOF {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("expected password response, got message type %d", mtype)
            );
        }
        return null_mut(); /* EOF or bad message type */
    }

    initStringInfo(&raw mut buf);
    if pq_getmessage(&raw mut buf, PG_MAX_AUTH_TOKEN_LENGTH as c_int) != 0
    /* receive password */
    {
        /* EOF - pq_getmessage already logged a suitable message */
        pfree(buf.data as *mut c_void);
        return null_mut();
    }

    /*
     * Apply sanity check: password packet length should agree with length of
     * contained string.  Note it is safe to use strlen here because
     * StringInfo is guaranteed to have an appended '\0'.
     */
    if strlen(buf.data) + 1 != buf.len as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("invalid password packet size")
        );
    }

    /*
     * Don't allow an empty password. Libpq treats an empty password the same
     * as no password at all, and won't even try to authenticate. But other
     * clients might, so allowing it would be confusing.
     *
     * Note that this only catches an empty password sent by the client in
     * plaintext. There's also a check in CREATE/ALTER USER that prevents an
     * empty string from being stored as a user's password in the first place.
     * We rely on that for MD5 and SCRAM authentication, but we still need
     * this check here, to prevent an empty password from being used with
     * authentication methods that check the password against an external
     * system, like PAM and LDAP.
     */
    if buf.len == 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PASSWORD),
            errmsg!("empty password returned by client")
        );
    }

    /* Do not echo password to logs, for security. */
    elog!(DEBUG5, "received password packet");

    /*
     * Return the received string.  Note we do not attempt to do any
     * character-set conversion on it; since we don't yet know the client's
     * encoding, there wouldn't be much point.
     */
    buf.data
}

/*----------------------------------------------------------------
 * Password-based authentication mechanisms
 *----------------------------------------------------------------
 */

/*
 * Plaintext password authentication.
 */
unsafe fn CheckPasswordAuth(port: *mut Port, logdetail: *mut *const c_char) -> c_int {
    let passwd: *mut c_char;
    let result: c_int;
    let shadow_pass: *mut c_char;
    let mut md5_password: bool = false;

    sendAuthRequest(port, AUTH_REQ_PASSWORD as AuthRequest, null(), 0);

    passwd = recv_password_packet(port);
    if passwd.is_null() {
        return STATUS_EOF; /* client wouldn't send password */
    }

    shadow_pass = get_role_password((*port).user_name, logdetail);
    if !shadow_pass.is_null() {
        result = plain_crypt_verify((*port).user_name, shadow_pass, passwd, logdetail);
        md5_password = get_password_type(shadow_pass) == PASSWORD_TYPE_MD5;
    } else {
        result = STATUS_ERROR;
    }

    if !shadow_pass.is_null() {
        pfree(shadow_pass as *mut c_void);
    }
    pfree(passwd as *mut c_void);

    if result == STATUS_OK {
        if md5_password {
            queue_md5_password_warning();
        }
        set_authn_id(port, (*port).user_name);
    }

    result
}

/*
 * MD5 and SCRAM authentication.
 */
unsafe fn CheckPWChallengeAuth(port: *mut Port, logdetail: *mut *const c_char) -> c_int {
    let auth_result: c_int;
    let shadow_pass: *mut c_char;
    let pwtype: PasswordType;

    Assert!((*(*port).hba).auth_method == uaSCRAM || (*(*port).hba).auth_method == uaMD5);

    /* First look up the user's password. */
    shadow_pass = get_role_password((*port).user_name, logdetail);

    /*
     * If the user does not exist, or has no password or it's expired, we
     * still go through the motions of authentication, to avoid revealing to
     * the client that the user didn't exist.  If 'md5' is allowed, we choose
     * whether to use 'md5' or 'scram-sha-256' authentication based on current
     * password_encryption setting.  The idea is that most genuine users
     * probably have a password of that type, and if we pretend that this user
     * had a password of that type, too, it "blends in" best.
     */
    if shadow_pass.is_null() {
        pwtype = Password_encryption as PasswordType;
    } else {
        pwtype = get_password_type(shadow_pass);
    }

    /*
     * If 'md5' authentication is allowed, decide whether to perform 'md5' or
     * 'scram-sha-256' authentication based on the type of password the user
     * has.  If it's an MD5 hash, we must do MD5 authentication, and if it's a
     * SCRAM secret, we must do SCRAM authentication.
     *
     * If MD5 authentication is not allowed, always use SCRAM.  If the user
     * had an MD5 password, CheckSASLAuth() with the SCRAM mechanism will
     * fail.
     */
    if (*(*port).hba).auth_method == uaMD5 && pwtype == PASSWORD_TYPE_MD5 {
        auth_result = CheckMD5Auth(port, shadow_pass, logdetail);
    } else {
        auth_result = CheckSASLAuth(
            &raw const pg_be_scram_mech,
            port,
            shadow_pass,
            logdetail,
            null_mut(), /* can't abandon SCRAM */
        );
    }

    if !shadow_pass.is_null() {
        pfree(shadow_pass as *mut c_void);
    } else {
        /*
         * If get_role_password() returned error, authentication better not
         * have succeeded.
         */
        Assert!(auth_result != STATUS_OK);
    }

    if auth_result == STATUS_OK {
        set_authn_id(port, (*port).user_name);
    }

    auth_result
}

unsafe fn CheckMD5Auth(
    port: *mut Port,
    shadow_pass: *mut c_char,
    logdetail: *mut *const c_char,
) -> c_int {
    pg_func!(CheckMD5Auth);
    let mut md5Salt: [uint8; 4] = [0; 4]; /* Password salt */
    let passwd: *mut c_char;
    let result: c_int;

    /* include the salt to use for computing the response */
    if !pg_strong_random(md5Salt.as_mut_ptr() as *mut c_void, 4) {
        ereport!(LOG, errmsg!("could not generate random MD5 salt"));
        return STATUS_ERROR;
    }

    sendAuthRequest(
        port,
        AUTH_REQ_MD5 as AuthRequest,
        md5Salt.as_ptr() as *const c_void,
        4,
    );

    passwd = recv_password_packet(port);
    if passwd.is_null() {
        return STATUS_EOF; /* client wouldn't send password */
    }

    if !shadow_pass.is_null() {
        result = md5_crypt_verify(
            (*port).user_name,
            shadow_pass,
            passwd,
            md5Salt.as_ptr(),
            4,
            logdetail,
        );
    } else {
        result = STATUS_ERROR;
    }

    pfree(passwd as *mut c_void);

    if result == STATUS_OK {
        queue_md5_password_warning();
    }

    result
}

unsafe extern "C" fn md5_password_warning_enabled() -> bool {
    md5_password_warnings
}

unsafe fn queue_md5_password_warning() {
    let oldcontext: MemoryContext;
    let warning: *mut c_char;
    let detail: *mut c_char;

    oldcontext = MemoryContextSwitchTo(TopMemoryContext);

    warning = pstrdup(gettext(
        c"authenticated with an MD5-encrypted password".as_ptr(),
    ));
    detail = pstrdup(gettext(
        c"MD5 password support is deprecated and will be removed in a future release of PostgreSQL."
            .as_ptr(),
    ));
    StoreConnectionWarning(warning, detail, Some(md5_password_warning_enabled));

    MemoryContextSwitchTo(oldcontext);
}

/*----------------------------------------------------------------
 * GSSAPI authentication system
 *----------------------------------------------------------------
 */
#[cfg(ENABLE_GSS)]
unsafe fn pg_GSS_recvauth(port: *mut Port) -> c_int {
    pg_func!(pg_GSS_recvauth);
    let mut maj_stat: OM_uint32;
    let mut min_stat: OM_uint32 = 0;
    let mut lmin_s: OM_uint32 = 0;
    let mut gflags: OM_uint32 = 0;
    let mut mtype: c_int;
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();
    /* uninitialized in the C */
    let mut gbuf: gss_buffer_desc = core::mem::zeroed();
    let mut delegated_creds: gss_cred_id_t;

    /*
     * Use the configured keytab, if there is one.  As we now require MIT
     * Kerberos, we might consider using the credential store extensions in
     * the future instead of the environment variable.
     */
    if !pg_krb_server_keyfile.is_null() && *pg_krb_server_keyfile != 0 {
        if setenv(c"KRB5_KTNAME".as_ptr(), pg_krb_server_keyfile, 1) != 0 {
            /* The only likely failure cause is OOM, so use that errcode */
            ereport!(
                FATAL,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("could not set environment: %m")
            );
        }
    }

    /*
     * We accept any service principal that's present in our keytab. This
     * increases interoperability between kerberos implementations that see
     * for example case sensitivity differently, while not really opening up
     * any vector of attack.
     */
    (*(*port).gss).cred = GSS_C_NO_CREDENTIAL;

    /*
     * Initialize sequence with an empty context
     */
    (*(*port).gss).ctx = GSS_C_NO_CONTEXT;

    delegated_creds = GSS_C_NO_CREDENTIAL;
    (*(*port).gss).delegated_creds = false;

    /*
     * Loop through GSSAPI message exchange. This exchange can consist of
     * multiple messages sent in both directions. First message is always from
     * the client. All messages from client to server are password packets
     * (type 'p').
     */
    loop {
        pq_startmsgread();

        CHECK_FOR_INTERRUPTS();

        mtype = pq_getbyte();
        if mtype != PqMsg_GSSResponse as c_int {
            /* Only log error if client didn't disconnect. */
            if mtype != EOF {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("expected GSS response, got message type %d", mtype)
                );
            }
            return STATUS_ERROR;
        }

        /* Get the actual GSS token */
        initStringInfo(&raw mut buf);
        if pq_getmessage(&raw mut buf, PG_MAX_AUTH_TOKEN_LENGTH as c_int) != 0 {
            /* EOF - pq_getmessage already logged error */
            pfree(buf.data as *mut c_void);
            return STATUS_ERROR;
        }

        /* Map to GSSAPI style buffer */
        gbuf.length = buf.len as usize;
        gbuf.value = buf.data as *mut c_void;

        elog!(
            DEBUG4,
            "processing received GSS token of length %zu",
            gbuf.length
        );

        maj_stat = gss_accept_sec_context(
            &raw mut min_stat,
            &raw mut (*(*port).gss).ctx,
            (*(*port).gss).cred,
            &raw mut gbuf,
            GSS_C_NO_CHANNEL_BINDINGS,
            &raw mut (*(*port).gss).name,
            null_mut(),
            &raw mut (*(*port).gss).outbuf,
            &raw mut gflags,
            null_mut(),
            if pg_gss_accept_delegation {
                &raw mut delegated_creds
            } else {
                null_mut()
            },
        );

        /* gbuf no longer used */
        pfree(buf.data as *mut c_void);

        elog!(
            DEBUG5,
            "gss_accept_sec_context major: %u, minor: %u, outlen: %zu, outflags: %x",
            maj_stat as c_uint,
            min_stat as c_uint,
            (*(*port).gss).outbuf.length,
            gflags as c_uint
        );

        CHECK_FOR_INTERRUPTS();

        if delegated_creds != GSS_C_NO_CREDENTIAL && (gflags & GSS_C_DELEG_FLAG as OM_uint32) != 0 {
            pg_store_delegated_credential(delegated_creds);
            (*(*port).gss).delegated_creds = true;
        }

        if (*(*port).gss).outbuf.length != 0 {
            /*
             * Negotiation generated data to be sent to the client.
             */
            elog!(
                DEBUG4,
                "sending GSS response token of length %zu",
                (*(*port).gss).outbuf.length
            );

            sendAuthRequest(
                port,
                AUTH_REQ_GSS_CONT as AuthRequest,
                (*(*port).gss).outbuf.value,
                (*(*port).gss).outbuf.length as c_int,
            );

            gss_release_buffer(&raw mut lmin_s, &raw mut (*(*port).gss).outbuf);
        }

        if maj_stat != GSS_S_COMPLETE as OM_uint32 && maj_stat != GSS_S_CONTINUE_NEEDED as OM_uint32
        {
            gss_delete_sec_context(
                &raw mut lmin_s,
                &raw mut (*(*port).gss).ctx,
                GSS_C_NO_BUFFER,
            );
            pg_GSS_error(
                gettext(c"accepting GSS security context failed".as_ptr()),
                maj_stat,
                min_stat,
            );
            return STATUS_ERROR;
        }

        if maj_stat == GSS_S_CONTINUE_NEEDED as OM_uint32 {
            elog!(DEBUG4, "GSS continue needed");
        }

        if maj_stat != GSS_S_CONTINUE_NEEDED as OM_uint32 {
            break;
        }
    }

    if (*(*port).gss).cred != GSS_C_NO_CREDENTIAL {
        /*
         * Release service principal credentials
         */
        gss_release_cred(&raw mut min_stat, &raw mut (*(*port).gss).cred);
    }
    pg_GSS_checkauth(port)
}

/*
 * Check whether the GSSAPI-authenticated user is allowed to connect as the
 * claimed username.
 */
#[cfg(ENABLE_GSS)]
unsafe fn pg_GSS_checkauth(port: *mut Port) -> c_int {
    pg_func!(pg_GSS_checkauth);
    let mut ret: c_int;
    let maj_stat: OM_uint32;
    let mut min_stat: OM_uint32 = 0;
    let mut lmin_s: OM_uint32 = 0;
    /* uninitialized in the C */
    let mut gbuf: gss_buffer_desc = core::mem::zeroed();
    let princ: *mut c_char;

    /*
     * Get the name of the user that authenticated, and compare it to the pg
     * username that was specified for the connection.
     */
    maj_stat = gss_display_name(
        &raw mut min_stat,
        (*(*port).gss).name,
        &raw mut gbuf,
        null_mut(),
    );
    if maj_stat != GSS_S_COMPLETE as OM_uint32 {
        pg_GSS_error(
            gettext(c"retrieving GSS user name failed".as_ptr()),
            maj_stat,
            min_stat,
        );
        return STATUS_ERROR;
    }

    /*
     * gbuf.value might not be null-terminated, so turn it into a regular
     * null-terminated string.
     */
    princ = palloc(gbuf.length.wrapping_add(1)) as *mut c_char;
    memcpy(princ as *mut c_void, gbuf.value, gbuf.length);
    *princ.add(gbuf.length) = 0;
    gss_release_buffer(&raw mut lmin_s, &raw mut gbuf);

    /*
     * Copy the original name of the authenticated principal into our backend
     * memory for display later.
     *
     * This is also our authenticated identity.  Set it now, rather than
     * waiting for the usermap check below, because authentication has already
     * succeeded and we want the log file to reflect that.
     */
    (*(*port).gss).princ = MemoryContextStrdup(TopMemoryContext, princ);
    set_authn_id(port, princ);

    /*
     * Split the username at the realm separator
     */
    if !pg_sys::libc::strchr(princ, b'@' as c_int).is_null() {
        let mut cp: *mut c_char = pg_sys::libc::strchr(princ, b'@' as c_int);

        /*
         * If we are not going to include the realm in the username that is
         * passed to the ident map, destructively modify it here to remove the
         * realm. Then advance past the separator to check the realm.
         */
        if !(*(*port).hba).include_realm {
            *cp = 0;
        }
        cp = cp.add(1);

        if !(*(*port).hba).krb_realm.is_null() && strlen((*(*port).hba).krb_realm) != 0 {
            /*
             * Match the realm part of the name first
             */
            if pg_krb_caseins_users {
                ret = pg_strcasecmp((*(*port).hba).krb_realm, cp);
            } else {
                ret = strcmp((*(*port).hba).krb_realm, cp);
            }

            if ret != 0 {
                /* GSS realm does not match */
                elog!(
                    DEBUG2,
                    "GSSAPI realm (%s) and configured realm (%s) don't match",
                    cp,
                    (*(*port).hba).krb_realm
                );
                pfree(princ as *mut c_void);
                return STATUS_ERROR;
            }
        }
    } else if !(*(*port).hba).krb_realm.is_null() && strlen((*(*port).hba).krb_realm) != 0 {
        elog!(
            DEBUG2,
            "GSSAPI did not return realm but realm matching was requested"
        );
        pfree(princ as *mut c_void);
        return STATUS_ERROR;
    }

    ret = check_usermap(
        (*(*port).hba).usermap,
        (*port).user_name,
        princ,
        pg_krb_caseins_users,
    );

    pfree(princ as *mut c_void);

    ret
}

/*----------------------------------------------------------------
 * SSPI authentication system
 *----------------------------------------------------------------
 */

/*
 * Generate an error for SSPI authentication.  The caller should apply
 * _() to errmsg to make it translatable.
 */
#[cfg(ENABLE_SSPI)]
unsafe fn pg_SSPI_error(severity: c_int, errmsg: *const c_char, r: SECURITY_STATUS) {
    pg_func!(pg_SSPI_error);
    let mut sysmsg: [c_char; 256] = [0; 256];

    if FormatMessage(
        FORMAT_MESSAGE_IGNORE_INSERTS | FORMAT_MESSAGE_FROM_SYSTEM,
        null_mut(),
        r as _,
        0,
        sysmsg.as_mut_ptr(),
        size_of_val(&sysmsg) as _,
        null_mut(),
    ) == 0
    {
        ereport!(
            severity,
            errmsg_internal!("%s", errmsg),
            errdetail_internal!("SSPI error %x", r as c_uint)
        );
    } else {
        ereport!(
            severity,
            errmsg_internal!("%s", errmsg),
            errdetail_internal!("%s (%x)", sysmsg.as_ptr(), r as c_uint)
        );
    }
}

#[cfg(ENABLE_SSPI)]
unsafe fn pg_SSPI_recvauth(port: *mut Port) -> c_int {
    pg_func!(pg_SSPI_recvauth);
    let mut mtype: c_int;
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();
    let mut r: SECURITY_STATUS;
    let mut sspicred = MaybeUninit::<CredHandle>::uninit();
    let mut sspictx: *mut CtxtHandle = null_mut();
    let mut newctx = MaybeUninit::<CtxtHandle>::uninit();
    let mut expiry = MaybeUninit::<TimeStamp>::uninit();
    let mut contextattr: ULONG = 0;
    /* uninitialized in the C */
    let mut inbuf: SecBufferDesc = core::mem::zeroed();
    /* uninitialized in the C */
    let mut outbuf: SecBufferDesc = core::mem::zeroed();
    /* uninitialized in the C */
    let mut OutBuffers: [SecBuffer; 1] = core::mem::zeroed();
    /* uninitialized in the C */
    let mut InBuffers: [SecBuffer; 1] = core::mem::zeroed();
    let mut token: HANDLE = null_mut();
    let tokenuser: *mut TOKEN_USER;
    let mut retlen: DWORD = 0;
    let mut accountname: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut domainname: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut accountnamesize: DWORD = size_of_val(&accountname) as DWORD;
    let mut domainnamesize: DWORD = size_of_val(&domainname) as DWORD;
    let mut accountnameuse = MaybeUninit::<SID_NAME_USE>::uninit();
    let authn_id: *mut c_char;

    /*
     * Acquire a handle to the server credentials.
     */
    r = AcquireCredentialsHandle(
        null_mut(),
        c"negotiate".as_ptr() as *mut c_char,
        SECPKG_CRED_INBOUND,
        null_mut(),
        null_mut(),
        None,
        null_mut(),
        sspicred.as_mut_ptr(),
        expiry.as_mut_ptr(),
    );
    if r != SEC_E_OK {
        pg_SSPI_error(
            ERROR,
            gettext(c"could not acquire SSPI credentials".as_ptr()),
            r,
        );
    }

    /*
     * Loop through SSPI message exchange. This exchange can consist of
     * multiple messages sent in both directions. First message is always from
     * the client. All messages from client to server are password packets
     * (type 'p').
     */
    loop {
        pq_startmsgread();
        mtype = pq_getbyte();
        if mtype != PqMsg_GSSResponse as c_int {
            if !sspictx.is_null() {
                DeleteSecurityContext(sspictx);
                free(sspictx as *mut c_void);
            }
            FreeCredentialsHandle(sspicred.as_mut_ptr());

            /* Only log error if client didn't disconnect. */
            if mtype != EOF {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("expected SSPI response, got message type %d", mtype)
                );
            }
            return STATUS_ERROR;
        }

        /* Get the actual SSPI token */
        initStringInfo(&raw mut buf);
        if pq_getmessage(&raw mut buf, PG_MAX_AUTH_TOKEN_LENGTH as c_int) != 0 {
            /* EOF - pq_getmessage already logged error */
            pfree(buf.data as *mut c_void);
            if !sspictx.is_null() {
                DeleteSecurityContext(sspictx);
                free(sspictx as *mut c_void);
            }
            FreeCredentialsHandle(sspicred.as_mut_ptr());
            return STATUS_ERROR;
        }

        /* Map to SSPI style buffer */
        inbuf.ulVersion = SECBUFFER_VERSION;
        inbuf.cBuffers = 1;
        inbuf.pBuffers = InBuffers.as_mut_ptr();
        InBuffers[0].pvBuffer = buf.data as *mut c_void;
        InBuffers[0].cbBuffer = buf.len as _;
        InBuffers[0].BufferType = SECBUFFER_TOKEN;

        /* Prepare output buffer */
        OutBuffers[0].pvBuffer = null_mut();
        OutBuffers[0].BufferType = SECBUFFER_TOKEN;
        OutBuffers[0].cbBuffer = 0;
        outbuf.cBuffers = 1;
        outbuf.pBuffers = OutBuffers.as_mut_ptr();
        outbuf.ulVersion = SECBUFFER_VERSION;

        elog!(
            DEBUG4,
            "processing received SSPI token of length %u",
            buf.len as c_uint
        );

        r = AcceptSecurityContext(
            sspicred.as_mut_ptr(),
            sspictx,
            &raw mut inbuf,
            ASC_REQ_ALLOCATE_MEMORY,
            SECURITY_NETWORK_DREP,
            newctx.as_mut_ptr(),
            &raw mut outbuf,
            &raw mut contextattr,
            null_mut(),
        );

        /* input buffer no longer used */
        pfree(buf.data as *mut c_void);

        if outbuf.cBuffers > 0 && (*outbuf.pBuffers).cbBuffer > 0 {
            /*
             * Negotiation generated data to be sent to the client.
             */
            elog!(
                DEBUG4,
                "sending SSPI response token of length %u",
                (*outbuf.pBuffers).cbBuffer as c_uint
            );

            (*(*port).gss).outbuf.length = (*outbuf.pBuffers).cbBuffer as _;
            (*(*port).gss).outbuf.value = (*outbuf.pBuffers).pvBuffer;

            sendAuthRequest(
                port,
                AUTH_REQ_GSS_CONT as AuthRequest,
                (*(*port).gss).outbuf.value,
                (*(*port).gss).outbuf.length as c_int,
            );

            FreeContextBuffer((*outbuf.pBuffers).pvBuffer);
        }

        if r != SEC_E_OK && r != SEC_I_CONTINUE_NEEDED {
            if !sspictx.is_null() {
                DeleteSecurityContext(sspictx);
                free(sspictx as *mut c_void);
            }
            FreeCredentialsHandle(sspicred.as_mut_ptr());
            pg_SSPI_error(
                ERROR,
                gettext(c"could not accept SSPI security context".as_ptr()),
                r,
            );
        }

        /*
         * Overwrite the current context with the one we just received. If
         * sspictx is NULL it was the first loop and we need to allocate a
         * buffer for it. On subsequent runs, we can just overwrite the buffer
         * contents since the size does not change.
         */
        if sspictx.is_null() {
            sspictx = pg_sys::libc::malloc(size_of::<CtxtHandle>()) as *mut CtxtHandle;
            if sspictx.is_null() {
                ereport!(ERROR, errmsg!("out of memory"));
            }
        }

        pg_sys::libc::memcpy(
            sspictx as *mut c_void,
            newctx.as_ptr() as *const c_void,
            size_of::<CtxtHandle>(),
        );

        if r == SEC_I_CONTINUE_NEEDED {
            elog!(DEBUG4, "SSPI continue needed");
        }

        if r != SEC_I_CONTINUE_NEEDED {
            break;
        }
    }

    /*
     * Release service principal credentials
     */
    FreeCredentialsHandle(sspicred.as_mut_ptr());

    /*
     * SEC_E_OK indicates that authentication is now complete.
     *
     * Get the name of the user that authenticated, and compare it to the pg
     * username that was specified for the connection.
     */

    r = QuerySecurityContextToken(sspictx, &raw mut token);
    if r != SEC_E_OK {
        pg_SSPI_error(
            ERROR,
            gettext(c"could not get token from SSPI security context".as_ptr()),
            r,
        );
    }

    /*
     * No longer need the security context, everything from here on uses the
     * token instead.
     */
    DeleteSecurityContext(sspictx);
    free(sspictx as *mut c_void);

    if GetTokenInformation(token, TokenUser, null_mut(), 0, &raw mut retlen) == 0
        && GetLastError() != 122
    {
        ereport!(
            ERROR,
            errmsg_internal!(
                "could not get token information buffer size: error code %lu",
                GetLastError() as c_ulong
            )
        );
    }

    tokenuser = pg_sys::libc::malloc(retlen as usize) as *mut TOKEN_USER;
    if tokenuser.is_null() {
        ereport!(ERROR, errmsg!("out of memory"));
    }

    if GetTokenInformation(
        token,
        TokenUser,
        tokenuser as *mut c_void,
        retlen,
        &raw mut retlen,
    ) == 0
    {
        ereport!(
            ERROR,
            errmsg_internal!(
                "could not get token information: error code %lu",
                GetLastError() as c_ulong
            )
        );
    }

    CloseHandle(token);

    if LookupAccountSid(
        null_mut(),
        (*tokenuser).User.Sid,
        accountname.as_mut_ptr(),
        &raw mut accountnamesize,
        domainname.as_mut_ptr(),
        &raw mut domainnamesize,
        accountnameuse.as_mut_ptr(),
    ) == 0
    {
        ereport!(
            ERROR,
            errmsg_internal!(
                "could not look up account SID: error code %lu",
                GetLastError() as c_ulong
            )
        );
    }

    free(tokenuser as *mut c_void);

    if !(*(*port).hba).compat_realm {
        let status: c_int = pg_SSPI_make_upn(
            accountname.as_mut_ptr(),
            size_of_val(&accountname),
            domainname.as_mut_ptr(),
            size_of_val(&domainname),
            (*(*port).hba).upn_username,
        );

        if status != STATUS_OK {
            /* Error already reported from pg_SSPI_make_upn */
            return status;
        }
    }

    /*
     * We have all of the information necessary to construct the authenticated
     * identity.  Set it now, rather than waiting for check_usermap below,
     * because authentication has already succeeded and we want the log file
     * to reflect that.
     */
    if (*(*port).hba).compat_realm {
        /* SAM-compatible format. */
        authn_id = psprintf!("%s\\%s", domainname.as_ptr(), accountname.as_ptr());
    } else {
        /* Kerberos principal format. */
        authn_id = psprintf!("%s@%s", accountname.as_ptr(), domainname.as_ptr());
    }

    set_authn_id(port, authn_id);
    pfree(authn_id as *mut c_void);

    /*
     * Compare realm/domain if requested. In SSPI, always compare case
     * insensitive.
     */
    if !(*(*port).hba).krb_realm.is_null() && strlen((*(*port).hba).krb_realm) != 0 {
        if pg_strcasecmp((*(*port).hba).krb_realm, domainname.as_ptr()) != 0 {
            elog!(
                DEBUG2,
                "SSPI domain (%s) and configured domain (%s) don't match",
                domainname.as_ptr(),
                (*(*port).hba).krb_realm
            );

            return STATUS_ERROR;
        }
    }

    /*
     * We have the username (without domain/realm) in accountname, compare to
     * the supplied value. In SSPI, always compare case insensitive.
     *
     * If set to include realm, append it in <username>@<realm> format.
     */
    if (*(*port).hba).include_realm {
        let namebuf: *mut c_char;
        let retval: c_int;

        namebuf = psprintf!("%s@%s", accountname.as_ptr(), domainname.as_ptr());
        retval = check_usermap((*(*port).hba).usermap, (*port).user_name, namebuf, true);
        pfree(namebuf as *mut c_void);
        retval
    } else {
        check_usermap(
            (*(*port).hba).usermap,
            (*port).user_name,
            accountname.as_ptr(),
            true,
        )
    }
}

/*
 * Replaces the domainname with the Kerberos realm name,
 * and optionally the accountname with the Kerberos user name.
 */
#[cfg(ENABLE_SSPI)]
unsafe fn pg_SSPI_make_upn(
    accountname: *mut c_char,
    accountnamesize: usize,
    domainname: *mut c_char,
    domainnamesize: usize,
    update_accountname: bool,
) -> c_int {
    pg_func!(pg_SSPI_make_upn);
    let samname: *mut c_char;
    let upname: *mut c_char;
    let mut p: *mut c_char = null_mut();
    let mut upnamesize: ULONG = 0;
    let upnamerealmsize: usize;
    let mut res: BOOLEAN;

    /*
     * Build SAM name (DOMAIN\user), then translate to UPN
     * (user@kerberos.realm). The realm name is returned in lower case, but
     * that is fine because in SSPI auth, string comparisons are always
     * case-insensitive.
     */

    samname = psprintf!("%s\\%s", domainname, accountname);
    res = TranslateName(
        samname,
        NameSamCompatible,
        NameUserPrincipal,
        null_mut(),
        &raw mut upnamesize,
    );

    if (res == 0 && GetLastError() != ERROR_INSUFFICIENT_BUFFER) || upnamesize == 0 {
        pfree(samname as *mut c_void);
        ereport!(
            LOG,
            errcode(ERRCODE_INVALID_ROLE_SPECIFICATION),
            errmsg!("could not translate name")
        );
        return STATUS_ERROR;
    }

    /* upnamesize includes the terminating NUL. */
    upname = palloc(upnamesize as usize) as *mut c_char;

    res = TranslateName(
        samname,
        NameSamCompatible,
        NameUserPrincipal,
        upname,
        &raw mut upnamesize,
    );

    pfree(samname as *mut c_void);
    if res != 0 {
        p = pg_sys::libc::strchr(upname, b'@' as c_int);
    }

    if res == 0 || p.is_null() {
        pfree(upname as *mut c_void);
        ereport!(
            LOG,
            errcode(ERRCODE_INVALID_ROLE_SPECIFICATION),
            errmsg!("could not translate name")
        );
        return STATUS_ERROR;
    }

    /* Length of realm name after the '@', including the NUL. */
    upnamerealmsize =
        (upnamesize as usize).wrapping_sub((p.offset_from(upname) as usize).wrapping_add(1));

    /* Replace domainname with realm name. */
    if upnamerealmsize > domainnamesize {
        pfree(upname as *mut c_void);
        ereport!(
            LOG,
            errcode(ERRCODE_INVALID_ROLE_SPECIFICATION),
            errmsg!("realm name too long")
        );
        return STATUS_ERROR;
    }

    /* Length is now safe. */
    pg_sys::libc::strcpy(domainname, p.add(1));

    /* Replace account name as well (in case UPN != SAM)? */
    if update_accountname {
        if (p.offset_from(upname) as usize).wrapping_add(1) > accountnamesize {
            pfree(upname as *mut c_void);
            ereport!(
                LOG,
                errcode(ERRCODE_INVALID_ROLE_SPECIFICATION),
                errmsg!("translated account name too long")
            );
            return STATUS_ERROR;
        }

        *p = 0;
        pg_sys::libc::strcpy(accountname, upname);
    }

    pfree(upname as *mut c_void);
    STATUS_OK
}

/*----------------------------------------------------------------
 * Ident authentication system
 *----------------------------------------------------------------
 */

/*
 * Per RFC 1413, space and tab are whitespace in ident messages.
 */
unsafe fn is_ident_whitespace(c: c_char) -> bool {
    c == b' ' as c_char || c == b'\t' as c_char
}

/*
 *	Parse the string "*ident_response" as a response from a query to an Ident
 *	server.  If it's a normal response indicating a user name, return true
 *	and store the user name at *ident_user. If it's anything else,
 *	return false.
 */
/* The C's if/else chain is kept: its first two branches both return false. */
#[allow(clippy::if_same_then_else)]
unsafe fn interpret_ident_response(ident_response: *const c_char, ident_user: *mut c_char) -> bool {
    let mut cursor: *const c_char = ident_response; /* Cursor into *ident_response */

    /*
     * Ident's response, in the telnet tradition, should end in crlf (\r\n).
     */
    if strlen(ident_response) < 2 {
        false
    } else if *ident_response.add(strlen(ident_response) - 2) != b'\r' as c_char {
        false
    } else {
        while *cursor != b':' as c_char && *cursor != b'\r' as c_char {
            cursor = cursor.add(1); /* skip port field */
        }

        if *cursor != b':' as c_char {
            false
        } else {
            /* We're positioned to colon before response type field */
            let mut response_type: [c_char; 80] = [0; 80];
            let mut i: c_int; /* Index into *response_type */

            cursor = cursor.add(1); /* Go over colon */
            while is_ident_whitespace(*cursor) {
                cursor = cursor.add(1); /* skip blanks */
            }
            i = 0;
            while *cursor != b':' as c_char
                && *cursor != b'\r' as c_char
                && !is_ident_whitespace(*cursor)
                && i < (size_of_val(&response_type) - 1) as c_int
            {
                /* response_type[i++] = *cursor++; */
                *response_type.as_mut_ptr().add(i as usize) = *cursor;
                i += 1;
                cursor = cursor.add(1);
            }
            *response_type.as_mut_ptr().add(i as usize) = 0;
            while is_ident_whitespace(*cursor) {
                cursor = cursor.add(1); /* skip blanks */
            }
            if strcmp(response_type.as_ptr(), c"USERID".as_ptr()) != 0 {
                false
            } else {
                /*
                 * It's a USERID response.  Good.  "cursor" should be pointing
                 * to the colon that precedes the operating system type.
                 */
                if *cursor != b':' as c_char {
                    false
                } else {
                    cursor = cursor.add(1); /* Go over colon */
                    /* Skip over operating system field. */
                    while *cursor != b':' as c_char && *cursor != b'\r' as c_char {
                        cursor = cursor.add(1);
                    }
                    if *cursor != b':' as c_char {
                        false
                    } else {
                        cursor = cursor.add(1); /* Go over colon */
                        while is_ident_whitespace(*cursor) {
                            cursor = cursor.add(1); /* skip blanks */
                        }
                        /* Rest of line is user name.  Copy it over. */
                        i = 0;
                        while *cursor != b'\r' as c_char && i < IDENT_USERNAME_MAX {
                            /* ident_user[i++] = *cursor++; */
                            *ident_user.add(i as usize) = *cursor;
                            i += 1;
                            cursor = cursor.add(1);
                        }
                        *ident_user.add(i as usize) = 0;
                        true
                    }
                }
            }
        }
    }
}

/*
 *	Talk to the ident server on "remote_addr" and find out who
 *	owns the tcp connection to "local_addr"
 *	If the username is successfully retrieved, check the usermap.
 *
 *	XXX: Using WaitLatchOrSocket() and doing a CHECK_FOR_INTERRUPTS() if the
 *	latch was set would improve the responsiveness to timeouts/cancellations.
 */
unsafe fn ident_inet(port: *mut Port) -> c_int {
    pg_func!(ident_inet);
    let remote_addr: SockAddr = (*port).raddr;
    let local_addr: SockAddr = (*port).laddr;
    let mut ident_user: [c_char; (IDENT_USERNAME_MAX + 1) as usize] =
        [0; (IDENT_USERNAME_MAX + 1) as usize];
    let mut sock_fd: pgsocket = PGINVALID_SOCKET; /* for talking to Ident server */
    let mut rc: c_int; /* Return code from a locally called function */
    let ident_return: bool;
    let mut remote_addr_s: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
    let mut remote_port: [c_char; NI_MAXSERV as usize] = [0; NI_MAXSERV as usize];
    let mut local_addr_s: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
    let mut local_port: [c_char; NI_MAXSERV as usize] = [0; NI_MAXSERV as usize];
    let mut ident_port: [c_char; NI_MAXSERV as usize] = [0; NI_MAXSERV as usize];
    let mut ident_query: [c_char; 80] = [0; 80];
    let mut ident_response: [c_char; (80 + IDENT_USERNAME_MAX) as usize] =
        [0; (80 + IDENT_USERNAME_MAX) as usize];
    let mut ident_serv: *mut addrinfo = null_mut();
    let mut la: *mut addrinfo = null_mut();
    /* uninitialized in the C */
    let mut hints: addrinfo = core::mem::zeroed();

    /*
     * Might look a little weird to first convert it to text and then back to
     * sockaddr, but it's protocol independent.
     */
    pg_getnameinfo_all(
        &raw const remote_addr.addr,
        remote_addr.salen as c_int,
        remote_addr_s.as_mut_ptr(),
        size_of_val(&remote_addr_s) as c_int,
        remote_port.as_mut_ptr(),
        size_of_val(&remote_port) as c_int,
        NI_NUMERICHOST | NI_NUMERICSERV,
    );
    pg_getnameinfo_all(
        &raw const local_addr.addr,
        local_addr.salen as c_int,
        local_addr_s.as_mut_ptr(),
        size_of_val(&local_addr_s) as c_int,
        local_port.as_mut_ptr(),
        size_of_val(&local_port) as c_int,
        NI_NUMERICHOST | NI_NUMERICSERV,
    );

    'ident_inet_done: {
        snprintf!(
            ident_port.as_mut_ptr(),
            size_of_val(&ident_port),
            "%d",
            IDENT_PORT
        );
        hints.ai_flags = AI_NUMERICHOST;
        hints.ai_family = remote_addr.addr.ss_family as c_int;
        /* an int macro on macOS, an enumerator in glibc: see pqcomm.rs */
        hints.ai_socktype = SOCK_STREAM as _;
        hints.ai_protocol = 0;
        hints.ai_addrlen = 0;
        hints.ai_canonname = null_mut();
        hints.ai_addr = null_mut();
        hints.ai_next = null_mut();
        rc = pg_getaddrinfo_all(
            remote_addr_s.as_ptr(),
            ident_port.as_ptr(),
            &raw const hints,
            &raw mut ident_serv,
        );
        if rc != 0 || ident_serv.is_null() {
            /* we don't expect this to happen */
            ident_return = false;
            break 'ident_inet_done;
        }

        hints.ai_flags = AI_NUMERICHOST;
        hints.ai_family = local_addr.addr.ss_family as c_int;
        /* an int macro on macOS, an enumerator in glibc: see pqcomm.rs */
        hints.ai_socktype = SOCK_STREAM as _;
        hints.ai_protocol = 0;
        hints.ai_addrlen = 0;
        hints.ai_canonname = null_mut();
        hints.ai_addr = null_mut();
        hints.ai_next = null_mut();
        rc = pg_getaddrinfo_all(local_addr_s.as_ptr(), null(), &raw const hints, &raw mut la);
        if rc != 0 || la.is_null() {
            /* we don't expect this to happen */
            ident_return = false;
            break 'ident_inet_done;
        }

        sock_fd = socket(
            (*ident_serv).ai_family,
            (*ident_serv).ai_socktype,
            (*ident_serv).ai_protocol,
        );
        if sock_fd == PGINVALID_SOCKET {
            ereport!(
                LOG,
                errcode_for_socket_access(),
                errmsg!("could not create socket for Ident connection: %m")
            );
            ident_return = false;
            break 'ident_inet_done;
        }

        /*
         * Bind to the address which the client originally contacted, otherwise
         * the ident server won't be able to match up the right connection. This
         * is necessary if the PostgreSQL server is running on an IP alias.
         */
        rc = bind(sock_fd, (*la).ai_addr, (*la).ai_addrlen);
        if rc != 0 {
            ereport!(
                LOG,
                errcode_for_socket_access(),
                errmsg!(
                    "could not bind to local address \"%s\": %m",
                    local_addr_s.as_ptr()
                )
            );
            ident_return = false;
            break 'ident_inet_done;
        }

        rc = connect(sock_fd, (*ident_serv).ai_addr, (*ident_serv).ai_addrlen);
        if rc != 0 {
            ereport!(
                LOG,
                errcode_for_socket_access(),
                errmsg!(
                    "could not connect to Ident server at address \"%s\", port %s: %m",
                    remote_addr_s.as_ptr(),
                    ident_port.as_ptr()
                )
            );
            ident_return = false;
            break 'ident_inet_done;
        }

        /* The query we send to the Ident server */
        snprintf!(
            ident_query.as_mut_ptr(),
            size_of_val(&ident_query),
            "%s,%s\r\n",
            remote_port.as_ptr(),
            local_port.as_ptr()
        );

        /* loop in case send is interrupted */
        loop {
            CHECK_FOR_INTERRUPTS();

            rc = send(
                sock_fd,
                ident_query.as_ptr() as *const c_void,
                strlen(ident_query.as_ptr()),
                0,
            ) as c_int;
            if !(rc < 0 && *errno() == EINTR) {
                break;
            }
        }

        if rc < 0 {
            ereport!(
                LOG,
                errcode_for_socket_access(),
                errmsg!(
                    "could not send query to Ident server at address \"%s\", port %s: %m",
                    remote_addr_s.as_ptr(),
                    ident_port.as_ptr()
                )
            );
            ident_return = false;
            break 'ident_inet_done;
        }

        loop {
            CHECK_FOR_INTERRUPTS();

            rc = recv(
                sock_fd,
                ident_response.as_mut_ptr() as *mut c_void,
                size_of_val(&ident_response) - 1,
                0,
            ) as c_int;
            if !(rc < 0 && *errno() == EINTR) {
                break;
            }
        }

        if rc < 0 {
            ereport!(
                LOG,
                errcode_for_socket_access(),
                errmsg!(
                    "could not receive response from Ident server at address \"%s\", port %s: %m",
                    remote_addr_s.as_ptr(),
                    ident_port.as_ptr()
                )
            );
            ident_return = false;
            break 'ident_inet_done;
        }

        /* ident_response[rc] = '\0': recv() returned at most sizeof - 1 */
        *ident_response.as_mut_ptr().add(rc as usize) = 0;
        ident_return = interpret_ident_response(ident_response.as_ptr(), ident_user.as_mut_ptr());
        if !ident_return {
            ereport!(
                LOG,
                errmsg!(
                    "invalidly formatted response from Ident server: \"%s\"",
                    ident_response.as_ptr()
                )
            );
        }
    }

    /* ident_inet_done: */
    if sock_fd != PGINVALID_SOCKET {
        closesocket(sock_fd);
    }
    if !ident_serv.is_null() {
        pg_freeaddrinfo_all(remote_addr.addr.ss_family as c_int, ident_serv);
    }
    if !la.is_null() {
        pg_freeaddrinfo_all(local_addr.addr.ss_family as c_int, la);
    }

    if ident_return {
        /*
         * Success!  Store the identity, then check the usermap. Note that
         * setting the authenticated identity is done before checking the
         * usermap, because at this point authentication has succeeded.
         */
        set_authn_id(port, ident_user.as_ptr());
        return check_usermap(
            (*(*port).hba).usermap,
            (*port).user_name,
            ident_user.as_ptr(),
            false,
        );
    }
    STATUS_ERROR
}

/*----------------------------------------------------------------
 * Peer authentication system
 *----------------------------------------------------------------
 */

/*
 *	Ask kernel about the credentials of the connecting process,
 *	determine the symbolic name of the corresponding user, and check
 *	if valid per the usermap.
 *
 *	Iff authorized, return STATUS_OK, otherwise return STATUS_ERROR.
 */
unsafe fn auth_peer(port: *mut Port) -> c_int {
    pg_func!(auth_peer);
    let mut uid: uid_t = 0;
    let mut gid: gid_t = 0;
    #[cfg(not(windows))]
    let mut pwbuf = MaybeUninit::<passwd>::uninit();
    #[cfg(not(windows))]
    let mut pw: *mut passwd = null_mut();
    #[cfg(not(windows))]
    let mut buf: [c_char; 1024] = [0; 1024];
    #[cfg(not(windows))]
    let rc: c_int;
    #[cfg(not(windows))]
    let ret: c_int;

    if getpeereid((*port).sock, &raw mut uid, &raw mut gid) != 0 {
        /* Provide special error message if getpeereid is a stub */
        if *errno() == ENOSYS {
            ereport!(
                LOG,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("peer authentication is not supported on this platform")
            );
        } else {
            ereport!(
                LOG,
                errcode_for_socket_access(),
                errmsg!("could not get peer credentials: %m")
            );
        }
        return STATUS_ERROR;
    }

    #[cfg(not(windows))]
    {
        rc = getpwuid_r(
            uid,
            pwbuf.as_mut_ptr(),
            buf.as_mut_ptr(),
            size_of_val(&buf) as _,
            &raw mut pw,
        );
        if rc != 0 {
            *errno() = rc;
            ereport!(
                LOG,
                errmsg!("could not look up local user ID %ld: %m", uid as c_long)
            );
            return STATUS_ERROR;
        } else if pw.is_null() {
            ereport!(
                LOG,
                errmsg!("local user with ID %ld does not exist", uid as c_long)
            );
            return STATUS_ERROR;
        }

        /*
         * Make a copy of static getpw*() result area; this is our authenticated
         * identity.  Set it before calling check_usermap, because authentication
         * has already succeeded and we want the log file to reflect that.
         */
        set_authn_id(port, (*pw).pw_name);

        ret = check_usermap(
            (*(*port).hba).usermap,
            (*port).user_name,
            MyClientConnectionInfo.authn_id,
            false,
        );

        ret
    }
    #[cfg(windows)]
    {
        /* should have failed with ENOSYS above */
        Assert!(false);
        STATUS_ERROR
    }
}

/*----------------------------------------------------------------
 * PAM authentication system
 *----------------------------------------------------------------
 */

/*
 * PAM conversation function
 */

#[cfg(USE_PAM)]
unsafe extern "C" fn pam_passwd_conv_proc(
    num_msg: c_int,
    msg: *mut PG_PAM_CONST_pam_message_ptr,
    resp: *mut *mut pam_response,
    appdata_ptr: *mut c_void,
) -> c_int {
    pg_func!(pam_passwd_conv_proc);
    let mut passwd: *const c_char;
    let reply: *mut pam_response;
    let mut i: c_int;

    if !appdata_ptr.is_null() {
        passwd = appdata_ptr as *mut c_char;
    } else {
        /*
         * Workaround for Solaris 2.6 where the PAM library is broken and does
         * not pass appdata_ptr to the conversation routine
         */
        passwd = pam_passwd;
    }

    *resp = null_mut(); /* in case of error exit */

    if num_msg <= 0 || num_msg > PAM_MAX_NUM_MSG as c_int {
        return PAM_CONV_ERR as c_int;
    }

    /*
     * Explicitly not using palloc here - PAM will free this memory in
     * pam_end()
     */
    reply = calloc(num_msg as _, size_of::<pam_response>() as _) as *mut pam_response;
    if reply.is_null() {
        ereport!(
            LOG,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
        return PAM_CONV_ERR as c_int;
    }

    'fail: {
        i = 0;
        while i < num_msg {
            let m: PG_PAM_CONST_pam_message_ptr = *msg.add(i as usize);
            let r: *mut pam_response = reply.add(i as usize);
            match (*m).msg_style {
                s if s == PAM_PROMPT_ECHO_OFF as c_int => {
                    if strlen(passwd) == 0 {
                        /*
                         * Password wasn't passed to PAM the first time around -
                         * let's go ask the client to send a password, which we
                         * then stuff into PAM.
                         */
                        sendAuthRequest(
                            pam_port_cludge,
                            AUTH_REQ_PASSWORD as AuthRequest,
                            null(),
                            0,
                        );
                        passwd = recv_password_packet(pam_port_cludge);
                        if passwd.is_null() {
                            /*
                             * Client didn't want to send password.  We
                             * intentionally do not log anything about this,
                             * either here or at higher levels.
                             */
                            pam_no_password = true;
                            break 'fail;
                        }
                    }
                    (*r).resp = strdup(passwd);
                    if (*r).resp.is_null() {
                        break 'fail;
                    }
                    (*r).resp_retcode = PAM_SUCCESS as c_int;
                }
                /* PAM_ERROR_MSG falls through to PAM_TEXT_INFO: duplicated code */
                s if s == PAM_ERROR_MSG as c_int => {
                    ereport!(
                        LOG,
                        errmsg!("error from underlying PAM layer: %s", (*m).msg)
                    );
                    /* pg_fallthrough; */
                    /* we don't bother to log TEXT_INFO messages */
                    (*r).resp = strdup(c"".as_ptr());
                    if (*r).resp.is_null() {
                        break 'fail;
                    }
                    (*r).resp_retcode = PAM_SUCCESS as c_int;
                }
                s if s == PAM_TEXT_INFO as c_int => {
                    /* we don't bother to log TEXT_INFO messages */
                    (*r).resp = strdup(c"".as_ptr());
                    if (*r).resp.is_null() {
                        break 'fail;
                    }
                    (*r).resp_retcode = PAM_SUCCESS as c_int;
                }
                _ => {
                    ereport!(
                        LOG,
                        errmsg!(
                            "unsupported PAM conversation %d/\"%s\"",
                            (*m).msg_style,
                            if !(*m).msg.is_null() {
                                (*m).msg as *const c_char
                            } else {
                                c"(none)".as_ptr()
                            }
                        )
                    );
                    break 'fail;
                }
            }
            i += 1;
        }

        *resp = reply;
        return PAM_SUCCESS as c_int;
    }

    /* fail: */
    /* free up whatever we allocated */
    i = 0;
    while i < num_msg {
        free((*reply.add(i as usize)).resp as *mut c_void);
        i += 1;
    }
    free(reply as *mut c_void);

    PAM_CONV_ERR as c_int
}

/*
 * Check authentication against PAM.
 */
#[cfg(USE_PAM)]
unsafe fn CheckPAMAuth(port: *mut Port, user: *const c_char, password: *const c_char) -> c_int {
    pg_func!(CheckPAMAuth);
    let mut retval: c_int;
    let mut pamh: *mut pam_handle_t = null_mut();

    /*
     * We can't entirely rely on PAM to pass through appdata --- it appears
     * not to work on at least Solaris 2.6.  So use these ugly static
     * variables instead.
     */
    pam_passwd = password;
    pam_port_cludge = port;
    pam_no_password = false;

    /*
     * Set the application data portion of the conversation struct.  This is
     * later used inside the PAM conversation to pass the password to the
     * authentication module.
     */
    /* unconstify(char *, password): from password above, not allocated */
    pam_passw_conv.appdata_ptr = password as *mut c_char as *mut c_void;

    /* Optionally, one can set the service name in pg_hba.conf */
    if !(*(*port).hba).pamservice.is_null() && *(*(*port).hba).pamservice != 0 {
        retval = pam_start(
            (*(*port).hba).pamservice,
            c"pgsql@".as_ptr(),
            &raw const pam_passw_conv,
            &raw mut pamh,
        );
    } else {
        retval = pam_start(
            PGSQL_PAM_SERVICE.as_ptr(),
            c"pgsql@".as_ptr(),
            &raw const pam_passw_conv,
            &raw mut pamh,
        );
    }

    if retval != PAM_SUCCESS as c_int {
        ereport!(
            LOG,
            errmsg!(
                "could not create PAM authenticator: %s",
                pam_strerror(pamh, retval)
            )
        );
        pam_passwd = null(); /* Unset pam_passwd */
        return STATUS_ERROR;
    }

    retval = pam_set_item(pamh, PAM_USER as c_int, user as *const c_void);

    if retval != PAM_SUCCESS as c_int {
        ereport!(
            LOG,
            errmsg!(
                "pam_set_item(PAM_USER) failed: %s",
                pam_strerror(pamh, retval)
            )
        );
        pam_passwd = null(); /* Unset pam_passwd */
        return STATUS_ERROR;
    }

    if (*(*port).hba).conntype != ctLocal {
        let mut hostinfo: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
        let flags: c_int;

        if (*(*port).hba).pam_use_hostname {
            flags = 0;
        } else {
            flags = NI_NUMERICHOST | NI_NUMERICSERV;
        }

        retval = pg_getnameinfo_all(
            &raw const (*port).raddr.addr,
            (*port).raddr.salen as c_int,
            hostinfo.as_mut_ptr(),
            size_of_val(&hostinfo) as c_int,
            null_mut(),
            0,
            flags,
        );
        if retval != 0 {
            ereport!(
                WARNING,
                errmsg_internal!("pg_getnameinfo_all() failed: %s", gai_strerror(retval))
            );
            return STATUS_ERROR;
        }

        retval = pam_set_item(pamh, PAM_RHOST as c_int, hostinfo.as_ptr() as *const c_void);

        if retval != PAM_SUCCESS as c_int {
            ereport!(
                LOG,
                errmsg!(
                    "pam_set_item(PAM_RHOST) failed: %s",
                    pam_strerror(pamh, retval)
                )
            );
            pam_passwd = null();
            return STATUS_ERROR;
        }
    }

    retval = pam_set_item(
        pamh,
        PAM_CONV as c_int,
        &raw const pam_passw_conv as *const c_void,
    );

    if retval != PAM_SUCCESS as c_int {
        ereport!(
            LOG,
            errmsg!(
                "pam_set_item(PAM_CONV) failed: %s",
                pam_strerror(pamh, retval)
            )
        );
        pam_passwd = null(); /* Unset pam_passwd */
        return STATUS_ERROR;
    }

    retval = pam_authenticate(pamh, 0);

    if retval != PAM_SUCCESS as c_int {
        /* If pam_passwd_conv_proc saw EOF, don't log anything */
        if !pam_no_password {
            ereport!(
                LOG,
                errmsg!("pam_authenticate failed: %s", pam_strerror(pamh, retval))
            );
        }
        pam_passwd = null(); /* Unset pam_passwd */
        return if pam_no_password {
            STATUS_EOF
        } else {
            STATUS_ERROR
        };
    }

    retval = pam_acct_mgmt(pamh, 0);

    if retval != PAM_SUCCESS as c_int {
        /* If pam_passwd_conv_proc saw EOF, don't log anything */
        if !pam_no_password {
            ereport!(
                LOG,
                errmsg!("pam_acct_mgmt failed: %s", pam_strerror(pamh, retval))
            );
        }
        pam_passwd = null(); /* Unset pam_passwd */
        return if pam_no_password {
            STATUS_EOF
        } else {
            STATUS_ERROR
        };
    }

    retval = pam_end(pamh, retval);

    if retval != PAM_SUCCESS as c_int {
        ereport!(
            LOG,
            errmsg!(
                "could not release PAM authenticator: %s",
                pam_strerror(pamh, retval)
            )
        );
    }

    pam_passwd = null(); /* Unset pam_passwd */

    if retval == PAM_SUCCESS as c_int {
        set_authn_id(port, user);
    }

    if retval == PAM_SUCCESS as c_int {
        STATUS_OK
    } else {
        STATUS_ERROR
    }
}

/*----------------------------------------------------------------
 * BSD authentication system
 *----------------------------------------------------------------
 */
#[cfg(USE_BSD_AUTH)]
unsafe fn CheckBSDAuth(port: *mut Port, user: *mut c_char) -> c_int {
    let passwd: *mut c_char;
    let retval: c_int;

    /* Send regular password request to client, and get the response */
    sendAuthRequest(port, AUTH_REQ_PASSWORD as AuthRequest, null(), 0);

    passwd = recv_password_packet(port);
    if passwd.is_null() {
        return STATUS_EOF;
    }

    /*
     * Ask the BSD auth system to verify password.  Note that auth_userokay
     * will overwrite the password string with zeroes, but it's just a
     * temporary string so we don't care.
     */
    retval = auth_userokay(
        user,
        null_mut(),
        c"auth-postgresql".as_ptr() as *mut c_char,
        passwd,
    );

    pfree(passwd as *mut c_void);

    if retval == 0 {
        return STATUS_ERROR;
    }

    set_authn_id(port, user);
    STATUS_OK
}

/*----------------------------------------------------------------
 * LDAP authentication system
 *----------------------------------------------------------------
 */

/*
 * Initialize a connection to the LDAP server, including setting up
 * TLS if requested.
 */
#[cfg(USE_LDAP)]
unsafe fn InitializeLDAPConnection(port: *mut Port, ldap: *mut *mut LDAP) -> c_int {
    pg_func!(InitializeLDAPConnection);
    let mut scheme: *const c_char;
    let ldapversion: c_int = LDAP_VERSION3;
    let mut r: c_int;

    scheme = (*(*port).hba).ldapscheme;
    if scheme.is_null() {
        scheme = c"ldap".as_ptr();
    }
    #[cfg(windows)]
    {
        if strcmp(scheme, c"ldaps".as_ptr()) == 0 {
            *ldap = ldap_sslinit((*(*port).hba).ldapserver, (*(*port).hba).ldapport, 1);
        } else {
            *ldap = ldap_init((*(*port).hba).ldapserver, (*(*port).hba).ldapport);
        }
        if (*ldap).is_null() {
            ereport!(
                LOG,
                errmsg!(
                    "could not initialize LDAP: error code %lu",
                    LdapGetLastError() as c_ulong
                )
            );

            return STATUS_ERROR;
        }
    }
    #[cfg(all(not(windows), HAVE_LDAP_INITIALIZE))]
    /*
     * OpenLDAP provides a non-standard extension ldap_initialize() that takes
     * a list of URIs, allowing us to request "ldaps" instead of "ldap".  It
     * also provides ldap_domain2hostlist() to find LDAP servers automatically
     * using DNS SRV.  They were introduced in the same version, so for now we
     * don't have an extra configure check for the latter.
     */
    {
        /* uninitialized in the C */
        let mut uris: StringInfoData = core::mem::zeroed();
        let mut hostlist: *mut c_char = null_mut();
        let mut p: *mut c_char;
        let append_port: bool;

        /* We'll build a space-separated scheme://hostname:port list here */
        initStringInfo(&raw mut uris);

        /*
         * If pg_hba.conf provided no hostnames, we can ask OpenLDAP to try to
         * find some by extracting a domain name from the base DN and looking
         * up DSN SRV records for _ldap._tcp.<domain>.
         */
        if (*(*port).hba).ldapserver.is_null() || *(*(*port).hba).ldapserver == 0 {
            let mut domain: *mut c_char = null_mut();

            /* ou=blah,dc=foo,dc=bar -> foo.bar */
            if ldap_dn2domain((*(*port).hba).ldapbasedn, &raw mut domain) != 0 {
                ereport!(
                    LOG,
                    errmsg!("could not extract domain name from ldapbasedn")
                );
                return STATUS_ERROR;
            }

            /* Look up a list of LDAP server hosts and port numbers */
            if ldap_domain2hostlist(domain, &raw mut hostlist) != 0 {
                ereport!(
                    LOG,
                    errmsg!(
                        "LDAP authentication could not find DNS SRV records for \"%s\"",
                        domain
                    ),
                    errhint!("Set an LDAP server name explicitly.")
                );
                ldap_memfree(domain as *mut c_void);
                return STATUS_ERROR;
            }
            ldap_memfree(domain as *mut c_void);

            /* We have a space-separated list of host:port entries */
            p = hostlist;
            append_port = false;
        } else {
            /* We have a space-separated list of hosts from pg_hba.conf */
            p = (*(*port).hba).ldapserver;
            append_port = true;
        }

        /* Convert the list of host[:port] entries to full URIs */
        loop {
            let size: usize;

            /* Find the span of the next entry */
            size = strcspn(p, c" ".as_ptr());

            /* Append a space separator if this isn't the first URI */
            if uris.len > 0 {
                appendStringInfoChar(&raw mut uris, b' ' as c_char);
            }

            /* Append scheme://host:port */
            appendStringInfoString(&raw mut uris, scheme);
            appendStringInfoString(&raw mut uris, c"://".as_ptr());
            appendBinaryStringInfo(&raw mut uris, p as *const c_void, size as c_int);
            if append_port {
                appendStringInfo!(&raw mut uris, ":%d", (*(*port).hba).ldapport);
            }

            /* Step over this entry and any number of trailing spaces */
            p = p.add(size);
            while *p == b' ' as c_char {
                p = p.add(1);
            }
            if *p == 0 {
                break;
            }
        }

        /* Free memory from OpenLDAP if we looked up SRV records */
        if !hostlist.is_null() {
            ldap_memfree(hostlist as *mut c_void);
        }

        /* Finally, try to connect using the URI list */
        r = ldap_initialize(ldap, uris.data);
        pfree(uris.data as *mut c_void);
        if r != LDAP_SUCCESS {
            ereport!(
                LOG,
                errmsg!("could not initialize LDAP: %s", ldap_err2string(r))
            );

            return STATUS_ERROR;
        }
    }
    #[cfg(all(not(windows), not(HAVE_LDAP_INITIALIZE)))]
    {
        if strcmp(scheme, c"ldaps".as_ptr()) == 0 {
            ereport!(LOG, errmsg!("ldaps not supported with this LDAP library"));

            return STATUS_ERROR;
        }
        *ldap = ldap_init((*(*port).hba).ldapserver, (*(*port).hba).ldapport);
        if (*ldap).is_null() {
            ereport!(LOG, errmsg!("could not initialize LDAP: %m"));

            return STATUS_ERROR;
        }
    }

    /* if ((r = ldap_set_option(...)) != LDAP_SUCCESS) */
    r = ldap_set_option(
        *ldap,
        LDAP_OPT_PROTOCOL_VERSION,
        &raw const ldapversion as *const c_void,
    );
    if r != LDAP_SUCCESS {
        ereport!(
            LOG,
            errmsg!(
                "could not set LDAP protocol version: %s",
                ldap_err2string(r)
            ),
            errdetail_for_ldap(*ldap)
        );
        ldap_unbind(*ldap);
        return STATUS_ERROR;
    }

    if (*(*port).hba).ldaptls {
        /* if ((r = ldap_start_tls_s(...)) != LDAP_SUCCESS) */
        #[cfg(not(windows))]
        {
            r = ldap_start_tls_s(*ldap, null_mut(), null_mut());
        }
        #[cfg(windows)]
        {
            r = ldap_start_tls_s(*ldap, null_mut(), null_mut(), null_mut(), null_mut());
        }
        if r != LDAP_SUCCESS {
            ereport!(
                LOG,
                errmsg!("could not start LDAP TLS session: %s", ldap_err2string(r)),
                errdetail_for_ldap(*ldap)
            );
            ldap_unbind(*ldap);
            return STATUS_ERROR;
        }
    }

    STATUS_OK
}

/* Placeholders recognized by FormatSearchFilter.  For now just one. */
#[cfg(USE_LDAP)]
const LPH_USERNAME: &CStr = c"$username";
/* #define LPH_USERNAME_LEN (sizeof(LPH_USERNAME) - 1) */
#[cfg(USE_LDAP)]
const LPH_USERNAME_LEN: usize = LPH_USERNAME.to_bytes_with_nul().len() - 1;

/* Not all LDAP implementations define this. */
/* #ifndef LDAP_NO_ATTRS */
#[cfg(all(USE_LDAP, not(LDAP_NO_ATTRS)))]
const LDAP_NO_ATTRS: &CStr = c"1.1";

/* Not all LDAP implementations define this. */
/* #ifndef LDAPS_PORT */
#[cfg(all(USE_LDAP, not(LDAPS_PORT)))]
const LDAPS_PORT: c_int = 636;

#[cfg(USE_LDAP)]
unsafe extern "C" fn dummy_ldap_password_mutator(input: *mut c_char) -> *mut c_char {
    input
}

/*
 * Return a newly allocated C string copied from "pattern" with all
 * occurrences of the placeholder "$username" replaced with "user_name".
 */
#[cfg(USE_LDAP)]
unsafe fn FormatSearchFilter(mut pattern: *const c_char, user_name: *const c_char) -> *mut c_char {
    /* uninitialized in the C */
    let mut output: StringInfoData = core::mem::zeroed();

    initStringInfo(&raw mut output);
    while *pattern != 0 {
        if strncmp(pattern, LPH_USERNAME.as_ptr(), LPH_USERNAME_LEN as _) == 0 {
            appendStringInfoString(&raw mut output, user_name);
            pattern = pattern.add(LPH_USERNAME_LEN);
        } else {
            /* appendStringInfoChar(&output, *pattern++); */
            appendStringInfoChar(&raw mut output, *pattern);
            pattern = pattern.add(1);
        }
    }

    output.data
}

/*
 * Perform LDAP authentication
 */
#[cfg(USE_LDAP)]
unsafe fn CheckLDAPAuth(port: *mut Port) -> c_int {
    pg_func!(CheckLDAPAuth);
    let passwd: *mut c_char;
    let mut ldap: *mut LDAP = null_mut();
    let mut r: c_int;
    let fulluser: *mut c_char;
    let server_name: *const c_char;

    #[cfg(HAVE_LDAP_INITIALIZE)]
    /*
     * For OpenLDAP, allow empty hostname if we have a basedn.  We'll look for
     * servers with DNS SRV records via OpenLDAP library facilities.
     */
    if ((*(*port).hba).ldapserver.is_null() || *(*(*port).hba).ldapserver == 0)
        && ((*(*port).hba).ldapbasedn.is_null() || *(*(*port).hba).ldapbasedn == 0)
    {
        ereport!(LOG, errmsg!("LDAP server not specified, and no ldapbasedn"));
        return STATUS_ERROR;
    }
    #[cfg(not(HAVE_LDAP_INITIALIZE))]
    if (*(*port).hba).ldapserver.is_null() || *(*(*port).hba).ldapserver == 0 {
        ereport!(LOG, errmsg!("LDAP server not specified"));
        return STATUS_ERROR;
    }

    /*
     * If we're using SRV records, we don't have a server name so we'll just
     * show an empty string in error messages.
     */
    server_name = if !(*(*port).hba).ldapserver.is_null() {
        (*(*port).hba).ldapserver
    } else {
        c"".as_ptr()
    };

    if (*(*port).hba).ldapport == 0 {
        if !(*(*port).hba).ldapscheme.is_null()
            && strcmp((*(*port).hba).ldapscheme, c"ldaps".as_ptr()) == 0
        {
            (*(*port).hba).ldapport = LDAPS_PORT;
        } else {
            (*(*port).hba).ldapport = LDAP_PORT;
        }
    }

    sendAuthRequest(port, AUTH_REQ_PASSWORD as AuthRequest, null(), 0);

    passwd = recv_password_packet(port);
    if passwd.is_null() {
        return STATUS_EOF; /* client wouldn't send password */
    }

    if InitializeLDAPConnection(port, &raw mut ldap) == STATUS_ERROR {
        /* Error message already sent */
        pfree(passwd as *mut c_void);
        return STATUS_ERROR;
    }

    if !(*(*port).hba).ldapbasedn.is_null() {
        /*
         * First perform an LDAP search to find the DN for the user we are
         * trying to log in as.
         */
        let filter: *mut c_char;
        let mut search_message: *mut LDAPMessage;
        let entry: *mut LDAPMessage;
        let mut attributes: [*mut c_char; 2] = [LDAP_NO_ATTRS.as_ptr() as *mut c_char, null_mut()];
        let dn: *mut c_char;
        let mut c: *mut c_char;
        let count: c_int;

        /*
         * Disallow any characters that we would otherwise need to escape,
         * since they aren't really reasonable in a username anyway. Allowing
         * them would make it possible to inject any kind of custom filters in
         * the LDAP filter.
         */
        c = (*port).user_name;
        while *c != 0 {
            if *c == b'*' as c_char
                || *c == b'(' as c_char
                || *c == b')' as c_char
                || *c == b'\\' as c_char
                || *c == b'/' as c_char
            {
                ereport!(
                    LOG,
                    errmsg!("invalid character in user name for LDAP authentication")
                );
                ldap_unbind(ldap);
                pfree(passwd as *mut c_void);
                return STATUS_ERROR;
            }
            c = c.add(1);
        }

        /*
         * Bind with a pre-defined username/password (if available) for
         * searching. If none is specified, this turns into an anonymous bind.
         */
        r = ldap_simple_bind_s(
            ldap,
            if !(*(*port).hba).ldapbinddn.is_null() {
                (*(*port).hba).ldapbinddn as *const c_char
            } else {
                c"".as_ptr()
            },
            if !(*(*port).hba).ldapbindpasswd.is_null() {
                ldap_password_hook.unwrap_unchecked()((*(*port).hba).ldapbindpasswd)
                    as *const c_char
            } else {
                c"".as_ptr()
            },
        );
        if r != LDAP_SUCCESS {
            ereport!(
                LOG,
                errmsg!(
                    "could not perform initial LDAP bind for ldapbinddn \"%s\" on server \"%s\": %s",
                    if !(*(*port).hba).ldapbinddn.is_null() {
                        (*(*port).hba).ldapbinddn as *const c_char
                    } else {
                        c"".as_ptr()
                    },
                    server_name,
                    ldap_err2string(r)
                ),
                errdetail_for_ldap(ldap)
            );
            ldap_unbind(ldap);
            pfree(passwd as *mut c_void);
            return STATUS_ERROR;
        }

        /* Build a custom filter or a single attribute filter? */
        if !(*(*port).hba).ldapsearchfilter.is_null() {
            filter = FormatSearchFilter((*(*port).hba).ldapsearchfilter, (*port).user_name);
        } else if !(*(*port).hba).ldapsearchattribute.is_null() {
            filter = psprintf!(
                "(%s=%s)",
                (*(*port).hba).ldapsearchattribute,
                (*port).user_name
            );
        } else {
            filter = psprintf!("(uid=%s)", (*port).user_name);
        }

        search_message = null_mut();
        r = ldap_search_s(
            ldap,
            (*(*port).hba).ldapbasedn,
            (*(*port).hba).ldapscope,
            filter,
            attributes.as_mut_ptr(),
            0,
            &raw mut search_message,
        );

        if r != LDAP_SUCCESS {
            ereport!(
                LOG,
                errmsg!(
                    "could not search LDAP for filter \"%s\" on server \"%s\": %s",
                    filter,
                    server_name,
                    ldap_err2string(r)
                ),
                errdetail_for_ldap(ldap)
            );
            if !search_message.is_null() {
                ldap_msgfree(search_message);
            }
            ldap_unbind(ldap);
            pfree(passwd as *mut c_void);
            pfree(filter as *mut c_void);
            return STATUS_ERROR;
        }

        count = ldap_count_entries(ldap, search_message);
        if count != 1 {
            if count == 0 {
                ereport!(
                    LOG,
                    errmsg!("LDAP user \"%s\" does not exist", (*port).user_name),
                    errdetail!(
                        "LDAP search for filter \"%s\" on server \"%s\" returned no entries.",
                        filter,
                        server_name
                    )
                );
            } else {
                ereport!(
                    LOG,
                    errmsg!("LDAP user \"%s\" is not unique", (*port).user_name),
                    errdetail_plural!(
                        "LDAP search for filter \"%s\" on server \"%s\" returned %d entry.",
                        "LDAP search for filter \"%s\" on server \"%s\" returned %d entries.",
                        count as c_ulong,
                        filter,
                        server_name,
                        count
                    )
                );
            }

            ldap_unbind(ldap);
            pfree(passwd as *mut c_void);
            pfree(filter as *mut c_void);
            ldap_msgfree(search_message);
            return STATUS_ERROR;
        }

        entry = ldap_first_entry(ldap, search_message);
        dn = ldap_get_dn(ldap, entry);
        if dn.is_null() {
            let mut error: c_int = 0;

            /* (void) */
            ldap_get_option(ldap, LDAP_OPT_ERROR_NUMBER, &raw mut error as *mut c_void);
            ereport!(
                LOG,
                errmsg!(
                    "could not get dn for the first entry matching \"%s\" on server \"%s\": %s",
                    filter,
                    server_name,
                    ldap_err2string(error)
                ),
                errdetail_for_ldap(ldap)
            );
            ldap_unbind(ldap);
            pfree(passwd as *mut c_void);
            pfree(filter as *mut c_void);
            ldap_msgfree(search_message);
            return STATUS_ERROR;
        }
        fulluser = pstrdup(dn);

        pfree(filter as *mut c_void);
        ldap_memfree(dn as *mut c_void);
        ldap_msgfree(search_message);
    } else {
        fulluser = psprintf!(
            "%s%s%s",
            if !(*(*port).hba).ldapprefix.is_null() {
                (*(*port).hba).ldapprefix as *const c_char
            } else {
                c"".as_ptr()
            },
            (*port).user_name,
            if !(*(*port).hba).ldapsuffix.is_null() {
                (*(*port).hba).ldapsuffix as *const c_char
            } else {
                c"".as_ptr()
            }
        );
    }

    r = ldap_simple_bind_s(ldap, fulluser, passwd);

    if r != LDAP_SUCCESS {
        ereport!(
            LOG,
            errmsg!(
                "LDAP login failed for user \"%s\" on server \"%s\": %s",
                fulluser,
                server_name,
                ldap_err2string(r)
            ),
            errdetail_for_ldap(ldap)
        );
        ldap_unbind(ldap);
        pfree(passwd as *mut c_void);
        pfree(fulluser as *mut c_void);
        return STATUS_ERROR;
    }

    /* Save the original bind DN as the authenticated identity. */
    set_authn_id(port, fulluser);

    ldap_unbind(ldap);
    pfree(passwd as *mut c_void);
    pfree(fulluser as *mut c_void);

    STATUS_OK
}

/*
 * Add a detail error message text to the current error if one can be
 * constructed from the LDAP 'diagnostic message'.
 */
#[cfg(USE_LDAP)]
unsafe fn errdetail_for_ldap(ldap: *mut LDAP) -> c_int {
    let mut message: *mut c_char = null_mut();
    let rc: c_int;

    rc = ldap_get_option(
        ldap,
        LDAP_OPT_DIAGNOSTIC_MESSAGE,
        &raw mut message as *mut c_void,
    );
    if rc == LDAP_SUCCESS && !message.is_null() {
        errdetail!("LDAP diagnostics: %s", message);
        ldap_memfree(message as *mut c_void);
    }

    0
}

/*----------------------------------------------------------------
 * SSL client certificate authentication
 *----------------------------------------------------------------
 */
#[cfg(USE_SSL)]
unsafe fn CheckCertAuth(port: *mut Port) -> c_int {
    pg_func!(CheckCertAuth);
    /* = STATUS_ERROR in the C; assigned again before it is read */
    let status_check_usermap: c_int;
    let mut peer_username: *mut c_char = null_mut();

    Assert!(!(*port).ssl.is_null());

    /* select the correct field to compare */
    match (*(*port).hba).clientcertname {
        clientCertDN => {
            peer_username = (*port).peer_dn;
        }
        clientCertCN => {
            peer_username = (*port).peer_cn;
        }
        /* the C's switch has no default */
        _ => {}
    }

    /* Make sure we have received a username in the certificate */
    /* strlen(peer_username) <= 0 in the C: a size_t, so this is == 0 */
    if peer_username.is_null() || strlen(peer_username) == 0 {
        ereport!(
            LOG,
            errmsg!(
                "certificate authentication failed for user \"%s\": client certificate contains no user name",
                (*port).user_name
            )
        );
        return STATUS_ERROR;
    }

    if (*(*port).hba).auth_method == uaCert {
        /*
         * For cert auth, the client's Subject DN is always our authenticated
         * identity, even if we're only using its CN for authorization.  Set
         * it now, rather than waiting for check_usermap() below, because
         * authentication has already succeeded and we want the log file to
         * reflect that.
         */
        if (*port).peer_dn.is_null() {
            /*
             * This should not happen as both peer_dn and peer_cn should be
             * set in this context.
             */
            ereport!(
                LOG,
                errmsg!(
                    "certificate authentication failed for user \"%s\": unable to retrieve subject DN",
                    (*port).user_name
                )
            );
            return STATUS_ERROR;
        }

        set_authn_id(port, (*port).peer_dn);
    }

    /* Just pass the certificate cn/dn to the usermap check */
    status_check_usermap = check_usermap(
        (*(*port).hba).usermap,
        (*port).user_name,
        peer_username,
        false,
    );
    if status_check_usermap != STATUS_OK {
        /*
         * If clientcert=verify-full was specified and the authentication
         * method is other than uaCert, log the reason for rejecting the
         * authentication.
         */
        if (*(*port).hba).clientcert == clientCertFull && (*(*port).hba).auth_method != uaCert {
            match (*(*port).hba).clientcertname {
                clientCertDN => {
                    ereport!(
                        LOG,
                        errmsg!(
                            "certificate validation (clientcert=verify-full) failed for user \"%s\": DN mismatch",
                            (*port).user_name
                        )
                    );
                }
                clientCertCN => {
                    ereport!(
                        LOG,
                        errmsg!(
                            "certificate validation (clientcert=verify-full) failed for user \"%s\": CN mismatch",
                            (*port).user_name
                        )
                    );
                }
                /* the C's switch has no default */
                _ => {}
            }
        }
    }
    status_check_usermap
}
