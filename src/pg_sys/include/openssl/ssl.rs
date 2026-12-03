//! Twins of the macros in <openssl/ssl.h> (OpenSSL 3; see opensslv.rs).
//!
//! Most are the `SSL_CTX_ctrl()` family: a call with a command number and
//! a cast of the argument.  The macro's arguments are converted to
//! `SSL_CTX_ctrl()`'s `long larg` and `void *parg` where the C calls it;
//! a twin takes `larg` as a `long`, and the caller writes the conversion
//! of its argument.

use core::ffi::*;
use core::ptr::null_mut;

use crate::*;

/// ```c
/// #define SSLv23_method TLS_method
/// ```
#[inline(always)]
pub unsafe fn SSLv23_method() -> *const SSL_METHOD {
    TLS_method()
}

/// ```c
/// #define SSL_CTX_set_mode(ctx, op) \
///     SSL_CTX_ctrl((ctx), SSL_CTRL_MODE, (op), NULL)
/// ```
#[inline(always)]
pub unsafe fn SSL_CTX_set_mode(ctx: *mut SSL_CTX, op: c_long) -> c_long {
    SSL_CTX_ctrl(ctx, SSL_CTRL_MODE, op, null_mut())
}

/// ```c
/// #define SSL_CTX_set_session_cache_mode(ctx, m) \
///     SSL_CTX_ctrl(ctx, SSL_CTRL_SET_SESS_CACHE_MODE, m, NULL)
/// ```
#[inline(always)]
pub unsafe fn SSL_CTX_set_session_cache_mode(ctx: *mut SSL_CTX, m: c_long) -> c_long {
    SSL_CTX_ctrl(ctx, SSL_CTRL_SET_SESS_CACHE_MODE, m, null_mut())
}

/// ```c
/// #ifndef OPENSSL_NO_DEPRECATED_3_0
/// #define SSL_CTX_set_tmp_dh(ctx, dh) \
///     SSL_CTX_ctrl(ctx, SSL_CTRL_SET_TMP_DH, 0, (char *)(dh))
/// #endif
/// ```
#[cfg(not(OPENSSL_NO_DEPRECATED_3_0))]
#[inline(always)]
pub unsafe fn SSL_CTX_set_tmp_dh(ctx: *mut SSL_CTX, dh: *mut DH) -> c_long {
    SSL_CTX_ctrl(
        ctx,
        SSL_CTRL_SET_TMP_DH,
        0,
        dh as *mut c_char as *mut c_void,
    )
}

/// ```c
/// #define SSL_CTX_get0_chain_certs(ctx, px509) \
///     SSL_CTX_ctrl(ctx, SSL_CTRL_GET_CHAIN_CERTS, 0, px509)
/// ```
///
/// The C passes a `STACK_OF(X509) **`.
#[inline(always)]
pub unsafe fn SSL_CTX_get0_chain_certs(
    ctx: *mut SSL_CTX,
    px509: *mut *mut stack_st_X509,
) -> c_long {
    SSL_CTX_ctrl(ctx, SSL_CTRL_GET_CHAIN_CERTS, 0, px509 as *mut c_void)
}

/// ```c
/// #define SSL_CTX_set1_groups_list(ctx, s) \
///     SSL_CTX_ctrl(ctx, SSL_CTRL_SET_GROUPS_LIST, 0, (char *)(s))
/// ```
#[inline(always)]
pub unsafe fn SSL_CTX_set1_groups_list(ctx: *mut SSL_CTX, s: *const c_char) -> c_long {
    SSL_CTX_ctrl(
        ctx,
        SSL_CTRL_SET_GROUPS_LIST,
        0,
        s as *mut c_char as *mut c_void,
    )
}

/// ```c
/// #define SSL_CTX_set_min_proto_version(ctx, version) \
///     SSL_CTX_ctrl(ctx, SSL_CTRL_SET_MIN_PROTO_VERSION, version, NULL)
/// ```
#[inline(always)]
pub unsafe fn SSL_CTX_set_min_proto_version(ctx: *mut SSL_CTX, version: c_long) -> c_long {
    SSL_CTX_ctrl(ctx, SSL_CTRL_SET_MIN_PROTO_VERSION, version, null_mut())
}

/// ```c
/// #define SSL_CTX_set_max_proto_version(ctx, version) \
///     SSL_CTX_ctrl(ctx, SSL_CTRL_SET_MAX_PROTO_VERSION, version, NULL)
/// ```
#[inline(always)]
pub unsafe fn SSL_CTX_set_max_proto_version(ctx: *mut SSL_CTX, version: c_long) -> c_long {
    SSL_CTX_ctrl(ctx, SSL_CTRL_SET_MAX_PROTO_VERSION, version, null_mut())
}

/// ```c
/// #ifdef OPENSSL_X509_H
/// ...
/// /* Deprecated in 3.0.0 */
/// #ifndef OPENSSL_NO_DEPRECATED_3_0
/// #define SSL_get_peer_certificate SSL_get1_peer_certificate
/// #endif
/// #endif
/// ```
///
/// <openssl/ssl.h> includes <openssl/x509.h> before this point, so only
/// the inner test matters.
#[cfg(not(OPENSSL_NO_DEPRECATED_3_0))]
#[inline(always)]
pub unsafe fn SSL_get_peer_certificate(s: *const SSL) -> *mut X509 {
    SSL_get1_peer_certificate(s)
}

/// ```c
/// #define SSL_get_cipher(s) \
///     SSL_CIPHER_get_name(SSL_get_current_cipher(s))
/// ```
#[inline(always)]
pub unsafe fn SSL_get_cipher(s: *const SSL) -> *const c_char {
    SSL_CIPHER_get_name(SSL_get_current_cipher(s))
}

/// ```c
/// #define SSL_get_cipher_bits(s, np) \
///     SSL_CIPHER_get_bits(SSL_get_current_cipher(s), np)
/// ```
#[inline(always)]
pub unsafe fn SSL_get_cipher_bits(s: *const SSL, np: *mut c_int) -> c_int {
    SSL_CIPHER_get_bits(SSL_get_current_cipher(s), np)
}

/* the command numbers are ints, as SSL_CTX_ctrl() takes them */
const _: () = {
    let _: c_int = SSL_CTRL_MODE;
    let _: c_int = SSL_CTRL_SET_SESS_CACHE_MODE;
    let _: c_int = SSL_CTRL_SET_TMP_DH;
    let _: c_int = SSL_CTRL_GET_CHAIN_CERTS;
    let _: c_int = SSL_CTRL_SET_GROUPS_LIST;
    let _: c_int = SSL_CTRL_SET_MIN_PROTO_VERSION;
    let _: c_int = SSL_CTRL_SET_MAX_PROTO_VERSION;
};
