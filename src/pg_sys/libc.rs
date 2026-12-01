//! The few C library functions ported code calls directly.
//!
//! When the C calls a libc function whose behaviour depends on the locale or
//! the platform (isspace, strtod, strcoll, ...), the port calls the same
//! function.  It does not substitute a Rust equivalent: for example
//! `u8::is_ascii_whitespace` does not treat vertical tab as a space, while
//! isspace() does.

use core::ffi::*;

use crate::FILE;

/// `<limits.h>`: the maximum value of a `short`.  Like every limits.h
/// constant for a type narrower than int, it has type `int`.
pub const SHRT_MAX: c_int = c_short::MAX as c_int;

/// `<limits.h>`: number of bits in a char.  An int, as in C.
pub const CHAR_BIT: c_int = 8;

unsafe extern "C" {
    pub fn abort() -> !;

    pub fn getpid() -> c_int;

    pub fn isspace(c: c_int) -> c_int;

    /* <math.h> */
    pub fn log(x: c_double) -> c_double;
    pub fn pow(x: c_double, y: c_double) -> c_double;
    pub fn rint(x: c_double) -> c_double;
    pub fn sqrt(x: c_double) -> c_double;

    pub fn memcmp(s1: *const c_void, s2: *const c_void, n: usize) -> c_int;

    pub fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void;

    pub fn memset(s: *mut c_void, c: c_int, n: usize) -> *mut c_void;

    /// `<stdio.h>`: the standard error stream.  A macro for `__stderrp` on
    /// macOS and FreeBSD, a variable of this name in glibc and musl.
    #[cfg_attr(
        any(target_vendor = "apple", target_os = "freebsd"),
        link_name = "__stderrp"
    )]
    pub static stderr: *mut FILE;

    pub fn strcmp(s1: *const c_char, s2: *const c_char) -> c_int;

    pub fn strcpy(dest: *mut c_char, src: *const c_char) -> *mut c_char;

    pub fn strlen(s: *const c_char) -> usize;

    pub fn strncmp(s1: *const c_char, s2: *const c_char, n: usize) -> c_int;

    pub fn strncpy(dest: *mut c_char, src: *const c_char, n: usize) -> *mut c_char;
}
