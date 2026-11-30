//! The few C library functions ported code calls directly.
//!
//! When the C calls a libc function whose behaviour depends on the locale or
//! the platform (isspace, strtod, strcoll, ...), the port calls the same
//! function.  It does not substitute a Rust equivalent: for example
//! `u8::is_ascii_whitespace` does not treat vertical tab as a space, while
//! isspace() does.

use core::ffi::{c_char, c_int};

unsafe extern "C" {
    pub fn abort() -> !;

    pub fn getpid() -> c_int;

    pub fn isspace(c: c_int) -> c_int;

    pub fn strlen(s: *const c_char) -> usize;
}
