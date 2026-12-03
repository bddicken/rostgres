//! Twins of the macros and inline functions in <openssl/err.h> (OpenSSL 3;
//! see opensslv.rs).
//!
//! OpenSSL 3 defines ERR_SYSTEM_ERROR() and makes ERR_GET_REASON() an
//! inline function that tests it; OpenSSL 1.1.1 and LibreSSL have neither
//! ERR_SYSTEM_ERROR nor this ERR_GET_REASON (theirs is the macro
//! `(int)((l) & 0xFFFL)`).  Both twins exist only where the header defines
//! ERR_SYSTEM_ERROR (a cfg, MANUAL_CFGS in build.rs); a header without it
//! is not covered and fails to compile at the caller.
//!
//! The masks are typed in the header (`((unsigned int)INT_MAX + 1)` and
//! `((unsigned int)INT_MAX)`); bindgen gives the values as an i64 and an
//! i32, and the twins convert them back to `unsigned int` before the usual
//! arithmetic conversions to `unsigned long`, as the C computes.  Both
//! values are non-negative, so the conversions keep them.

use core::ffi::*;

use crate::*;

/// ```c
/// #define ERR_SYSTEM_FLAG ((unsigned int)INT_MAX + 1)
/// #define ERR_SYSTEM_ERROR(errcode) (((errcode) & ERR_SYSTEM_FLAG) != 0)
/// ```
///
/// An int.  The callers pass an `unsigned long`.
#[cfg(ERR_SYSTEM_ERROR)]
#[inline(always)]
pub fn ERR_SYSTEM_ERROR(errcode: c_ulong) -> c_int {
    ((errcode & (ERR_SYSTEM_FLAG as c_uint as c_ulong)) != 0) as c_int
}

/// ```c
/// static ossl_unused ossl_inline int ERR_GET_REASON(unsigned long errcode)
/// {
///     if (ERR_SYSTEM_ERROR(errcode))
///         return errcode & ERR_SYSTEM_MASK;
///     return errcode & ERR_REASON_MASK;
/// }
/// ```
///
/// with `#define ERR_SYSTEM_MASK ((unsigned int)INT_MAX)` and
/// `#define ERR_REASON_MASK 0X7FFFFF` (an int).  Each `&` is computed in
/// unsigned long and the result converted to int.
#[cfg(ERR_SYSTEM_ERROR)]
#[inline(always)]
pub fn ERR_GET_REASON(errcode: c_ulong) -> c_int {
    if ERR_SYSTEM_ERROR(errcode) != 0 {
        return (errcode & (ERR_SYSTEM_MASK as c_uint as c_ulong)) as c_int;
    }
    (errcode & (ERR_REASON_MASK as c_ulong)) as c_int
}

/*
 * The values fit in unsigned int, so the conversions above keep them.
 * (Bindgen's types for the two masks may differ by platform, hence the
 * casts to i64 even where one is already an i64.)
 */
#[cfg(ERR_SYSTEM_ERROR)]
#[allow(clippy::unnecessary_cast)]
const _: () = {
    assert!(ERR_SYSTEM_FLAG as c_uint as i64 == ERR_SYSTEM_FLAG as i64);
    assert!(ERR_SYSTEM_MASK as c_uint as i64 == ERR_SYSTEM_MASK as i64);
    assert!(ERR_REASON_MASK >= 0);
};
