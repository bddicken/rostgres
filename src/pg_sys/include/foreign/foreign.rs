//! Twins of the macros in src/include/foreign/foreign.h.

use core::ffi::*;

use crate::*;

/// Helper for obtaining username for user mapping
///
/// ```c
/// #define MappingUserName(userid) \
///     (OidIsValid(userid) ? GetUserNameFromId(userid, false) : "public")
/// ```
#[inline(always)]
pub unsafe fn MappingUserName(userid: Oid) -> *mut c_char {
    if OidIsValid(userid) {
        GetUserNameFromId(userid, false)
    } else {
        c"public".as_ptr() as *mut c_char
    }
}
