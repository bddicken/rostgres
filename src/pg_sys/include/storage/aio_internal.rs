//! Twins of the macros in src/include/storage/aio_internal.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// Simple ereport() wrapper that only logs if PGAIO_VERBOSE is defined.
///
/// ```c
/// #define pgaio_debug(elevel, msg, ...)  \
///     do { \
///         if (PGAIO_VERBOSE) \
///             ereport(elevel, \
///                     errhidestmt(true), errhidecontext(true), \
///                     errmsg_internal(msg, \
///                                     __VA_ARGS__)); \
///     } while(0)
/// ```
///
/// `PGAIO_VERBOSE` is `#define`d to 1, so the C's `if` is on a constant, as
/// here.  The message is checked against its arguments as errmsg_internal!
/// checks it.  The enclosing function needs a `pg_func!`, as for ereport!.
#[macro_export]
macro_rules! pgaio_debug {
    ($elevel:expr, $msg:literal, $($arg:expr),+ $(,)?) => {{
        if $crate::PGAIO_VERBOSE != 0 {
            $crate::ereport!(
                $elevel,
                $crate::errhidestmt(true),
                $crate::errhidecontext(true),
                $crate::__pg_printf!(($crate::errmsg_internal) () $msg, $($arg),+)
            );
        }
    }};
}

/// The text pgaio_debug_io() pastes before its caller's message.
pub const PGAIO_DEBUG_IO_PREFIX: &str = "io %-10d|op %-5s|target %-4s|state %-16s: ";

/// Whether `msg` starts with PGAIO_DEBUG_IO_PREFIX; pgaio_debug_io! checks
/// each message with it at compile time.
pub const fn pgaio_debug_io_has_prefix(msg: &str) -> bool {
    let m = msg.as_bytes();
    let p = PGAIO_DEBUG_IO_PREFIX.as_bytes();
    if m.len() < p.len() {
        return false;
    }
    let mut i = 0;
    while i < p.len() {
        if m[i] != p[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Simple ereport() wrapper.
///
/// ```c
/// #define pgaio_debug_io(elevel, ioh, msg, ...)  \
///     pgaio_debug(elevel, "io %-10d|op %-5s|target %-4s|state %-16s: " msg, \
///                 pgaio_io_get_id(ioh), \
///                 pgaio_io_get_op_name(ioh), \
///                 pgaio_io_get_target_name(ioh), \
///                 pgaio_io_get_state_name(ioh), \
///                 __VA_ARGS__)
/// ```
///
/// The checked format must be one literal, so the caller writes the message
/// with the prefix already pasted on; the macro fails to compile unless it
/// starts with exactly PGAIO_DEBUG_IO_PREFIX.  `ioh` is evaluated once, before
/// the test of PGAIO_VERBOSE, where the C evaluates it in each of the four
/// calls; every caller passes a plain variable.
#[macro_export]
macro_rules! pgaio_debug_io {
    ($elevel:expr, $ioh:expr, $msg:literal, $($arg:expr),+ $(,)?) => {{
        const _: () = ::core::assert!($crate::pgaio_debug_io_has_prefix($msg));
        let __ioh: *mut $crate::PgAioHandle = $ioh;
        $crate::pgaio_debug!(
            $elevel,
            $msg,
            $crate::pgaio_io_get_id(__ioh),
            $crate::pgaio_io_get_op_name(__ioh),
            $crate::pgaio_io_get_target_name(__ioh),
            $crate::pgaio_io_get_state_name(__ioh),
            $($arg),+
        )
    }};
}
