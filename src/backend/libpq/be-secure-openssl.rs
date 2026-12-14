/*-------------------------------------------------------------------------
 *
 * be-secure-openssl.rs
 *	  functions for OpenSSL support in the backend.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/libpq/be-secure-openssl.rs
 *
 * Ported from be-secure-openssl.c.
 *
 * Port notes.
 *
 * The OpenSSL functions, types and constants come from bindgen
 * (OPENSSL_ALLOWLIST in src/pg_sys/build.rs); the function-like macros
 * of the OpenSSL headers this file uses have twins in
 * src/pg_sys/include/openssl/, written for OpenSSL 3.  Each #ifdef of the
 * C on an OpenSSL macro (SSL_OP_NO_RENEGOTIATION, TLS1_1_VERSION,
 * ERR_SYSTEM_ERROR, ...) is a cfg of the same name that pg_sys's build
 * script sets exactly when the headers define it (MANUAL_CFGS); each on a
 * pg_config.h symbol (HAVE_SSL_CTX_SET_CLIENT_HELLO_CB, ...) is one of
 * the CONFIG_CFGS.
 *
 * The SSL_OP_ constants are uint64_t in the headers (SSL_OP_BIT(n) is
 * `((uint64_t)1 << (uint64_t)n)`).  Bindgen gives each its value in the
 * smallest signed type that holds it, never negative, and the only use is
 * as the uint64_t argument of SSL_CTX_set_options(); each is written
 * `as uint64` (Postgres's uint64 is uint64_t) there, which keeps the value.
 *
 * The C instantiates lib/simplehash.h for the table of configured host
 * names (prefix "host_cache"); its Rust form is the template in pg_sys
 * (include/lib/simplehash.rs), instantiated below.  The element's status
 * member is a uint32, so the instantiation reads and writes it with
 * SH_GET_STATUS and SH_SET_STATUS.
 *
 * The callbacks OpenSSL calls (the BIO methods, verify_cb, info_cb,
 * alpn_cb, sni_clienthello_cb, the passphrase callbacks) and those
 * Postgres calls through a pointer (host_context_cleanup_cb,
 * default_openssl_tls_init) are `unsafe extern "C" fn` with the types of
 * the bindings' typedefs; none of them can panic.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use core::mem::{offset_of, size_of, size_of_val, zeroed};
use core::ptr::{null, null_mut};

use pg_sys::libc::{errno, memcmp, memcpy, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(be_tls_init(_));
pg_check_decl!(be_tls_destroy());
pg_check_decl!(be_tls_open_server(_));
pg_check_decl!(be_tls_close(_));
pg_check_decl!(be_tls_read(_, _, _, _));
pg_check_decl!(be_tls_write(_, _, _, _));
pg_check_decl!(be_tls_get_cipher_bits(_));
pg_check_decl!(be_tls_get_version(_));
pg_check_decl!(be_tls_get_cipher(_));
pg_check_decl!(be_tls_get_peer_subject_name(_, _, _));
pg_check_decl!(be_tls_get_peer_issuer_name(_, _, _));
pg_check_decl!(be_tls_get_peer_serial(_, _, _));
pg_check_decl!(be_tls_get_certificate_hash(_, _));

/*
 * These SSL-related #includes must come after all system-provided headers.
 * This ensures that OpenSSL can take care of conflicts with Windows'
 * <wincrypt.h> by #undef'ing the conflicting macros.  (We don't directly
 * include <wincrypt.h>, but some other Windows headers do.)
 */

/*
 * Simplehash for tracking configured hostnames to guard against duplicate
 * entries.  Each list of hosts is traversed and added to the hash during
 * parsing and if a duplicate error is detected an error will be thrown.
 */
#[repr(C)]
struct HostCacheEntry {
    status: uint32,
    hostname: *const c_char,
}

/* Layout of the C's struct (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<HostCacheEntry>() == 16);
    assert!(offset_of!(HostCacheEntry, status) == 0);
    assert!(offset_of!(HostCacheEntry, hostname) == 8);
};

/*
 * #define SH_PREFIX		host_cache
 * #define SH_ELEMENT_TYPE	HostCacheEntry
 * #define SH_KEY_TYPE		const char *
 * #define SH_KEY			hostname
 * #define SH_HASH_KEY(tb, key)	host_cache_pointer(key)
 * #define SH_EQUAL(tb, a, b)		(pg_strcasecmp(a, b) == 0)
 * #define SH_SCOPE				static inline
 * #define SH_DECLARE
 * #define SH_DEFINE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs).  The
 * prefix type has braces so that it is not also a value: be_tls_init()
 * has a local named host_cache.
 */
struct host_cache {}

impl SimpleHash for host_cache {
    type SH_ELEMENT_TYPE = HostCacheEntry;
    type SH_KEY_TYPE = *const c_char;

    const SH_STORE_HASH: bool = false;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"host_cache_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"host_cache_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut HostCacheEntry) -> *mut *const c_char {
        &raw mut (*a).hostname
    }

    /*
     * The status member is a uint32.  The C compares it with the SH_STATUS
     * constants in unsigned int and assigns them to it; the conversion to
     * int here gives the same result of each comparison for every value.
     */
    unsafe fn SH_GET_STATUS(a: *mut HostCacheEntry) -> c_int {
        (*a).status as c_int
    }

    unsafe fn SH_SET_STATUS(a: *mut HostCacheEntry, status: SH_STATUS) {
        (*a).status = status as uint32;
    }

    unsafe fn SH_HASH_KEY(_tb: *mut host_cache_hash, key: *const c_char) -> uint32 {
        host_cache_pointer(key)
    }

    unsafe fn SH_EQUAL(_tb: *mut host_cache_hash, a: *const c_char, b: *const c_char) -> bool {
        pg_strcasecmp(a, b) == 0
    }

    /* SH_GET_HASH is not defined: SH_STORE_HASH is not */
    unsafe fn SH_GET_HASH(_tb: *mut host_cache_hash, _a: *mut HostCacheEntry) -> *mut uint32 {
        pg_unreachable()
    }
}

/* The template's table type for this instantiation, `host_cache_hash`. */
type host_cache_hash = SH_TYPE<host_cache>;

/* The functions of the template that this file calls, by their C names. */
unsafe fn host_cache_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut host_cache_hash {
    SH_CREATE::<host_cache>(ctx, nelements, private_data)
}

unsafe fn host_cache_insert(
    tb: *mut host_cache_hash,
    key: *const c_char,
    found: *mut bool,
) -> *mut HostCacheEntry {
    SH_INSERT::<host_cache>(tb, key, found)
}

/* default init hook can be overridden by a shared library */
#[unsafe(no_mangle)]
pub static mut openssl_tls_init_hook: openssl_tls_init_hook_typ = Some(default_openssl_tls_init);

/*
 * The C's forward declarations of its static functions (port_bio_read
 * through X509_NAME_to_cstring) have no counterpart here.
 */

static mut SSL_context: *mut SSL_CTX = null_mut();
static mut SSL_hosts_memcxt: MemoryContext = null_mut();
#[repr(C)]
struct hosts {
    /*
     * List of HostsLine structures containing SSL configurations for
     * connections with hostnames defined in the SNI extension.
     */
    sni: *mut List,

    /* The SSL configuration to use for connections without SNI */
    no_sni: *mut HostsLine,

    /*
     * The default SSL configuration to use as a fallback in case no hostname
     * matches the supplied hostname in the SNI extension.
     */
    default_host: *mut HostsLine,

    /*
     * Whether the configuration was loaded with ssl_sni enabled.
     */
    sni_enabled: bool,
}
static mut SSL_hosts: *mut hosts = null_mut();

static mut dummy_ssl_passwd_cb_called: bool = false;
/* a tentative definition in the C (a common symbol), so zero-initialized */
static mut ssl_is_server_start: bool = false;

#[repr(C)]
struct CallbackErr {
    /*
     * Storage for passing certificate verification error logging from the
     * callback.
     */
    cert_errdetail: *mut c_char,
}

/* Layout of the C's structs (sizeof/offsetof, compiled on arm64 macOS) */
const _: () = {
    assert!(size_of::<hosts>() == 32);
    assert!(offset_of!(hosts, sni) == 0);
    assert!(offset_of!(hosts, no_sni) == 8);
    assert!(offset_of!(hosts, default_host) == 16);
    assert!(offset_of!(hosts, sni_enabled) == 24);
    assert!(size_of::<CallbackErr>() == 8);
    assert!(offset_of!(CallbackErr, cert_errdetail) == 0);
};

/* ------------------------------------------------------------ */
/*						 Public interface						*/
/* ------------------------------------------------------------ */

#[unsafe(no_mangle)]
#[allow(unused_assignments)]
pub unsafe extern "C" fn be_tls_init(isServerStart: bool) -> c_int {
    pg_func!(be_tls_init);
    let mut pg_hosts: *mut List = NIL;
    let mut line: *mut ListCell;
    let oldcxt: MemoryContext;
    let mut host_memcxt: MemoryContext = null_mut();
    let host_memcxt_cb: *mut MemoryContextCallback;
    let mut err_msg: *mut c_char = null_mut();
    let res: HostsFileLoadResult;
    let new_hosts: *mut hosts;
    let mut context: *mut SSL_CTX = null_mut();
    let mut ssl_ver_min: c_int = -1;
    let mut ssl_ver_max: c_int = -1;
    let mut host_cache: *mut host_cache_hash = null_mut();
    let mut nloaded: c_int = 0;

    /*
     * Since we don't know which host we're using until the ClientHello is
     * sent, ssl_loaded_verify_locations *always* starts out as false. The
     * only place it's set to true is in sni_clienthello_cb().
     */
    ssl_loaded_verify_locations = false;

    host_memcxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"hosts file parser context",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcxt = MemoryContextSwitchTo(host_memcxt);

    /* Allocate a tentative replacement for SSL_hosts. */
    new_hosts = palloc0_object::<hosts>();
    (*new_hosts).sni_enabled = ssl_sni;

    /*
     * Register a reset callback for the memory context which is responsible
     * for freeing OpenSSL managed allocations upon context deletion.  The
     * callback is allocated here to make sure it gets cleaned up along with
     * the memory context it's registered for.
     */
    host_memcxt_cb = palloc0_object::<MemoryContextCallback>();
    (*host_memcxt_cb).func = Some(host_context_cleanup_cb);
    (*host_memcxt_cb).arg = new_hosts as *mut c_void;
    MemoryContextRegisterResetCallback(host_memcxt, host_memcxt_cb);

    'error: {
        /*
         * If ssl_sni is enabled, attempt to load and parse TLS configuration from
         * the pg_hosts.conf file with the set of hosts returned as a list.  If
         * there are hosts configured they take precedence over the configuration
         * in postgresql.conf.  Make sure to allocate the parsed rows in their own
         * memory context so that we can delete them easily in case parsing fails.
         * If ssl_sni is disabled then set the state accordingly to make sure we
         * instead parse the config from postgresql.conf.
         *
         * The reason for not doing everything in this if-else conditional is that
         * we want to use the same processing of postgresql.conf for when ssl_sni
         * is off as well as when it's on but the hosts file is missing etc.  Thus
         * we set res to the state and continue with a new conditional instead of
         * duplicating logic and risk it diverging over time.
         */
        if ssl_sni {
            /*
             * The GUC check hook should have already blocked this but to be on
             * the safe side we double-check here.
             */
            #[cfg(not(HAVE_SSL_CTX_SET_CLIENT_HELLO_CB))]
            {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("ssl_sni is not supported with LibreSSL")
                );
                break 'error;
            }

            /* Attempt to load configuration from pg_hosts.conf */
            res = load_hosts(&raw mut pg_hosts, &raw mut err_msg);

            /*
             * pg_hosts.conf is not required to contain configuration, but if it
             * does we error out in case it fails to load rather than continue to
             * try the postgresql.conf configuration to avoid silently falling
             * back on an undesired configuration.
             */
            if res == HOSTSFILE_LOAD_FAILED {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "could not load file \"%s\": %s",
                        HostsFileName,
                        if !err_msg.is_null() {
                            err_msg as *const c_char
                        } else {
                            c"unknown error".as_ptr()
                        }
                    )
                );
                break 'error;
            }
        } else {
            res = HOSTSFILE_DISABLED;
        }

        /*
         * Loading and parsing the hosts file was successful, create configs for
         * each host entry and add to the list of hosts to be checked during
         * login.
         */
        if res == HOSTSFILE_LOAD_OK {
            Assert!(ssl_sni);

            foreach!(line, pg_hosts, {
                let host: *mut HostsLine = *lfirst(line) as *mut HostsLine;

                /*
                 * The hostname in the config will be set to NULL for the default
                 * host as well as in configs used for non-SNI connections.  Lists
                 * of hostnames in pg_hosts.conf are not allowed to contain the
                 * default '*' entry or a '/no_sni/' entry and this is checked
                 * during parsing.  Thus we can inspect the head of the hostnames
                 * list for these since they will never be anywhere else.
                 */
                if strcmp(*linitial((*host).hostnames) as *const c_char, c"*".as_ptr()) == 0 {
                    if !(*new_hosts).default_host.is_null() {
                        ereport!(
                            if isServerStart { FATAL } else { LOG },
                            errcode(ERRCODE_CONFIG_FILE_ERROR),
                            errmsg!("multiple default hosts specified"),
                            errcontext!(
                                "line %d of configuration file \"%s\"",
                                (*host).linenumber,
                                (*host).sourcefile
                            )
                        );
                        break 'error;
                    }

                    (*new_hosts).default_host = host;
                } else if strcmp(
                    *linitial((*host).hostnames) as *const c_char,
                    c"/no_sni/".as_ptr(),
                ) == 0
                {
                    if !(*new_hosts).no_sni.is_null() {
                        ereport!(
                            if isServerStart { FATAL } else { LOG },
                            errcode(ERRCODE_CONFIG_FILE_ERROR),
                            errmsg!("multiple no_sni hosts specified"),
                            errcontext!(
                                "line %d of configuration file \"%s\"",
                                (*host).linenumber,
                                (*host).sourcefile
                            )
                        );
                        break 'error;
                    }

                    (*new_hosts).no_sni = host;
                } else {
                    /* Check the hostnames for duplicates */
                    if host_cache.is_null() {
                        host_cache = host_cache_create(host_memcxt, 32, null_mut());
                    }

                    foreach_ptr!(c_char, hostname, hostname__state, (*host).hostnames, {
                        let entry: *mut HostCacheEntry;
                        let mut found: bool = false; /* set by host_cache_insert() */

                        entry = host_cache_insert(host_cache, hostname, &raw mut found);
                        if found {
                            ereport!(
                                if isServerStart { FATAL } else { LOG },
                                errcode(ERRCODE_CONFIG_FILE_ERROR),
                                errmsg!("multiple entries for host \"%s\" specified", hostname),
                                errcontext!(
                                    "line %d of configuration file \"%s\"",
                                    (*host).linenumber,
                                    (*host).sourcefile
                                )
                            );
                            break 'error;
                        } else {
                            (*entry).hostname = pstrdup(hostname);
                        }
                    });

                    /*
                     * At this point we know we have a configuration with a list
                     * of distinct 1..n hostnames for literal string matching with
                     * the SNI extension from the user.
                     */
                    (*new_hosts).sni = lappend((*new_hosts).sni, host as *mut c_void);
                }

                /*
                 * Create the SSL context only once the entry has been accepted
                 * and added to new_hosts, as the cleanup callback can only free
                 * contexts of entries it can reach from there.
                 *
                 * An EXEC_BACKEND child has no previous configuration to fall
                 * back on, so rather than leaving the backend without SSL for all
                 * hosts we keep a failed entry without a context.  Connections
                 * selecting it will fail the handshake.
                 */
                if init_host_context(host, isServerStart) {
                    /* bounded by the length of pg_hosts */
                    nloaded += 1;
                } else if !IsUnderPostmaster {
                    break 'error;
                }
            });

            if nloaded == 0 {
                break 'error;
            }
        }
        /*
         * If SNI is disabled, then we load configuration from postgresql.conf. If
         * SNI is enabled but the pg_hosts.conf file doesn't exist, or is empty,
         * then we also load the config from postgresql.conf.
         */
        else if res == HOSTSFILE_DISABLED || res == HOSTSFILE_EMPTY || res == HOSTSFILE_MISSING {
            let pgconf: *mut HostsLine = palloc0(size_of::<HostsLine>()) as *mut HostsLine;

            /* #ifdef USE_ASSERT_CHECKING */
            if ASSERT_CHECKING {
                if res == HOSTSFILE_DISABLED {
                    Assert!(!ssl_sni);
                }
            }

            /*
             * Copy the configuration from the GUC variables since they aren't
             * guaranteed to survive a failed reload.
             */
            (*pgconf).ssl_cert = pstrdup(ssl_cert_file);
            (*pgconf).ssl_key = pstrdup(ssl_key_file);
            (*pgconf).ssl_ca = pstrdup(ssl_ca_file);
            (*pgconf).ssl_passphrase_cmd = pstrdup(ssl_passphrase_command);
            (*pgconf).ssl_passphrase_reload = ssl_passphrase_command_supports_reload;

            if !init_host_context(pgconf, isServerStart) {
                break 'error;
            }

            /*
             * If postgresql.conf is used to configure SSL then by definition it
             * will be the default context as we don't have per-host config.
             */
            (*new_hosts).default_host = pgconf;
        }

        /*
         * Make sure we have at least one configuration loaded to use, without
         * that we cannot drive a connection so exit.
         */
        if (*new_hosts).sni == NIL
            && (*new_hosts).default_host.is_null()
            && (*new_hosts).no_sni.is_null()
        {
            ereport!(
                if isServerStart { FATAL } else { LOG },
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("no SSL configurations loaded"),
                /*- translator: The two %s contain filenames */
                errhint!(
                    "If ssl_sni is enabled then add configuration to file \"%s\", else file \"%s\".",
                    HostsFileName,
                    c"postgresql.conf".as_ptr()
                )
            );
            break 'error;
        }

        #[cfg(HAVE_SSL_CTX_SET_CLIENT_HELLO_CB)]
        {
            /*
             * Create a new SSL context into which we'll load all the configuration
             * settings.  If we fail partway through, we can avoid memory leakage by
             * freeing this context; we don't install it as active until the end.
             *
             * We use SSLv23_method() because it can negotiate use of the highest
             * mutually supported protocol version, while alternatives like
             * TLSv1_2_method() permit only one specific version.  Note that we don't
             * actually allow SSL v2 or v3, only TLS protocols (see below).
             */
            context = SSL_CTX_new(SSLv23_method());
            if context.is_null() {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errmsg!(
                        "could not create SSL context: %s",
                        SSLerrmessage(ERR_get_error())
                    )
                );
                break 'error;
            }
        }
        #[cfg(not(HAVE_SSL_CTX_SET_CLIENT_HELLO_CB))]
        {
            /*
             * If the client hello callback isn't supported we want to use the default
             * context as the one to drive the handshake so avoid creating a new one
             * and use the already existing default one instead.
             */
            context = (*(*new_hosts).default_host).ssl_ctx as *mut SSL_CTX;

            /*
             * Since we don't allocate a new SSL_CTX here like we do when SNI has been
             * enabled we need to bump the reference count on context to avoid double
             * free of the context when using the same cleanup logic across the cases.
             */
            SSL_CTX_up_ref(context);
        }

        /*
         * Disable OpenSSL's moving-write-buffer sanity check, because it causes
         * unnecessary failures in nonblocking send cases.
         */
        SSL_CTX_set_mode(context, SSL_MODE_ACCEPT_MOVING_WRITE_BUFFER as c_long);

        if ssl_min_protocol_version != 0 {
            ssl_ver_min = ssl_protocol_version_to_openssl(ssl_min_protocol_version);

            if ssl_ver_min == -1 {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    /*- translator: first %s is a GUC option name, second %s is its value */
                    errmsg!(
                        "\"%s\" setting \"%s\" not supported by this build",
                        c"ssl_min_protocol_version".as_ptr(),
                        GetConfigOption(c"ssl_min_protocol_version".as_ptr(), false, false)
                    )
                );
                break 'error;
            }

            if SSL_CTX_set_min_proto_version(context, ssl_ver_min as c_long) == 0 {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errmsg!("could not set minimum SSL protocol version")
                );
                break 'error;
            }
        }

        if ssl_max_protocol_version != 0 {
            ssl_ver_max = ssl_protocol_version_to_openssl(ssl_max_protocol_version);

            if ssl_ver_max == -1 {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    /*- translator: first %s is a GUC option name, second %s is its value */
                    errmsg!(
                        "\"%s\" setting \"%s\" not supported by this build",
                        c"ssl_max_protocol_version".as_ptr(),
                        GetConfigOption(c"ssl_max_protocol_version".as_ptr(), false, false)
                    )
                );
                break 'error;
            }

            if SSL_CTX_set_max_proto_version(context, ssl_ver_max as c_long) == 0 {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errmsg!("could not set maximum SSL protocol version")
                );
                break 'error;
            }
        }

        /* Check compatibility of min/max protocols */
        if ssl_min_protocol_version != 0 && ssl_max_protocol_version != 0 {
            /*
             * No need to check for invalid values (-1) for each protocol number
             * as the code above would have already generated an error.
             */
            if ssl_ver_min > ssl_ver_max {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("could not set SSL protocol version range"),
                    errdetail!(
                        "\"%s\" cannot be higher than \"%s\".",
                        c"ssl_min_protocol_version".as_ptr(),
                        c"ssl_max_protocol_version".as_ptr()
                    )
                );
                break 'error;
            }
        }

        /*
         * Disallow SSL session tickets. OpenSSL use both stateful and stateless
         * tickets for TLSv1.3, and stateless ticket for TLSv1.2. SSL_OP_NO_TICKET
         * is available since 0.9.8f but only turns off stateless tickets. In
         * order to turn off stateful tickets we need SSL_CTX_set_num_tickets,
         * which is available since OpenSSL 1.1.1.  LibreSSL 3.5.4 (from OpenBSD
         * 7.1) introduced this API for compatibility, but doesn't support session
         * tickets at all so it's a no-op there.
         */
        #[cfg(HAVE_SSL_CTX_SET_NUM_TICKETS)]
        SSL_CTX_set_num_tickets(context, 0);
        SSL_CTX_set_options(context, SSL_OP_NO_TICKET as uint64);

        /* disallow SSL session caching, too */
        SSL_CTX_set_session_cache_mode(context, SSL_SESS_CACHE_OFF as c_long);

        /* disallow SSL compression */
        SSL_CTX_set_options(context, SSL_OP_NO_COMPRESSION as uint64);

        /*
         * Disallow SSL renegotiation.  This concerns only TLSv1.2 and older
         * protocol versions, as TLSv1.3 has no support for renegotiation.
         * SSL_OP_NO_RENEGOTIATION is available in OpenSSL since 1.1.0h (via a
         * backport from 1.1.1). SSL_OP_NO_CLIENT_RENEGOTIATION is available in
         * LibreSSL since 2.5.1 disallowing all client-initiated renegotiation
         * (this is usually on by default).
         */
        #[cfg(SSL_OP_NO_RENEGOTIATION)]
        SSL_CTX_set_options(context, SSL_OP_NO_RENEGOTIATION as uint64);
        #[cfg(SSL_OP_NO_CLIENT_RENEGOTIATION)]
        SSL_CTX_set_options(context, SSL_OP_NO_CLIENT_RENEGOTIATION as uint64);

        /* set up ephemeral DH and ECDH keys */
        if !initialize_dh(context, isServerStart) {
            break 'error;
        }
        if !initialize_ecdh(context, isServerStart) {
            break 'error;
        }

        /* set up the allowed cipher list for TLSv1.2 and below */
        if SSL_CTX_set_cipher_list(context, SSLCipherList) != 1 {
            ereport!(
                if isServerStart { FATAL } else { LOG },
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!("could not set the TLSv1.2 cipher list (no valid ciphers available)")
            );
            break 'error;
        }

        /*
         * Set up the allowed cipher suites for TLSv1.3. If the GUC is an empty
         * string we leave the allowed suites to be the OpenSSL default value.
         */
        if *SSLCipherSuites.offset(0) != 0 {
            /* set up the allowed cipher suites */
            if SSL_CTX_set_ciphersuites(context, SSLCipherSuites) != 1 {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("could not set the TLSv1.3 cipher suites (no valid ciphers available)")
                );
                break 'error;
            }
        }

        /* Let server choose order */
        if SSLPreferServerCiphers {
            SSL_CTX_set_options(context, SSL_OP_CIPHER_SERVER_PREFERENCE as uint64);
        }

        /*
         * Success!  Replace any existing SSL_context and host configurations.
         */
        if !SSL_context.is_null() {
            SSL_CTX_free(SSL_context);
            SSL_context = null_mut();
        }

        MemoryContextSwitchTo(oldcxt);

        if !SSL_hosts_memcxt.is_null() {
            MemoryContextDelete(SSL_hosts_memcxt);
        }

        SSL_hosts_memcxt = host_memcxt;
        SSL_hosts = new_hosts;
        SSL_context = context;

        return 0;
    }

    /* error: */

    /*
     * Clean up by releasing working SSL contexts as well as allocations
     * performed during parsing.  Since all our allocations are done in a
     * local memory context all we need to do is delete it.
     */
    if !context.is_null() {
        SSL_CTX_free(context);
    }

    /*
     * If the initialization failed, and the ssl_sni setting was changed, we
     * issue a WARNING to indicate that the ssl_sni setting won't match the
     * SSL configuration in use.
     */
    if !SSL_context.is_null() && !SSL_hosts.is_null() && (*SSL_hosts).sni_enabled != ssl_sni {
        ereport!(
            WARNING,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            if (*SSL_hosts).sni_enabled {
                errmsg!("SSL configuration not reloaded, SNI remains on")
            } else {
                errmsg!("SSL configuration not reloaded, SNI remains off")
            },
            errdetail!(
                "The SSL configuration failed to reload; the previous configuration and SNI state will remain active."
            )
        );
    }

    MemoryContextSwitchTo(oldcxt);
    MemoryContextDelete(host_memcxt);
    -1
}

/*
 * host_context_cleanup_cb
 *
 * Memory context reset callback for clearing OpenSSL managed resources when
 * hosts are reloaded and the previous set of configured hosts are freed. As
 * all hosts are allocated in a single context we don't need to free each host
 * individually, just resources managed by OpenSSL.
 */
unsafe extern "C" fn host_context_cleanup_cb(arg: *mut c_void) {
    let hosts: *mut hosts = arg as *mut hosts;

    foreach_ptr!(HostsLine, host, host__state, (*hosts).sni, {
        if !(*host).ssl_ctx.is_null() {
            SSL_CTX_free((*host).ssl_ctx as *mut SSL_CTX);
        }
    });

    if !(*hosts).no_sni.is_null() && !(*(*hosts).no_sni).ssl_ctx.is_null() {
        SSL_CTX_free((*(*hosts).no_sni).ssl_ctx as *mut SSL_CTX);
    }

    if !(*hosts).default_host.is_null() && !(*(*hosts).default_host).ssl_ctx.is_null() {
        SSL_CTX_free((*(*hosts).default_host).ssl_ctx as *mut SSL_CTX);
    }
}

#[allow(unpredictable_function_pointer_comparisons)]
unsafe fn init_host_context(host: *mut HostsLine, isServerStart: bool) -> bool {
    pg_func!(init_host_context);
    let ctx: *mut SSL_CTX = SSL_CTX_new(SSLv23_method());
    static mut init_warned: bool = false;

    'error: {
        if ctx.is_null() {
            ereport!(
                if isServerStart { FATAL } else { LOG },
                errmsg!(
                    "could not create SSL context: %s",
                    SSLerrmessage(ERR_get_error())
                )
            );
            break 'error;
        }

        /*
         * Call init hook (usually to set password callback) in case SNI hasn't
         * been enabled. If SNI is enabled the hook won't operate on the actual
         * TLS context used so it cannot function properly; we warn if one has
         * been installed.
         *
         * If SNI is enabled, we set password callback based what was configured.
         */
        if !ssl_sni {
            openssl_tls_init_hook.unwrap_unchecked()(ctx, isServerStart);
        } else {
            /*
             * The C compares the hook with the address of the static function
             * default_openssl_tls_init, which no other function of this crate
             * shares (RULES.md, section 3; the allow is on the function).
             */
            if openssl_tls_init_hook
                != Some(default_openssl_tls_init as unsafe extern "C" fn(*mut SSL_CTX, bool))
                && !init_warned
            {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!("SNI is enabled; installed TLS init hook will be ignored"),
                    /*- translator: first %s is a GUC, second %s contains a filename */
                    errhint!(
                        "TLS init hooks are incompatible with SNI. \
                         Set \"%s\" to \"off\" to make use of the hook \
                         that is currently installed, or remove the hook \
                         and use per-host passphrase commands in \"%s\".",
                        c"ssl_sni".as_ptr(),
                        HostsFileName
                    )
                );
                init_warned = true;
            }

            /*
             * Set up the password callback, if configured.
             */
            if isServerStart {
                if !(*host).ssl_passphrase_cmd.is_null()
                    && *(*host).ssl_passphrase_cmd.offset(0) != 0
                {
                    SSL_CTX_set_default_passwd_cb(ctx, Some(ssl_external_passwd_cb));
                    SSL_CTX_set_default_passwd_cb_userdata(
                        ctx,
                        (*host).ssl_passphrase_cmd as *mut c_void,
                    );
                }
            } else {
                /*
                 * If ssl_passphrase_reload is true then ssl_passphrase_cmd cannot
                 * be NULL due to their parsing order, but just in case and to
                 * self-document the code we replicate the nullness checks.
                 */
                if (*host).ssl_passphrase_reload
                    && (!(*host).ssl_passphrase_cmd.is_null()
                        && *(*host).ssl_passphrase_cmd.offset(0) != 0)
                {
                    SSL_CTX_set_default_passwd_cb(ctx, Some(ssl_external_passwd_cb));
                    SSL_CTX_set_default_passwd_cb_userdata(
                        ctx,
                        (*host).ssl_passphrase_cmd as *mut c_void,
                    );
                } else {
                    /*
                     * If reloading and no external command is configured,
                     * override OpenSSL's default handling of passphrase-protected
                     * files, because we don't want to prompt for a passphrase in
                     * an already-running server.
                     */
                    SSL_CTX_set_default_passwd_cb(ctx, Some(dummy_ssl_passwd_cb));
                }
            }
        }

        /*
         * Load and verify server's certificate and private key
         */
        if SSL_CTX_use_certificate_chain_file(ctx, (*host).ssl_cert) != 1 {
            ereport!(
                if isServerStart { FATAL } else { LOG },
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "could not load server certificate file \"%s\": %s",
                    (*host).ssl_cert,
                    SSLerrmessage(ERR_get_error())
                )
            );
            break 'error;
        }

        if !check_ssl_key_file_permissions((*host).ssl_key, isServerStart) {
            break 'error;
        }

        /* used by the callback */
        ssl_is_server_start = isServerStart;

        /*
         * OK, try to load the private key file.
         */
        dummy_ssl_passwd_cb_called = false;

        if SSL_CTX_use_PrivateKey_file(ctx, (*host).ssl_key, SSL_FILETYPE_PEM) != 1 {
            if dummy_ssl_passwd_cb_called {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "private key file \"%s\" cannot be reloaded because it requires a passphrase",
                        (*host).ssl_key
                    )
                );
            } else {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "could not load private key file \"%s\": %s",
                        (*host).ssl_key,
                        SSLerrmessage(ERR_get_error())
                    )
                );
            }
            break 'error;
        }

        if SSL_CTX_check_private_key(ctx) != 1 {
            ereport!(
                if isServerStart { FATAL } else { LOG },
                errcode(ERRCODE_CONFIG_FILE_ERROR),
                errmsg!(
                    "check of private key failed: %s",
                    SSLerrmessage(ERR_get_error())
                )
            );
            break 'error;
        }

        /*
         * Load CA store, so we can verify client certificates if needed.
         */
        if !(*host).ssl_ca.is_null() && *(*host).ssl_ca.offset(0) != 0 {
            let root_cert_list: *mut stack_st_X509_NAME;

            if SSL_CTX_load_verify_locations(ctx, (*host).ssl_ca, null()) != 1 || {
                root_cert_list = SSL_load_client_CA_file((*host).ssl_ca);
                root_cert_list.is_null()
            } {
                ereport!(
                    if isServerStart { FATAL } else { LOG },
                    errcode(ERRCODE_CONFIG_FILE_ERROR),
                    errmsg!(
                        "could not load root certificate file \"%s\": %s",
                        (*host).ssl_ca,
                        SSLerrmessage(ERR_get_error())
                    )
                );
                break 'error;
            }

            /*
             * Tell OpenSSL to send the list of root certs we trust to clients in
             * CertificateRequests.  This lets a client with a keystore select the
             * appropriate client certificate to send to us.  Also, this ensures
             * that the SSL context will "own" the root_cert_list and remember to
             * free it when no longer needed.
             */
            SSL_CTX_set_client_CA_list(ctx, root_cert_list);
        }

        /*----------
         * Load the Certificate Revocation List (CRL).
         * http://searchsecurity.techtarget.com/sDefinition/0,,sid14_gci803160,00.html
         *----------
         */
        if *ssl_crl_file.offset(0) != 0 || *ssl_crl_dir.offset(0) != 0 {
            let cvstore: *mut X509_STORE = SSL_CTX_get_cert_store(ctx);

            if !cvstore.is_null() {
                /* Set the flags to check against the complete CRL chain */
                if X509_STORE_load_locations(
                    cvstore,
                    if *ssl_crl_file.offset(0) != 0 {
                        ssl_crl_file as *const c_char
                    } else {
                        null()
                    },
                    if *ssl_crl_dir.offset(0) != 0 {
                        ssl_crl_dir as *const c_char
                    } else {
                        null()
                    },
                ) == 1
                {
                    /* int flags converted to unsigned long */
                    X509_STORE_set_flags(
                        cvstore,
                        (X509_V_FLAG_CRL_CHECK | X509_V_FLAG_CRL_CHECK_ALL) as c_ulong,
                    );
                } else if *ssl_crl_dir.offset(0) == 0 {
                    ereport!(
                        if isServerStart { FATAL } else { LOG },
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!(
                            "could not load SSL certificate revocation list file \"%s\": %s",
                            ssl_crl_file,
                            SSLerrmessage(ERR_get_error())
                        )
                    );
                    break 'error;
                } else if *ssl_crl_file.offset(0) == 0 {
                    ereport!(
                        if isServerStart { FATAL } else { LOG },
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!(
                            "could not load SSL certificate revocation list directory \"%s\": %s",
                            ssl_crl_dir,
                            SSLerrmessage(ERR_get_error())
                        )
                    );
                    break 'error;
                } else {
                    ereport!(
                        if isServerStart { FATAL } else { LOG },
                        errcode(ERRCODE_CONFIG_FILE_ERROR),
                        errmsg!(
                            "could not load SSL certificate revocation list file \"%s\" or directory \"%s\": %s",
                            ssl_crl_file,
                            ssl_crl_dir,
                            SSLerrmessage(ERR_get_error())
                        )
                    );
                    break 'error;
                }
            }
        }

        (*host).ssl_ctx = ctx as *mut c_void;
        return true;
    }

    /* error: */
    if !ctx.is_null() {
        SSL_CTX_free(ctx);
    }
    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_destroy() {
    if !SSL_context.is_null() {
        SSL_CTX_free(SSL_context);
    }
    SSL_context = null_mut();
    ssl_loaded_verify_locations = false;

    if !SSL_hosts_memcxt.is_null() {
        MemoryContextDelete(SSL_hosts_memcxt);
        SSL_hosts_memcxt = null_mut();
        SSL_hosts = null_mut();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_open_server(port: *mut Port) -> c_int {
    pg_func!(be_tls_open_server);
    let mut r: c_int;
    let mut err: c_int;
    let mut waitfor: c_int;
    let mut ecode: c_ulong;
    let give_proto_hint: bool;
    static mut err_context: CallbackErr = CallbackErr {
        cert_errdetail: null_mut(),
    };

    Assert!((*port).ssl.is_null());
    Assert!((*port).peer.is_null());

    if SSL_context.is_null() {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("could not initialize SSL connection: SSL context not set up")
        );
        return -1;
    }

    /* set up debugging/info callback */
    SSL_CTX_set_info_callback(SSL_context, Some(info_cb));

    /* enable ALPN */
    SSL_CTX_set_alpn_select_cb(SSL_context, Some(alpn_cb), port as *mut c_void);

    (*port).ssl = SSL_new(SSL_context);
    if (*port).ssl.is_null() {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "could not initialize SSL connection: %s",
                SSLerrmessage(ERR_get_error())
            )
        );
        return -1;
    }
    if ssl_set_port_bio(port) == 0 {
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!(
                "could not set SSL socket: %s",
                SSLerrmessage(ERR_get_error())
            )
        );
        return -1;
    }

    /*
     * If the underlying TLS library supports the client hello callback we use
     * that in order to support host based configuration using the SNI TLS
     * extension.  If the user has disabled SNI via the ssl_sni GUC we still
     * make use of the callback in order to have consistent handling of
     * OpenSSL contexts, except in that case the callback will install the
     * default configuration regardless of the hostname sent by the user in
     * the handshake.
     *
     * In case the TLS library does not support the client hello callback, as
     * of this writing LibreSSL does not, we need to install the client cert
     * verification callback here (if the user configured a CA) since we
     * cannot use the OpenSSL context update functionality.
     */
    #[cfg(HAVE_SSL_CTX_SET_CLIENT_HELLO_CB)]
    SSL_CTX_set_client_hello_cb(SSL_context, Some(sni_clienthello_cb), null_mut());
    #[cfg(not(HAVE_SSL_CTX_SET_CLIENT_HELLO_CB))]
    if !(*(*SSL_hosts).default_host).ssl_ca.is_null()
        && *(*(*SSL_hosts).default_host).ssl_ca.offset(0) != 0
    {
        /*
         * Always ask for SSL client cert, but don't fail if it's not
         * presented.  We might fail such connections later, depending on what
         * we find in pg_hba.conf.
         */
        SSL_set_verify(
            (*port).ssl,
            SSL_VERIFY_PEER | SSL_VERIFY_CLIENT_ONCE,
            Some(verify_cb),
        );

        ssl_loaded_verify_locations = true;
    }

    err_context.cert_errdetail = null_mut();
    SSL_set_ex_data((*port).ssl, 0, (&raw mut err_context) as *mut c_void);

    (*port).ssl_in_use = true;

    /* aloop: */
    loop {
        /*
         * Prepare to call SSL_get_error() by clearing thread's OpenSSL error
         * queue.  In general, the current thread's error queue must be empty
         * before the TLS/SSL I/O operation is attempted, or SSL_get_error() will
         * not work reliably.  An extension may have failed to clear the
         * per-thread error queue following another call to an OpenSSL I/O
         * routine.
         */
        *errno() = 0;
        ERR_clear_error();
        r = SSL_accept((*port).ssl);
        if r <= 0 {
            err = SSL_get_error((*port).ssl, r);

            /*
             * Other clients of OpenSSL in the backend may fail to call
             * ERR_get_error(), but we always do, so as to not cause problems for
             * OpenSSL clients that don't call ERR_clear_error() defensively.  Be
             * sure that this happens by calling now. SSL_get_error() relies on
             * the OpenSSL per-thread error queue being intact, so this is the
             * earliest possible point ERR_get_error() may be called.
             */
            ecode = ERR_get_error();
            match err {
                SSL_ERROR_WANT_READ | SSL_ERROR_WANT_WRITE => {
                    /* not allowed during connection establishment */
                    Assert!(!(*port).noblock);

                    /*
                     * No need to care about timeouts/interrupts here. At this
                     * point authentication_timeout still employs
                     * StartupPacketTimeoutHandler() which directly exits.
                     */
                    if err == SSL_ERROR_WANT_READ {
                        waitfor = WL_SOCKET_READABLE | WL_EXIT_ON_PM_DEATH;
                    } else {
                        waitfor = WL_SOCKET_WRITEABLE | WL_EXIT_ON_PM_DEATH;
                    }

                    WaitLatchOrSocket(
                        null_mut(),
                        waitfor,
                        (*port).sock,
                        0,
                        WAIT_EVENT_SSL_OPEN_SERVER as uint32,
                    );
                    continue; /* goto aloop */
                }
                SSL_ERROR_SYSCALL => {
                    if r < 0 && *errno() != 0 {
                        ereport!(
                            COMMERROR,
                            errcode_for_socket_access(),
                            errmsg!("could not accept SSL connection: %m")
                        );
                    } else {
                        ereport!(
                            COMMERROR,
                            errcode(ERRCODE_PROTOCOL_VIOLATION),
                            errmsg!("could not accept SSL connection: EOF detected")
                        );
                    }
                }
                SSL_ERROR_SSL => {
                    /*
                     * The C's case labels share one body; here each arm
                     * repeats it, the two under #ifdef as cfg'd arms.
                     */
                    match ERR_GET_REASON(ecode) {
                        /*
                         * UNSUPPORTED_PROTOCOL, WRONG_VERSION_NUMBER, and
                         * TLSV1_ALERT_PROTOCOL_VERSION have been observed
                         * when trying to communicate with an old OpenSSL
                         * library, or when the client and server specify
                         * disjoint protocol ranges.  NO_PROTOCOLS_AVAILABLE
                         * occurs if there's a local misconfiguration (which
                         * can happen despite our checks, if openssl.cnf
                         * injects a limit we didn't account for).  It's not
                         * very clear what would make OpenSSL return the other
                         * codes listed here, but a hint about protocol
                         * versions seems like it's appropriate for all.
                         */
                        SSL_R_NO_PROTOCOLS_AVAILABLE
                        | SSL_R_UNSUPPORTED_PROTOCOL
                        | SSL_R_BAD_PROTOCOL_VERSION_NUMBER
                        | SSL_R_UNKNOWN_PROTOCOL
                        | SSL_R_UNKNOWN_SSL_VERSION
                        | SSL_R_UNSUPPORTED_SSL_VERSION
                        | SSL_R_WRONG_SSL_VERSION
                        | SSL_R_WRONG_VERSION_NUMBER
                        | SSL_R_TLSV1_ALERT_PROTOCOL_VERSION => {
                            give_proto_hint = true;
                        }
                        #[cfg(SSL_R_VERSION_TOO_HIGH)]
                        SSL_R_VERSION_TOO_HIGH => {
                            give_proto_hint = true;
                        }
                        #[cfg(SSL_R_VERSION_TOO_LOW)]
                        SSL_R_VERSION_TOO_LOW => {
                            give_proto_hint = true;
                        }
                        _ => {
                            give_proto_hint = false;
                        }
                    }
                    ereport!(
                        COMMERROR,
                        errcode(ERRCODE_PROTOCOL_VIOLATION),
                        errmsg!("could not accept SSL connection: %s", SSLerrmessage(ecode)),
                        if !err_context.cert_errdetail.is_null() {
                            errdetail_internal!("%s", err_context.cert_errdetail)
                        } else {
                            0
                        },
                        if give_proto_hint {
                            errhint!(
                                "This may indicate that the client does not support any SSL protocol version between %s and %s.",
                                if ssl_min_protocol_version != 0 {
                                    ssl_protocol_version_to_string(ssl_min_protocol_version)
                                } else {
                                    MIN_OPENSSL_TLS_VERSION.as_ptr()
                                },
                                if ssl_max_protocol_version != 0 {
                                    ssl_protocol_version_to_string(ssl_max_protocol_version)
                                } else {
                                    MAX_OPENSSL_TLS_VERSION.as_ptr()
                                }
                            )
                        } else {
                            0
                        }
                    );
                    if !err_context.cert_errdetail.is_null() {
                        pfree(err_context.cert_errdetail as *mut c_void);
                    }
                }
                SSL_ERROR_ZERO_RETURN => {
                    ereport!(
                        COMMERROR,
                        errcode(ERRCODE_PROTOCOL_VIOLATION),
                        errmsg!("could not accept SSL connection: EOF detected")
                    );
                }
                _ => {
                    ereport!(
                        COMMERROR,
                        errcode(ERRCODE_PROTOCOL_VIOLATION),
                        errmsg!("unrecognized SSL error code: %d", err)
                    );
                }
            }
            return -1;
        }
        break;
    }

    /* Get the protocol selected by ALPN */
    (*port).alpn_used = false;
    {
        let mut selected: *const c_uchar = null(); /* set by SSL_get0_alpn_selected() */
        let mut len: c_uint = 0; /* set by SSL_get0_alpn_selected() */

        SSL_get0_alpn_selected((*port).ssl, &raw mut selected, &raw mut len);

        /* If ALPN is used, check that we negotiated the expected protocol */
        if !selected.is_null() {
            /* unsigned int compared with size_t, in size_t */
            if len as usize == strlen(PG_ALPN_PROTOCOL.as_ptr())
                && memcmp(
                    selected as *const c_void,
                    PG_ALPN_PROTOCOL.as_ptr() as *const c_void,
                    strlen(PG_ALPN_PROTOCOL.as_ptr()),
                ) == 0
            {
                (*port).alpn_used = true;
            } else {
                /* shouldn't happen */
                ereport!(
                    COMMERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("received SSL connection request with unexpected ALPN protocol")
                );
            }
        }
    }

    /* Get client certificate, if available. */
    (*port).peer = SSL_get_peer_certificate((*port).ssl);

    /* and extract the Common Name and Distinguished Name from it. */
    (*port).peer_cn = null_mut();
    (*port).peer_dn = null_mut();
    (*port).peer_cert_valid = false;
    if !(*port).peer.is_null() {
        let mut len: c_int;
        let x509name: *const X509_NAME = X509_get_subject_name((*port).peer);
        let peer_dn: *mut c_char;
        #[allow(unused_assignments)]
        let mut bio: *mut BIO = null_mut();
        let mut bio_buf: *mut BUF_MEM = null_mut();

        /* unconstify(X509_NAME *, x509name) */
        len = X509_NAME_get_text_by_NID(x509name as *mut X509_NAME, NID_commonName, null_mut(), 0);
        if len != -1 {
            let peer_cn: *mut c_char;

            /* len + 1 in int, converted to Size; len comes from the certificate */
            peer_cn =
                MemoryContextAlloc(TopMemoryContext, len.wrapping_add(1) as Size) as *mut c_char;
            r = X509_NAME_get_text_by_NID(
                x509name as *mut X509_NAME,
                NID_commonName,
                peer_cn,
                len.wrapping_add(1),
            );
            *peer_cn.offset(len as isize) = 0;
            if r != len {
                /* shouldn't happen */
                pfree(peer_cn as *mut c_void);
                return -1;
            }

            /*
             * Reject embedded NULLs in certificate common name to prevent
             * attacks like CVE-2009-4034.
             */
            /* int compared with size_t, in size_t */
            if len as usize != strlen(peer_cn) {
                ereport!(
                    COMMERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("SSL certificate's common name contains embedded null")
                );
                pfree(peer_cn as *mut c_void);
                return -1;
            }

            (*port).peer_cn = peer_cn;
        }

        bio = BIO_new(BIO_s_mem());
        if bio.is_null() {
            if !(*port).peer_cn.is_null() {
                pfree((*port).peer_cn as *mut c_void);
                (*port).peer_cn = null_mut();
            }
            return -1;
        }

        /*
         * RFC2253 is the closest thing to an accepted standard format for
         * DNs. We have documented how to produce this format from a
         * certificate. It uses commas instead of slashes for delimiters,
         * which make regular expression matching a bit easier. Also note that
         * it prints the Subject fields in reverse order.
         */
        /* XN_FLAG_RFC2253 is an int, converted to unsigned long */
        if X509_NAME_print_ex(bio, x509name, 0, XN_FLAG_RFC2253 as c_ulong) == -1
            || BIO_get_mem_ptr(bio, &raw mut bio_buf) <= 0
        {
            BIO_free(bio);
            if !(*port).peer_cn.is_null() {
                pfree((*port).peer_cn as *mut c_void);
                (*port).peer_cn = null_mut();
            }
            return -1;
        }
        /* bio_buf->length + 1 in size_t; the length comes from the certificate */
        peer_dn =
            MemoryContextAlloc(TopMemoryContext, (*bio_buf).length.wrapping_add(1)) as *mut c_char;
        memcpy(
            peer_dn as *mut c_void,
            (*bio_buf).data as *const c_void,
            (*bio_buf).length,
        );
        len = (*bio_buf).length as c_int;
        BIO_free(bio);
        *peer_dn.offset(len as isize) = 0;
        /* int compared with size_t, in size_t */
        if len as usize != strlen(peer_dn) {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("SSL certificate's distinguished name contains embedded null")
            );
            pfree(peer_dn as *mut c_void);
            if !(*port).peer_cn.is_null() {
                pfree((*port).peer_cn as *mut c_void);
                (*port).peer_cn = null_mut();
            }
            return -1;
        }

        (*port).peer_dn = peer_dn;

        (*port).peer_cert_valid = true;
    }

    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_close(port: *mut Port) {
    if !(*port).ssl.is_null() {
        SSL_shutdown((*port).ssl);
        SSL_free((*port).ssl);
        (*port).ssl = null_mut();
        (*port).ssl_in_use = false;
    }

    if !(*port).peer.is_null() {
        X509_free((*port).peer);
        (*port).peer = null_mut();
    }

    if !(*port).peer_cn.is_null() {
        pfree((*port).peer_cn as *mut c_void);
        (*port).peer_cn = null_mut();
    }

    if !(*port).peer_dn.is_null() {
        pfree((*port).peer_dn as *mut c_void);
        (*port).peer_dn = null_mut();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_read(
    port: *mut Port,
    ptr: *mut c_void,
    len: usize,
    waitfor: *mut c_int,
) -> isize {
    pg_func!(be_tls_read);
    let mut n: isize;
    let err: c_int;
    let ecode: c_ulong;

    *errno() = 0;
    ERR_clear_error();
    /* len converted to int; the int result to ssize_t */
    n = SSL_read((*port).ssl, ptr, len as c_int) as isize;
    /* n converted to int */
    err = SSL_get_error((*port).ssl, n as c_int);
    ecode = if err != SSL_ERROR_NONE || n < 0 {
        ERR_get_error()
    } else {
        0
    };
    match err {
        SSL_ERROR_NONE => { /* a-ok */ }
        SSL_ERROR_WANT_READ => {
            *waitfor = WL_SOCKET_READABLE;
            *errno() = EWOULDBLOCK;
            n = -1;
        }
        SSL_ERROR_WANT_WRITE => {
            *waitfor = WL_SOCKET_WRITEABLE;
            *errno() = EWOULDBLOCK;
            n = -1;
        }
        SSL_ERROR_SYSCALL => {
            /* leave it to caller to ereport the value of errno */
            if n != -1 || *errno() == 0 {
                *errno() = ECONNRESET;
                n = -1;
            }
        }
        SSL_ERROR_SSL => {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("SSL error: %s", SSLerrmessage(ecode))
            );
            *errno() = ECONNRESET;
            n = -1;
        }
        SSL_ERROR_ZERO_RETURN => {
            /* connection was cleanly shut down by peer */
            n = 0;
        }
        _ => {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("unrecognized SSL error code: %d", err)
            );
            *errno() = ECONNRESET;
            n = -1;
        }
    }

    n
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_write(
    port: *mut Port,
    ptr: *const c_void,
    len: usize,
    waitfor: *mut c_int,
) -> isize {
    pg_func!(be_tls_write);
    let mut n: isize;
    let err: c_int;
    let ecode: c_ulong;

    *errno() = 0;
    ERR_clear_error();
    /* len converted to int; the int result to ssize_t */
    n = SSL_write((*port).ssl, ptr, len as c_int) as isize;
    /* n converted to int */
    err = SSL_get_error((*port).ssl, n as c_int);
    ecode = if err != SSL_ERROR_NONE || n < 0 {
        ERR_get_error()
    } else {
        0
    };
    match err {
        SSL_ERROR_NONE => { /* a-ok */ }
        SSL_ERROR_WANT_READ => {
            *waitfor = WL_SOCKET_READABLE;
            *errno() = EWOULDBLOCK;
            n = -1;
        }
        SSL_ERROR_WANT_WRITE => {
            *waitfor = WL_SOCKET_WRITEABLE;
            *errno() = EWOULDBLOCK;
            n = -1;
        }
        SSL_ERROR_SYSCALL => {
            /*
             * Leave it to caller to ereport the value of errno.  However, if
             * errno is still zero then assume it's a read EOF situation, and
             * report ECONNRESET.  (This seems possible because SSL_write can
             * also do reads.)
             */
            if n != -1 || *errno() == 0 {
                *errno() = ECONNRESET;
                n = -1;
            }
        }
        SSL_ERROR_SSL => {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("SSL error: %s", SSLerrmessage(ecode))
            );
            *errno() = ECONNRESET;
            n = -1;
        }
        SSL_ERROR_ZERO_RETURN => {
            /*
             * the SSL connection was closed, leave it to the caller to
             * ereport it
             */
            *errno() = ECONNRESET;
            n = -1;
        }
        _ => {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("unrecognized SSL error code: %d", err)
            );
            *errno() = ECONNRESET;
            n = -1;
        }
    }

    n
}

/* ------------------------------------------------------------ */
/*						Internal functions						*/
/* ------------------------------------------------------------ */

/*
 * Private substitute BIO: this does the sending and receiving using send() and
 * recv() instead. This is so that we can enable and disable interrupts
 * just while calling recv(). We cannot have interrupts occurring while
 * the bulk of OpenSSL runs, because it uses malloc() and possibly other
 * non-reentrant libc facilities. We also need to call send() and recv()
 * directly so it gets passed through the socket/signals layer on Win32.
 *
 * These functions are closely modelled on the standard socket BIO in OpenSSL;
 * see sock_read() and sock_write() in OpenSSL's crypto/bio/bss_sock.c.
 */

static mut port_bio_method_ptr: *mut BIO_METHOD = null_mut();

#[allow(unused_assignments)]
unsafe extern "C" fn port_bio_read(h: *mut BIO, buf: *mut c_char, size: c_int) -> c_int {
    let mut res: c_int = 0;
    let port: *mut Port = BIO_get_data(h) as *mut Port;

    if !buf.is_null() {
        /* size converted to size_t; the ssize_t result to int */
        res = secure_raw_read(port, buf as *mut c_void, size as usize) as c_int;
        BIO_clear_retry_flags(h);
        (*port).last_read_was_eof = res == 0;
        if res <= 0 {
            /* If we were interrupted, tell caller to retry */
            if *errno() == EINTR || *errno() == EWOULDBLOCK || *errno() == EAGAIN {
                BIO_set_retry_read(h);
            }
        }
    }

    res
}

#[allow(unused_assignments)]
unsafe extern "C" fn port_bio_write(h: *mut BIO, buf: *const c_char, size: c_int) -> c_int {
    let mut res: c_int = 0;

    /* size converted to size_t; the ssize_t result to int */
    res = secure_raw_write(
        BIO_get_data(h) as *mut Port,
        buf as *const c_void,
        size as usize,
    ) as c_int;
    BIO_clear_retry_flags(h);
    if res <= 0 {
        /* If we were interrupted, tell caller to retry */
        if *errno() == EINTR || *errno() == EWOULDBLOCK || *errno() == EAGAIN {
            BIO_set_retry_write(h);
        }
    }

    res
}

#[allow(unused_variables)]
unsafe extern "C" fn port_bio_ctrl(
    h: *mut BIO,
    cmd: c_int,
    num: c_long,
    ptr: *mut c_void,
) -> c_long {
    let res: c_long;
    let port: *mut Port = BIO_get_data(h) as *mut Port;

    match cmd {
        BIO_CTRL_EOF => {
            /*
             * This should not be needed. port_bio_read already has a way to
             * signal EOF to OpenSSL. However, OpenSSL made an undocumented,
             * backwards-incompatible change and now expects EOF via BIO_ctrl.
             * See https://github.com/openssl/openssl/issues/8208
             */
            res = (*port).last_read_was_eof as c_long;
        }
        BIO_CTRL_FLUSH => {
            /* libssl expects all BIOs to support BIO_flush. */
            res = 1;
        }
        _ => {
            res = 0;
        }
    }

    res
}

unsafe fn port_bio_method() -> *mut BIO_METHOD {
    if port_bio_method_ptr.is_null() {
        let mut my_bio_index: c_int;

        my_bio_index = BIO_get_new_index();
        if my_bio_index == -1 {
            return null_mut();
        }
        my_bio_index |= BIO_TYPE_SOURCE_SINK;
        port_bio_method_ptr = BIO_meth_new(my_bio_index, c"PostgreSQL backend socket".as_ptr());
        if port_bio_method_ptr.is_null() {
            return null_mut();
        }
        if BIO_meth_set_write(port_bio_method_ptr, Some(port_bio_write)) == 0
            || BIO_meth_set_read(port_bio_method_ptr, Some(port_bio_read)) == 0
            || BIO_meth_set_ctrl(port_bio_method_ptr, Some(port_bio_ctrl)) == 0
        {
            BIO_meth_free(port_bio_method_ptr);
            port_bio_method_ptr = null_mut();
            return null_mut();
        }
    }
    port_bio_method_ptr
}

unsafe fn ssl_set_port_bio(port: *mut Port) -> c_int {
    let bio: *mut BIO;
    let bio_method: *mut BIO_METHOD;

    bio_method = port_bio_method();
    if bio_method.is_null() {
        return 0;
    }

    bio = BIO_new(bio_method);
    if bio.is_null() {
        return 0;
    }

    BIO_set_data(bio, port as *mut c_void);
    BIO_set_init(bio, 1);

    SSL_set_bio((*port).ssl, bio, bio);
    1
}

/*
 *	Load precomputed DH parameters.
 *
 *	To prevent "downgrade" attacks, we perform a number of checks
 *	to verify that the DBA-generated DH parameters file contains
 *	what we expect it to contain.
 */
#[allow(unused_assignments)]
unsafe fn load_dh_file(filename: *mut c_char, isServerStart: bool) -> *mut DH {
    pg_func!(load_dh_file);
    let fp: *mut FILE;
    let mut dh: *mut DH = null_mut();
    let mut codes: c_int = 0; /* set by DH_check() */

    /* attempt to open file.  It's not an error if it doesn't exist. */
    fp = AllocateFile(filename, c"r".as_ptr());
    if fp.is_null() {
        ereport!(
            if isServerStart { FATAL } else { LOG },
            errcode_for_file_access(),
            errmsg!("could not open DH parameters file \"%s\": %m", filename)
        );
        return null_mut();
    }

    dh = PEM_read_DHparams(fp, null_mut(), None, null_mut());
    FreeFile(fp);

    if dh.is_null() {
        ereport!(
            if isServerStart { FATAL } else { LOG },
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!(
                "could not load DH parameters file: %s",
                SSLerrmessage(ERR_get_error())
            )
        );
        return null_mut();
    }

    /* make sure the DH parameters are usable */
    if DH_check(dh, &raw mut codes) == 0 {
        ereport!(
            if isServerStart { FATAL } else { LOG },
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("invalid DH parameters: %s", SSLerrmessage(ERR_get_error()))
        );
        DH_free(dh);
        return null_mut();
    }
    if codes & DH_CHECK_P_NOT_PRIME != 0 {
        ereport!(
            if isServerStart { FATAL } else { LOG },
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("invalid DH parameters: p is not prime")
        );
        DH_free(dh);
        return null_mut();
    }
    if (codes & DH_NOT_SUITABLE_GENERATOR != 0) && (codes & DH_CHECK_P_NOT_SAFE_PRIME != 0) {
        ereport!(
            if isServerStart { FATAL } else { LOG },
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("invalid DH parameters: neither suitable generator or safe prime")
        );
        DH_free(dh);
        return null_mut();
    }

    dh
}

/*
 *	Load hardcoded DH parameters.
 *
 *	If DH parameters cannot be loaded from a specified file, we can load
 *	the hardcoded DH parameters supplied with the backend to prevent
 *	problems.
 */
#[allow(unused_assignments)]
unsafe fn load_dh_buffer(buffer: *const c_char, len: usize) -> *mut DH {
    pg_func!(load_dh_buffer);
    let bio: *mut BIO;
    let mut dh: *mut DH = null_mut();

    /* len converted to int */
    bio = BIO_new_mem_buf(buffer as *const c_void, len as c_int);
    if bio.is_null() {
        return null_mut();
    }
    dh = PEM_read_bio_DHparams(bio, null_mut(), None, null_mut());
    if dh.is_null() {
        ereport!(
            DEBUG2,
            errmsg_internal!("DH load buffer: %s", SSLerrmessage(ERR_get_error()))
        );
    }
    BIO_free(bio);

    dh
}

/*
 *	Passphrase collection callback using ssl_passphrase_command
 */
unsafe extern "C" fn ssl_external_passwd_cb(
    buf: *mut c_char,
    size: c_int,
    rwflag: c_int,
    userdata: *mut c_void,
) -> c_int {
    /* same prompt as OpenSSL uses internally */
    let prompt: *const c_char = c"Enter PEM pass phrase:".as_ptr();
    let cmd: *const c_char = userdata as *const c_char;

    Assert!(rwflag == 0);

    run_ssl_passphrase_command(cmd, prompt, ssl_is_server_start, buf, size)
}

/*
 * Dummy passphrase callback
 *
 * If OpenSSL is told to use a passphrase-protected server key, by default
 * it will issue a prompt on /dev/tty and try to read a key from there.
 * That's no good during a postmaster SIGHUP cycle, not to mention SSL context
 * reload in an EXEC_BACKEND postmaster child.  So override it with this dummy
 * function that just returns an empty passphrase, guaranteeing failure.
 */
#[allow(unused_variables)]
unsafe extern "C" fn dummy_ssl_passwd_cb(
    buf: *mut c_char,
    size: c_int,
    rwflag: c_int,
    userdata: *mut c_void,
) -> c_int {
    /* Set flag to change the error message we'll report */
    dummy_ssl_passwd_cb_called = true;
    /* And return empty string */
    Assert!(size > 0);
    *buf.offset(0) = 0;
    0
}

/*
 * Examines the provided certificate name, and if it's too long to log or
 * contains unprintable ASCII, escapes and truncates it. The return value is
 * always a new palloc'd string. (The input string is still modified in place,
 * for ease of implementation.)
 */
#[allow(unused_assignments)]
unsafe fn prepare_cert_name(name: *mut c_char) -> *mut c_char {
    let mut namelen: usize = strlen(name);
    let mut truncated: *mut c_char = name;

    /*
     * Common Names are 64 chars max, so for a common case where the CN is the
     * last field, we can still print the longest possible CN with a
     * 7-character prefix (".../CN=[64 chars]"), for a reasonable limit of 71
     * characters.
     */
    /* #define MAXLEN 71 (an int; compared and combined with size_t below) */
    const MAXLEN: c_int = 71;

    if namelen > MAXLEN as usize {
        /*
         * Keep the end of the name, not the beginning, since the most
         * specific field is likely to give users the most information.
         */
        /* name + namelen - MAXLEN: namelen > MAXLEN just above */
        truncated = name.add(namelen).sub(MAXLEN as usize);
        /* truncated[0] = truncated[1] = truncated[2] = '.'; */
        *truncated.offset(2) = b'.' as c_char;
        *truncated.offset(1) = *truncated.offset(2);
        *truncated.offset(0) = *truncated.offset(1);
        namelen = MAXLEN as usize;
    }

    /* #undef MAXLEN */

    pg_clean_ascii(truncated, 0)
}

/*
 *	Certificate verification callback
 *
 *	This callback allows us to examine intermediate problems during
 *	verification, for later logging.
 *
 *	This callback also allows us to override the default acceptance
 *	criteria (e.g., accepting self-signed or expired certs), but
 *	for now we accept the default checks.
 */
unsafe extern "C" fn verify_cb(ok: c_int, ctx: *mut X509_STORE_CTX) -> c_int {
    let depth: c_int;
    let errcode: c_int;
    let errstring: *const c_char;
    let mut str: StringInfoData = zeroed(); /* uninitialized in the C */
    let cert: *mut X509;
    let ssl: *mut SSL;
    let cb_err: *mut CallbackErr;

    if ok != 0 {
        /* Nothing to do for the successful case. */
        return ok;
    }

    /* Pull all the information we have on the verification failure. */
    depth = X509_STORE_CTX_get_error_depth(ctx);
    errcode = X509_STORE_CTX_get_error(ctx);
    errstring = X509_verify_cert_error_string(errcode as c_long);

    /*
     * Extract the current SSL and CallbackErr object to use for passing error
     * detail back from the callback.
     */
    ssl = X509_STORE_CTX_get_ex_data(ctx, SSL_get_ex_data_X509_STORE_CTX_idx()) as *mut SSL;
    cb_err = SSL_get_ex_data(ssl, 0) as *mut CallbackErr;

    initStringInfo(&raw mut str);
    appendStringInfo!(
        &raw mut str,
        _("Client certificate verification failed at depth %d: %s."),
        depth,
        errstring
    );

    cert = X509_STORE_CTX_get_current_cert(ctx);
    if !cert.is_null() {
        let subject: *mut c_char;
        let issuer: *mut c_char;
        let sub_prepared: *mut c_char;
        let iss_prepared: *mut c_char;
        let serialno: *mut c_char;
        let sn: *mut ASN1_INTEGER;
        let b: *mut BIGNUM;

        /*
         * Get the Subject and Issuer for logging, but don't let maliciously
         * huge certs flood the logs, and don't reflect non-ASCII bytes into
         * it either.
         */
        subject = X509_NAME_to_cstring(X509_get_subject_name(cert));
        sub_prepared = prepare_cert_name(subject);
        pfree(subject as *mut c_void);

        issuer = X509_NAME_to_cstring(X509_get_issuer_name(cert));
        iss_prepared = prepare_cert_name(issuer);
        pfree(issuer as *mut c_void);

        /*
         * Pull the serial number, too, in case a Subject is still ambiguous.
         * This mirrors be_tls_get_peer_serial().
         */
        sn = X509_get_serialNumber(cert);
        b = ASN1_INTEGER_to_BN(sn, null_mut());
        serialno = BN_bn2dec(b);

        appendStringInfoChar(&raw mut str, b'\n' as c_char);
        appendStringInfo!(
            &raw mut str,
            _(
                "Failed certificate data (unverified): subject \"%s\", serial number %s, issuer \"%s\"."
            ),
            sub_prepared,
            if !serialno.is_null() {
                serialno as *const c_char
            } else {
                gettext(c"unknown".as_ptr()) as *const c_char
            },
            iss_prepared
        );

        BN_free(b);
        OPENSSL_free!(serialno);
        pfree(iss_prepared as *mut c_void);
        pfree(sub_prepared as *mut c_void);
    }

    /* Store our detail message to be logged later. */
    (*cb_err).cert_errdetail = str.data;

    ok
}

/*
 *	This callback is used to copy SSL information messages
 *	into the PostgreSQL log.
 */
unsafe extern "C" fn info_cb(ssl: *const SSL, type_: c_int, args: c_int) {
    pg_func!(info_cb);
    let desc: *const c_char;

    desc = SSL_state_string_long(ssl);

    match type_ {
        SSL_CB_HANDSHAKE_START => {
            ereport!(
                DEBUG4,
                errmsg_internal!("SSL: handshake start: \"%s\"", desc)
            );
        }
        SSL_CB_HANDSHAKE_DONE => {
            ereport!(
                DEBUG4,
                errmsg_internal!("SSL: handshake done: \"%s\"", desc)
            );
        }
        SSL_CB_ACCEPT_LOOP => {
            ereport!(DEBUG4, errmsg_internal!("SSL: accept loop: \"%s\"", desc));
        }
        SSL_CB_ACCEPT_EXIT => {
            ereport!(
                DEBUG4,
                errmsg_internal!("SSL: accept exit (%d): \"%s\"", args, desc)
            );
        }
        SSL_CB_CONNECT_LOOP => {
            ereport!(DEBUG4, errmsg_internal!("SSL: connect loop: \"%s\"", desc));
        }
        SSL_CB_CONNECT_EXIT => {
            ereport!(
                DEBUG4,
                errmsg_internal!("SSL: connect exit (%d): \"%s\"", args, desc)
            );
        }
        SSL_CB_READ_ALERT => {
            /* the int passed for %x */
            ereport!(
                DEBUG4,
                errmsg_internal!("SSL: read alert (0x%04x): \"%s\"", args as c_uint, desc)
            );
        }
        SSL_CB_WRITE_ALERT => {
            /* the int passed for %x */
            ereport!(
                DEBUG4,
                errmsg_internal!("SSL: write alert (0x%04x): \"%s\"", args as c_uint, desc)
            );
        }
        _ => {}
    }
}

/* See pqcomm.h comments on OpenSSL implementation of ALPN (RFC 7301) */
static alpn_protos: [c_uchar; PG_ALPN_PROTOCOL_VECTOR.len()] = PG_ALPN_PROTOCOL_VECTOR;

/*
 * Server callback for ALPN negotiation. We use the standard "helper" function
 * even though currently we only accept one value.
 */
#[allow(unused_variables)]
unsafe extern "C" fn alpn_cb(
    ssl: *mut SSL,
    out: *mut *const c_uchar,
    outlen: *mut c_uchar,
    in_: *const c_uchar,
    inlen: c_uint,
    userdata: *mut c_void,
) -> c_int {
    /*
     * Why does OpenSSL provide a helper function that requires a nonconst
     * vector when the callback is declared to take a const vector? What are
     * we to do with that?
     */
    let retval: c_int;

    Assert!(!userdata.is_null());
    Assert!(!out.is_null());
    Assert!(!outlen.is_null());
    Assert!(!in_.is_null());

    /* sizeof(alpn_protos), a size_t, converted to unsigned int */
    retval = SSL_select_next_proto(
        out as *mut *mut c_uchar,
        outlen,
        alpn_protos.as_ptr(),
        size_of_val(&alpn_protos) as c_uint,
        in_,
        inlen,
    );
    /* *outlen is promoted to int; compared with the size_t in size_t */
    if (*out).is_null() || *outlen as usize > size_of_val(&alpn_protos) || *outlen as c_int <= 0 {
        return SSL_TLSEXT_ERR_NOACK; /* can't happen */
    }

    if retval == OPENSSL_NPN_NEGOTIATED {
        SSL_TLSEXT_ERR_OK
    } else {
        /*
         * The client doesn't support our protocol.  Reject the connection
         * with TLS "no_application_protocol" alert, per RFC 7301.
         */
        SSL_TLSEXT_ERR_ALERT_FATAL
    }
}

/*
 * ssl_update_ssl
 *
 * Replace certificate/key and CA in an SSL object to match the, via the SNI
 * extension, selected host configuration for the connection.  The SSL_CTX
 * object to use should be passed in as ctx.  This function will update the
 * SSL object in-place.
 */
#[cfg(HAVE_SSL_CTX_SET_CLIENT_HELLO_CB)]
unsafe fn ssl_update_ssl(ssl: *mut SSL, host_config: *mut HostsLine) -> bool {
    pg_func!(ssl_update_ssl);
    let ctx: *mut SSL_CTX = (*host_config).ssl_ctx as *mut SSL_CTX;

    let cert: *mut X509;
    let key: *mut EVP_PKEY;

    let mut chain: *mut stack_st_X509 = null_mut(); /* set by SSL_CTX_get0_chain_certs() */

    Assert!(!ctx.is_null());
    /*-
     * Make use of the already-loaded certificate chain and key. At first
     * glance, SSL_set_SSL_CTX() looks like the easiest way to do this, but
     * beware -- it has very odd behavior:
     *
     *     https://github.com/openssl/openssl/issues/6109
     */
    cert = SSL_CTX_get0_certificate(ctx);
    key = SSL_CTX_get0_privatekey(ctx);

    Assert!(!cert.is_null() && !key.is_null());

    if SSL_CTX_get0_chain_certs(ctx, &raw mut chain) == 0
        || SSL_use_cert_and_key(ssl, cert, key, chain, 1 /* override */) == 0
        || SSL_check_private_key(ssl) == 0
    {
        /*
         * This shouldn't really be possible, since the inputs came from a
         * SSL_CTX that was already populated by OpenSSL.
         */
        ereport!(
            COMMERROR,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg_internal!(
                "could not update certificate chain: %s",
                SSLerrmessage(ERR_get_error())
            )
        );
        return false;
    }

    if !(*host_config).ssl_ca.is_null() && *(*host_config).ssl_ca.offset(0) != 0 {
        /*
         * Copy the trust store and list of roots over from the SSL_CTX.
         */
        let ca_store: *mut X509_STORE = SSL_CTX_get_cert_store(ctx);

        let mut roots: *mut stack_st_X509_NAME;

        /*
         * The trust store appears to be the only setting that this function
         * can't override via the (SSL *) pointer directly. Instead, share it
         * with the active SSL_CTX (this should always be SSL_context).
         */
        Assert!(SSL_context == SSL_get_SSL_CTX(ssl));
        SSL_CTX_set1_cert_store(SSL_context, ca_store);

        /*
         * SSL_set_client_CA_list() will take ownership of its argument, so we
         * need to duplicate it.
         */
        if {
            roots = SSL_CTX_get_client_CA_list(ctx);
            roots.is_null()
        } || {
            roots = SSL_dup_CA_list(roots);
            roots.is_null()
        } {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_INTERNAL_ERROR),
                errmsg_internal!(
                    "could not duplicate SSL_CTX CA list: %s",
                    SSLerrmessage(ERR_get_error())
                )
            );
            return false;
        }

        SSL_set_client_CA_list(ssl, roots);

        /*
         * Always ask for SSL client cert, but don't fail if it's not
         * presented.  We might fail such connections later, depending on what
         * we find in pg_hba.conf.
         */
        SSL_set_verify(
            ssl,
            SSL_VERIFY_PEER | SSL_VERIFY_CLIENT_ONCE,
            Some(verify_cb),
        );

        ssl_loaded_verify_locations = true;
    }

    true
}

/*
 * sni_clienthello_cb
 *
 * Callback for extracting the servername extension from the TLS handshake
 * during ClientHello.  There is a callback in OpenSSL for the servername
 * specifically but OpenSSL themselves advice against using it as it is more
 * dependent on ordering for execution.
 */
#[cfg(HAVE_SSL_CTX_SET_CLIENT_HELLO_CB)]
#[allow(unused_variables, unused_assignments)]
unsafe extern "C" fn sni_clienthello_cb(ssl: *mut SSL, al: *mut c_int, arg: *mut c_void) -> c_int {
    pg_func!(sni_clienthello_cb);
    let tlsext_hostname: *const c_char;
    let mut tlsext: *const c_uchar = null(); /* set by SSL_client_hello_get0_ext() */
    let mut left: usize = 0; /* set by SSL_client_hello_get0_ext() */
    let mut len: usize;
    let mut install_config: *mut HostsLine = null_mut();

    'found: {
        if !(*SSL_hosts).sni_enabled {
            /* A configuration loaded without SNI must have a default host */
            install_config = (*SSL_hosts).default_host;
            Assert!(!install_config.is_null());
            break 'found;
        }

        if SSL_client_hello_get0_ext(
            ssl,
            TLSEXT_TYPE_server_name as c_uint,
            &raw mut tlsext,
            &raw mut left,
        ) != 0
        {
            if left <= 2 {
                *al = SSL_AD_DECODE_ERROR;
                return 0;
            }
            /*
             * len = (*(tlsext++) << 8);
             * len += *(tlsext)++;
             *
             * Each byte is promoted to int; the shifted one is at most
             * 0xFF00, so len is at most 0xFFFF.  The sum is computed in
             * size_t.
             */
            len = ((*tlsext as c_int) << 8) as usize;
            tlsext = tlsext.add(1);
            len = len.wrapping_add(*tlsext as usize);
            tlsext = tlsext.add(1);
            /* len + 2 in size_t */
            if len.wrapping_add(2) != left {
                *al = SSL_AD_DECODE_ERROR;
                return 0;
            }

            left = len;

            /* left == 0 || *tlsext++ != TLSEXT_NAMETYPE_host_name */
            if left == 0 || {
                let c: c_uchar = *tlsext;
                tlsext = tlsext.add(1);
                c as c_int != TLSEXT_NAMETYPE_host_name
            } {
                *al = SSL_AD_DECODE_ERROR;
                return 0;
            }

            /* left is not 0: tested just above */
            left -= 1;

            /*
             * Now we can finally pull out the byte array with the actual
             * hostname.
             */
            if left <= 2 {
                *al = SSL_AD_DECODE_ERROR;
                return 0;
            }
            /*
             * len = (*(tlsext++) << 8);
             * len += *(tlsext++);
             *
             * As above: at most 0xFFFF.
             */
            len = ((*tlsext as c_int) << 8) as usize;
            tlsext = tlsext.add(1);
            len = len.wrapping_add(*tlsext as usize);
            tlsext = tlsext.add(1);
            /* len + 2 in size_t */
            if len.wrapping_add(2) > left {
                *al = SSL_AD_DECODE_ERROR;
                return 0;
            }
            left = len;
            tlsext_hostname = tlsext as *const c_char;

            /*
             * We have a requested hostname from the client, match against all
             * entries in the pg_hosts configuration and attempt to find a match.
             * Matching is done case insensitive as per RFC 952 and RFC 921.
             */
            foreach_ptr!(HostsLine, host, host__state, (*SSL_hosts).sni, {
                foreach_ptr!(c_char, hostname, hostname__state, (*host).hostnames, {
                    if strlen(hostname) == len
                        && pg_strncasecmp(hostname, tlsext_hostname, len) == 0
                    {
                        install_config = host;
                        break 'found;
                    }
                });
            });

            /*
             * If no host specific match was found, and there is a default config,
             * then fall back to using that.
             */
            if install_config.is_null() && !(*SSL_hosts).default_host.is_null() {
                install_config = (*SSL_hosts).default_host;
            }
        }
        /*
         * No hostname TLS extension in the handshake, use the default or no_sni
         * configurations if available.
         */
        else {
            tlsext_hostname = null();

            if !(*SSL_hosts).no_sni.is_null() {
                install_config = (*SSL_hosts).no_sni;
            } else if !(*SSL_hosts).default_host.is_null() {
                install_config = (*SSL_hosts).default_host;
            } else {
                /*
                 * Reaching here means that we didn't get a hostname in the TLS
                 * extension and the server has been configured to not allow any
                 * connections without a specified hostname.
                 *
                 * The error message for a missing server_name should, according
                 * to RFC 8446, be missing_extension. This isn't entirely ideal
                 * since the user won't be able to tell which extension the server
                 * considered missing.  Sending unrecognized_name would be a more
                 * helpful error, but for now we stick to the RFC.
                 */
                *al = SSL_AD_MISSING_EXTENSION;

                ereport!(
                    COMMERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!("no hostname provided in callback, and no fallback configured")
                );
                return SSL_CLIENT_HELLO_ERROR;
            }
        }

        /*
         * If we reach here without a context chosen as the session context then
         * fail the handshake and terminate the connection.
         */
        if install_config.is_null() {
            if !tlsext_hostname.is_null() {
                *al = SSL_AD_UNRECOGNIZED_NAME;
            } else {
                *al = SSL_AD_MISSING_EXTENSION;
            }
            return SSL_CLIENT_HELLO_ERROR;
        }
    }

    /* found: */
    if (*install_config).ssl_ctx.is_null() {
        *al = SSL_AD_INTERNAL_ERROR;
        ereport!(
            COMMERROR,
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("SSL configuration for host could not be loaded, terminating connection"),
            errcontext!(
                "line %d of configuration file \"%s\"",
                (*install_config).linenumber,
                (*install_config).sourcefile
            )
        );
        return SSL_CLIENT_HELLO_ERROR;
    }

    if !ssl_update_ssl(ssl, install_config) {
        *al = SSL_AD_INTERNAL_ERROR;
        ereport!(
            COMMERROR,
            errcode(ERRCODE_PROTOCOL_VIOLATION),
            errmsg!("failed to switch to SSL configuration for host, terminating connection")
        );
        return SSL_CLIENT_HELLO_ERROR;
    }

    SSL_CLIENT_HELLO_SUCCESS
}

/*
 * Set DH parameters for generating ephemeral DH keys.  The
 * DH parameters can take a long time to compute, so they must be
 * precomputed.
 *
 * Since few sites will bother to create a parameter file, we also
 * provide a fallback to the parameters provided by the OpenSSL
 * project.
 *
 * These values can be static (once loaded or computed) since the
 * OpenSSL library can efficiently generate random keys from the
 * information provided.
 */
unsafe fn initialize_dh(context: *mut SSL_CTX, isServerStart: bool) -> bool {
    pg_func!(initialize_dh);
    let mut dh: *mut DH = null_mut();

    SSL_CTX_set_options(context, SSL_OP_SINGLE_DH_USE as uint64);

    if *ssl_dh_params_file.offset(0) != 0 {
        dh = load_dh_file(ssl_dh_params_file, isServerStart);
    }
    if dh.is_null() {
        /* sizeof(FILE_DH2048), the NUL included */
        dh = load_dh_buffer(FILE_DH2048.as_ptr(), FILE_DH2048.to_bytes_with_nul().len());
    }
    if dh.is_null() {
        ereport!(
            if isServerStart { FATAL } else { LOG },
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!("DH: could not load DH parameters")
        );
        return false;
    }

    if SSL_CTX_set_tmp_dh(context, dh) != 1 {
        ereport!(
            if isServerStart { FATAL } else { LOG },
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!(
                "DH: could not set DH parameters: %s",
                SSLerrmessage(ERR_get_error())
            )
        );
        DH_free(dh);
        return false;
    }

    DH_free(dh);
    true
}

/*
 * Set ECDH parameters for generating ephemeral Elliptic Curve DH
 * keys.  This is much simpler than the DH parameters, as we just
 * need to provide the name of the curve to OpenSSL.
 */
unsafe fn initialize_ecdh(context: *mut SSL_CTX, isServerStart: bool) -> bool {
    pg_func!(initialize_ecdh);
    if SSL_CTX_set1_groups_list(context, SSLECDHCurve) != 1 {
        /*
         * OpenSSL 3.3.0 introduced proper error messages for group parsing
         * errors, earlier versions returns "no SSL error reported" which is
         * far from helpful. For older versions, we replace with a better
         * error message. Injecting the error into the OpenSSL error queue
         * need APIs from OpenSSL 3.0.
         */
        ereport!(
            if isServerStart { FATAL } else { LOG },
            errcode(ERRCODE_CONFIG_FILE_ERROR),
            errmsg!(
                "could not set group names specified in ssl_groups: %s",
                SSLerrmessageExt(ERR_get_error(), gettext(c"No valid groups found".as_ptr()))
            ),
            errhint!(
                "Ensure that each group name is spelled correctly and supported by the installed version of OpenSSL."
            )
        );
        return false;
    }

    true
}

/*
 * Obtain reason string for passed SSL errcode with replacement
 *
 * The error message supplied in replacement will be used in case the error
 * code from OpenSSL is 0, else the error message from SSLerrmessage() will
 * be returned.
 *
 * Not all versions of OpenSSL place an error on the queue even for failing
 * operations, which will yield "no SSL error reported" by SSLerrmessage. This
 * function can be used to ensure that a proper error message is displayed for
 * versions reporting no error, while using the OpenSSL error via SSLerrmessage
 * for versions where there is one.
 */
unsafe fn SSLerrmessageExt(ecode: c_ulong, replacement: *const c_char) -> *const c_char {
    if ecode == 0 {
        replacement
    } else {
        SSLerrmessage(ecode)
    }
}

/*
 * Obtain reason string for passed SSL errcode
 *
 * ERR_get_error() is used by caller to get errcode to pass here.
 *
 * Some caution is needed here since ERR_reason_error_string will return NULL
 * if it doesn't recognize the error code, or (in OpenSSL >= 3) if the code
 * represents a system errno value.  We don't want to return NULL ever.
 */
unsafe fn SSLerrmessage(ecode: c_ulong) -> *const c_char {
    let errreason: *const c_char;
    static mut errbuf: [c_char; 36] = [0; 36];

    if ecode == 0 {
        return gettext(c"no SSL error reported".as_ptr());
    }
    errreason = ERR_reason_error_string(ecode);
    if !errreason.is_null() {
        return errreason;
    }

    /*
     * In OpenSSL 3.0.0 and later, ERR_reason_error_string does not map system
     * errno values anymore.  (See OpenSSL source code for the explanation.)
     * We can cover that shortcoming with this bit of code.  Older OpenSSL
     * versions don't have the ERR_SYSTEM_ERROR macro, but that's okay because
     * they don't have the shortcoming either.
     */
    #[cfg(ERR_SYSTEM_ERROR)]
    if ERR_SYSTEM_ERROR(ecode) != 0 {
        /* strerror is pg_strerror (port.h) */
        return pg_strerror(ERR_GET_REASON(ecode));
    }

    /* No choice but to report the numeric ecode */
    snprintf!(
        (&raw mut errbuf).cast::<c_char>(),
        size_of::<[c_char; 36]>(),
        _("SSL error code %lu"),
        ecode
    );
    (&raw const errbuf).cast::<c_char>()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_get_cipher_bits(port: *mut Port) -> c_int {
    /*
     * uninitialized in the C; SSL_get_cipher_bits() sets it whenever the
     * connection has a cipher
     */
    let mut bits: c_int = 0;

    if !(*port).ssl.is_null() {
        SSL_get_cipher_bits((*port).ssl, &raw mut bits);
        bits
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_get_version(port: *mut Port) -> *const c_char {
    if !(*port).ssl.is_null() {
        SSL_get_version((*port).ssl)
    } else {
        null()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_get_cipher(port: *mut Port) -> *const c_char {
    if !(*port).ssl.is_null() {
        SSL_get_cipher((*port).ssl)
    } else {
        null()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_get_peer_subject_name(
    port: *mut Port,
    ptr: *mut c_char,
    len: usize,
) {
    if !(*port).peer.is_null() {
        /* strlcpy()'s size_t is c_ulong in the macOS SDK's declaration */
        strlcpy(
            ptr,
            X509_NAME_to_cstring(X509_get_subject_name((*port).peer)),
            len as _,
        );
    } else {
        *ptr.offset(0) = 0;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_get_peer_issuer_name(
    port: *mut Port,
    ptr: *mut c_char,
    len: usize,
) {
    if !(*port).peer.is_null() {
        /* strlcpy()'s size_t is c_ulong in the macOS SDK's declaration */
        strlcpy(
            ptr,
            X509_NAME_to_cstring(X509_get_issuer_name((*port).peer)),
            len as _,
        );
    } else {
        *ptr.offset(0) = 0;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn be_tls_get_peer_serial(port: *mut Port, ptr: *mut c_char, len: usize) {
    if !(*port).peer.is_null() {
        let serial: *mut ASN1_INTEGER;
        let b: *mut BIGNUM;
        let decimal: *mut c_char;

        serial = X509_get_serialNumber((*port).peer);
        b = ASN1_INTEGER_to_BN(serial, null_mut());
        decimal = BN_bn2dec(b);

        BN_free(b);
        /* strlcpy()'s size_t is c_ulong in the macOS SDK's declaration */
        strlcpy(ptr, decimal, len as _);
        OPENSSL_free!(decimal);
    } else {
        *ptr.offset(0) = 0;
    }
}

#[unsafe(no_mangle)]
#[allow(unused_assignments)]
pub unsafe extern "C" fn be_tls_get_certificate_hash(
    port: *mut Port,
    len: *mut usize,
) -> *mut c_char {
    pg_func!(be_tls_get_certificate_hash);
    let server_cert: *mut X509;
    let cert_hash: *mut c_char;
    let mut algo_type: *const EVP_MD = null();
    /* uninitialized in the C */
    let mut hash: [c_uchar; EVP_MAX_MD_SIZE as usize] = [0; EVP_MAX_MD_SIZE as usize]; /* size for SHA-512 */
    let mut hash_size: c_uint = 0; /* set by X509_digest() */
    let mut algo_nid: c_int = 0; /* set by X509_get_signature_info() */

    *len = 0;
    server_cert = SSL_get_certificate((*port).ssl);
    if server_cert.is_null() {
        return null_mut();
    }

    /*
     * Get the signature algorithm of the certificate to determine the hash
     * algorithm to use for the result.  Prefer X509_get_signature_info(),
     * introduced in OpenSSL 1.1.1, which can handle RSA-PSS signatures.
     */
    #[cfg(HAVE_X509_GET_SIGNATURE_INFO)]
    if X509_get_signature_info(
        server_cert,
        &raw mut algo_nid,
        null_mut(),
        null_mut(),
        null_mut(),
    ) == 0
    {
        elog!(
            ERROR,
            "could not determine server certificate signature algorithm"
        );
    }
    #[cfg(not(HAVE_X509_GET_SIGNATURE_INFO))]
    if OBJ_find_sigid_algs(
        X509_get_signature_nid(server_cert),
        &raw mut algo_nid,
        null_mut(),
    ) == 0
    {
        elog!(
            ERROR,
            "could not determine server certificate signature algorithm"
        );
    }

    /*
     * The TLS server's certificate bytes need to be hashed with SHA-256 if
     * its signature algorithm is MD5 or SHA-1 as per RFC 5929
     * (https://tools.ietf.org/html/rfc5929#section-4.1).  If something else
     * is used, the same hash as the signature algorithm is used.
     */
    match algo_nid {
        NID_md5 | NID_sha1 => {
            algo_type = EVP_sha256();
        }
        _ => {
            algo_type = EVP_get_digestbynid(algo_nid);
            if algo_type.is_null() {
                elog!(
                    ERROR,
                    "could not find digest for NID %s",
                    OBJ_nid2sn(algo_nid)
                );
            }
        }
    }

    /* generate and save the certificate hash */
    if X509_digest(
        server_cert,
        algo_type,
        hash.as_mut_ptr(),
        &raw mut hash_size,
    ) == 0
    {
        elog!(ERROR, "could not generate server certificate hash");
    }

    cert_hash = palloc(hash_size as Size) as *mut c_char;
    memcpy(
        cert_hash as *mut c_void,
        hash.as_ptr() as *const c_void,
        hash_size as usize,
    );
    *len = hash_size as usize;

    cert_hash
}

/*
 * Convert an X509 subject name to a cstring.
 *
 */
#[allow(unused_assignments)]
unsafe fn X509_NAME_to_cstring(name: *const X509_NAME) -> *mut c_char {
    pg_func!(X509_NAME_to_cstring);
    let membuf: *mut BIO = BIO_new(BIO_s_mem());
    let mut i: c_int;
    let mut nid: c_int;
    let count: c_int = X509_NAME_entry_count(name);
    let mut e: *const X509_NAME_ENTRY;
    let mut v: *const ASN1_STRING;
    let mut field_name: *const c_char;
    let size: usize;
    let nullterm: c_char;
    let mut sp: *mut c_char = null_mut(); /* set by BIO_get_mem_data() */
    let dp: *mut c_char;
    let result: *mut c_char;

    if membuf.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("could not create BIO")
        );
    }

    /* BIO_CLOSE is an int, converted to long */
    BIO_set_close(membuf, BIO_CLOSE as c_long);
    i = 0;
    while i < count {
        e = X509_NAME_get_entry(name, i);
        nid = OBJ_obj2nid(X509_NAME_ENTRY_get_object(e));
        if nid == NID_undef {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not get NID for ASN1_OBJECT object")
            );
        }
        v = X509_NAME_ENTRY_get_data(e);
        field_name = OBJ_nid2sn(nid);
        if field_name.is_null() {
            field_name = OBJ_nid2ln(nid);
        }
        if field_name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not convert NID %d to an ASN1_OBJECT structure", nid)
            );
        }
        BIO_printf(membuf, c"/%s=".as_ptr(), field_name);
        /* the flags are ints, converted to unsigned long */
        ASN1_STRING_print_ex(
            membuf,
            v,
            ((ASN1_STRFLGS_RFC2253 & !ASN1_STRFLGS_ESC_MSB) | ASN1_STRFLGS_UTF8_CONVERT) as c_ulong,
        );
        i += 1;
    }

    /* ensure null termination of the BIO's content */
    nullterm = 0;
    BIO_write(membuf, (&raw const nullterm) as *const c_void, 1);
    /* the long result converted to size_t */
    size = BIO_get_mem_data(membuf, &raw mut sp) as usize;
    /* size - 1 in size_t, converted to int */
    dp = pg_any_to_server(sp, size.wrapping_sub(1) as c_int, PG_UTF8 as c_int);

    result = pstrdup(dp);
    if dp != sp {
        pfree(dp as *mut c_void);
    }
    if BIO_free(membuf) != 1 {
        elog!(ERROR, "could not free OpenSSL BIO structure");
    }

    result
}

/*
 * Convert TLS protocol version GUC enum to OpenSSL values
 *
 * This is a straightforward one-to-one mapping, but doing it this way makes
 * the definitions of ssl_min_protocol_version and ssl_max_protocol_version
 * independent of OpenSSL availability and version.
 *
 * If a version is passed that is not supported by the current OpenSSL
 * version, then we return -1.  If a nonnegative value is returned,
 * subsequent code can assume it's working with a supported version.
 *
 * Note: this is rather similar to libpq's routine in fe-secure-openssl.c,
 * so make sure to update both routines if changing this one.
 */
fn ssl_protocol_version_to_openssl(v: c_int) -> c_int {
    /*
     * The switch is on an int; the enum's constants are unsigned int in the
     * bindings.  The conversion of v to unsigned int maps each int to a
     * different value, so each case matches the same v as in the C.
     */
    match v as ssl_protocol_versions {
        PG_TLS_ANY => {
            return 0;
        }
        PG_TLS1_VERSION => {
            return TLS1_VERSION;
        }
        PG_TLS1_1_VERSION => {
            #[cfg(TLS1_1_VERSION)]
            return TLS1_1_VERSION;
            /* #else break; */
        }
        PG_TLS1_2_VERSION => {
            #[cfg(TLS1_2_VERSION)]
            return TLS1_2_VERSION;
            /* #else break; */
        }
        PG_TLS1_3_VERSION => {
            #[cfg(TLS1_3_VERSION)]
            return TLS1_3_VERSION;
            /* #else break; */
        }
        _ => {}
    }

    #[allow(unreachable_code)]
    -1
}

/*
 * Likewise provide a mapping to strings.
 */
fn ssl_protocol_version_to_string(v: c_int) -> *const c_char {
    /* as in ssl_protocol_version_to_openssl() */
    match v as ssl_protocol_versions {
        PG_TLS_ANY => {
            return c"any".as_ptr();
        }
        PG_TLS1_VERSION => {
            return c"TLSv1".as_ptr();
        }
        PG_TLS1_1_VERSION => {
            return c"TLSv1.1".as_ptr();
        }
        PG_TLS1_2_VERSION => {
            return c"TLSv1.2".as_ptr();
        }
        PG_TLS1_3_VERSION => {
            return c"TLSv1.3".as_ptr();
        }
        _ => {}
    }

    c"(unrecognized)".as_ptr()
}

unsafe fn host_cache_pointer(key: *const c_char) -> uint32 {
    let hash: uint32;
    let lkey: *mut c_char = pstrdup(key);
    /* size_t converted to int */
    let len: c_int = strlen(key) as c_int;

    let mut i: c_int = 0;
    while i < len {
        /* the char converted to unsigned char, and the result back to char */
        *lkey.offset(i as isize) = pg_tolower(*lkey.offset(i as isize) as c_uchar) as c_char;
        i += 1;
    }

    /* len converted to Size */
    hash = string_hash(lkey as *const c_void, len as Size);
    pfree(lkey as *mut c_void);
    hash
}

/* its address is compared: a section of its own (port/RULES.md, section 3) */
#[unsafe(link_section = pg_sys::fn_address_section!("tlsinit"))]
unsafe extern "C" fn default_openssl_tls_init(context: *mut SSL_CTX, isServerStart: bool) {
    if isServerStart {
        if *ssl_passphrase_command.offset(0) != 0 {
            SSL_CTX_set_default_passwd_cb(context, Some(ssl_external_passwd_cb));
            SSL_CTX_set_default_passwd_cb_userdata(context, ssl_passphrase_command as *mut c_void);
        }
    } else {
        if *ssl_passphrase_command.offset(0) != 0 && ssl_passphrase_command_supports_reload {
            SSL_CTX_set_default_passwd_cb(context, Some(ssl_external_passwd_cb));
            SSL_CTX_set_default_passwd_cb_userdata(context, ssl_passphrase_command as *mut c_void);
        } else {
            /*
             * If reloading and no external command is configured, override
             * OpenSSL's default handling of passphrase-protected files,
             * because we don't want to prompt for a passphrase in an
             * already-running server.
             */
            SSL_CTX_set_default_passwd_cb(context, Some(dummy_ssl_passwd_cb));
        }
    }
}
