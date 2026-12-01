//! Twins of the macros in src/include/port.h.
//!
//! The headers under src/include/port/ have their twins in the directory of
//! the same name next to this file, declared here because a Rust module and
//! its children share a name the way port.h and port/ do in C.

pub mod pg_bitutils;
pub mod pg_bswap;

/// `#define fprintf pg_fprintf`
///
/// port.h replaces the C library's printf family with the implementations in
/// src/port/snprintf.c.  As with the elog.h format functions, the arguments
/// are checked against the format at compile time (see printf.rs).
#[macro_export]
macro_rules! fprintf {
    ($stream:expr, $($args:tt)+) => {
        $crate::__pg_printf!(($crate::pg_fprintf) ($stream) $($args)+)
    };
}
