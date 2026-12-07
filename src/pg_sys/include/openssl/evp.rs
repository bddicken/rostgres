//! Twins of the macros in <openssl/evp.h> (OpenSSL 3; see opensslv.rs).

use core::ffi::*;

use crate::*;

/// ```c
/// #define EVP_get_digestbynid(a) EVP_get_digestbyname(OBJ_nid2sn(a))
/// ```
#[inline(always)]
pub unsafe fn EVP_get_digestbynid(a: c_int) -> *const EVP_MD {
    EVP_get_digestbyname(OBJ_nid2sn(a))
}

/* added by c6 */

/// ```c
/// #define EVP_MD_CTX_create() EVP_MD_CTX_new()
/// ```
#[inline(always)]
pub unsafe fn EVP_MD_CTX_create() -> *mut EVP_MD_CTX {
    EVP_MD_CTX_new()
}

/// ```c
/// #define EVP_MD_CTX_destroy(ctx) EVP_MD_CTX_free((ctx))
/// ```
#[inline(always)]
pub unsafe fn EVP_MD_CTX_destroy(ctx: *mut EVP_MD_CTX) {
    EVP_MD_CTX_free(ctx)
}
