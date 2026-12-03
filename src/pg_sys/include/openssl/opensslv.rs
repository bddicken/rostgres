//! The OpenSSL version the twins in include/openssl/ were written for.
//!
//! The headers define several of the names that libpq/be-secure-openssl.c
//! uses differently by version: ERR_GET_REASON() is a macro of another form
//! in OpenSSL 1.1.1 and LibreSSL, SSL_get_peer_certificate() a function
//! there, and other names come and go.  The twins are the expansions of
//! the OpenSSL 3 headers (written from 3.5.9's, the version of the macOS
//! build; the Linux container's distribution ships 3.5 too).  A build
//! against any other major version, or against LibreSSL, whose headers do
//! not define OPENSSL_VERSION_MAJOR, fails to compile here, until the
//! twins are checked against its headers.
//!
//! ```c
//! # define OPENSSL_VERSION_MAJOR  3
//! ```

use crate::*;

const _: () = assert!(
    OPENSSL_VERSION_MAJOR == 3,
    "the twins in include/openssl/ follow the OpenSSL 3 headers"
);

/*
 * Every OpenSSL 3 header defines these, and libpq/be-secure-openssl.c tests
 * each with #ifdef.  system_headers.h reports them as cfgs after it has
 * included the OpenSSL headers; were that order ever disturbed, the cfgs
 * would silently be off and the code under them (the renegotiation ban
 * among it) would silently be dropped.  Fail the build instead.
 */
#[cfg(not(SSL_OP_NO_RENEGOTIATION))]
compile_error!("SSL_OP_NO_RENEGOTIATION is not reported by system_headers.h");
#[cfg(not(SSL_R_VERSION_TOO_HIGH))]
compile_error!("SSL_R_VERSION_TOO_HIGH is not reported by system_headers.h");
#[cfg(not(SSL_R_VERSION_TOO_LOW))]
compile_error!("SSL_R_VERSION_TOO_LOW is not reported by system_headers.h");
#[cfg(not(ERR_SYSTEM_ERROR))]
compile_error!("ERR_SYSTEM_ERROR is not reported by system_headers.h");
#[cfg(not(TLS1_1_VERSION))]
compile_error!("TLS1_1_VERSION is not reported by system_headers.h");
#[cfg(not(TLS1_2_VERSION))]
compile_error!("TLS1_2_VERSION is not reported by system_headers.h");
#[cfg(not(TLS1_3_VERSION))]
compile_error!("TLS1_3_VERSION is not reported by system_headers.h");
