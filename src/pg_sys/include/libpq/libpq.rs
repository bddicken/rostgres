//! Twins of the macros in src/include/libpq/libpq.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// ```c
/// #define pq_putmessage(msgtype, s, len) \
///     (PqCommMethods->putmessage(msgtype, s, len))
/// ```
///
/// The call goes through the function pointer without a NULL test, as the
/// C's does.
#[inline(always)]
pub unsafe fn pq_putmessage(msgtype: c_char, s: *const c_char, len: usize) -> c_int {
    (*PqCommMethods).putmessage.unwrap_unchecked()(msgtype, s, len)
}

/// `#define pq_flush() (PqCommMethods->flush())`
///
/// The call goes through the function pointer without a NULL test, as the
/// C's does.
#[inline(always)]
pub unsafe fn pq_flush() -> c_int {
    (*PqCommMethods).flush.unwrap_unchecked()()
}
