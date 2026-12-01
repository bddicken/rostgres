//! The few C library functions ported code calls directly.
//!
//! When the C calls a libc function whose behaviour depends on the locale or
//! the platform (isspace, strtod, strcoll, ...), the port calls the same
//! function.  It does not substitute a Rust equivalent: for example
//! `u8::is_ascii_whitespace` does not treat vertical tab as a space, while
//! isspace() does.

use core::ffi::{c_char, c_double, c_int, c_short};

/// `<limits.h>`: the maximum value of a `short`.  Like every limits.h
/// constant for a type narrower than int, it has type `int`.
pub const SHRT_MAX: c_int = c_short::MAX as c_int;

unsafe extern "C" {
    pub fn abort() -> !;

    pub fn getpid() -> c_int;

    pub fn isspace(c: c_int) -> c_int;

    /* <math.h> */
    pub fn log(x: c_double) -> c_double;
    pub fn pow(x: c_double, y: c_double) -> c_double;
    pub fn rint(x: c_double) -> c_double;
    pub fn sqrt(x: c_double) -> c_double;

    pub fn strlen(s: *const c_char) -> usize;
}
