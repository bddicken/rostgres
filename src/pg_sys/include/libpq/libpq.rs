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

/// ```c
/// #define pq_putmessage_noblock(msgtype, s, len) \
///     (PqCommMethods->putmessage_noblock(msgtype, s, len))
/// ```
///
/// The call goes through the function pointer without a NULL test, as the
/// C's does.  The function pointer returns nothing.
#[inline(always)]
pub unsafe fn pq_putmessage_noblock(msgtype: c_char, s: *const c_char, len: usize) {
    (*PqCommMethods).putmessage_noblock.unwrap_unchecked()(msgtype, s, len)
}

/// `#define pq_flush() (PqCommMethods->flush())`
///
/// The call goes through the function pointer without a NULL test, as the
/// C's does.
#[inline(always)]
pub unsafe fn pq_flush() -> c_int {
    (*PqCommMethods).flush.unwrap_unchecked()()
}

/// `#define pq_comm_reset() (PqCommMethods->comm_reset())`
///
/// The call goes through the function pointer without a NULL test, as the
/// C's does.  The function pointer returns nothing.
#[inline(always)]
pub unsafe fn pq_comm_reset() {
    (*PqCommMethods).comm_reset.unwrap_unchecked()()
}

/// `#define PQ_LARGE_MESSAGE_LIMIT (MaxAllocSize - 1)`
///
/// Callers of pq_getmessage() must supply a maximum expected message size.
/// By convention, if there's not any specific reason to use another value,
/// use PQ_SMALL_MESSAGE_LIMIT for messages that shouldn't be too long, and
/// PQ_LARGE_MESSAGE_LIMIT for messages that can be long.
///
/// MaxAllocSize is a Size, so this is one too.
pub const PQ_LARGE_MESSAGE_LIMIT: Size = MaxAllocSize - 1;

/* added by e52 */

/// `#define pq_flush_if_writable() (PqCommMethods->flush_if_writable())`
///
/// The call goes through the function pointer without a NULL test, as the
/// C's does.
#[inline(always)]
pub unsafe fn pq_flush_if_writable() -> c_int {
    (*PqCommMethods).flush_if_writable.unwrap_unchecked()()
}

/* added by e68 */

/// `#define pq_is_send_pending() (PqCommMethods->is_send_pending())`
///
/// The call goes through the function pointer without a NULL test, as the
/// C's does.
#[inline(always)]
pub unsafe fn pq_is_send_pending() -> bool {
    (*PqCommMethods).is_send_pending.unwrap_unchecked()()
}
