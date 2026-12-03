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
