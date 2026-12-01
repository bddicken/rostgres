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

/// `<limits.h>`: the maximum value of an `unsigned short`.  It has type
/// `int`, like SHRT_MAX, since every unsigned short value fits in an int.
pub const USHRT_MAX: c_int = c_ushort::MAX as c_int;

/// `<limits.h>`: number of bits in a char.  An int, as in C.
pub const CHAR_BIT: c_int = 8;

/// `<limits.h>`: the maximum value of an `int`.
pub const INT_MAX: c_int = c_int::MAX;

/// `<limits.h>`: the minimum and maximum values of a `signed char`.  Each
/// has type `int`, like SHRT_MAX.
pub const SCHAR_MIN: c_int = c_schar::MIN as c_int;
pub const SCHAR_MAX: c_int = c_schar::MAX as c_int;

/// `<math.h>`: isnan() for a double argument.
///
/// isnan() is a type-generic macro that compilers expand in line, so there
/// is no function in the C library to declare.  The result is an int that
/// is nonzero exactly when the argument is a NaN; a NaN is the only value
/// that compares unequal to itself, which is the test is_nan() makes.
#[inline(always)]
pub fn isnan(x: c_double) -> c_int {
    x.is_nan() as c_int
}

/// `<sys/types.h>`: the BSD names for the unsigned types.
pub type u_char = c_uchar;
pub type u_int = c_uint;

/// `<sys/socket.h>`: the IPv4 address family.  2 on every platform Postgres
/// supports.
pub const AF_INET: c_int = 2;

/// `<errno.h>`: error numbers.  Only EINVAL has the same value everywhere;
/// the others are given for the platforms whose values have been checked
/// against the system header, so that a new platform fails to compile
/// instead of reporting the wrong error.
pub const EINVAL: c_int = 22;

#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const EMSGSIZE: c_int = 40;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const EMSGSIZE: c_int = 90;

#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
pub const EAFNOSUPPORT: c_int = 47;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub const EAFNOSUPPORT: c_int = 97;

/// `<errno.h>`: errno is a macro for an lvalue, `(*__error())` on macOS and
/// FreeBSD and `(*__errno_location())` in glibc and musl.  The twin returns
/// the pointer; `errno = EINVAL` is `*errno() = EINVAL`.
#[inline(always)]
pub unsafe fn errno() -> *mut c_int {
    __errno_location()
}

unsafe extern "C" {
    #[cfg_attr(
        any(target_vendor = "apple", target_os = "freebsd"),
        link_name = "__error"
    )]
    fn __errno_location() -> *mut c_int;

    pub fn abort() -> !;

    pub fn abs(j: c_int) -> c_int;

    pub fn atoi(nptr: *const c_char) -> c_int;

    pub fn isdigit(c: c_int) -> c_int;

    pub fn getpid() -> c_int;

    pub fn isspace(c: c_int) -> c_int;

    /* <math.h> */
    pub fn log(x: c_double) -> c_double;
    pub fn pow(x: c_double, y: c_double) -> c_double;
    pub fn rint(x: c_double) -> c_double;
    pub fn sqrt(x: c_double) -> c_double;

    pub fn memcmp(s1: *const c_void, s2: *const c_void, n: usize) -> c_int;

    pub fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void;

    pub fn memmove(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void;

    pub fn memset(s: *mut c_void, c: c_int, n: usize) -> *mut c_void;

    /// `<stdio.h>`: the standard error stream.  A macro for `__stderrp` on
    /// macOS and FreeBSD, a variable of this name in glibc and musl.
    #[cfg_attr(
        any(target_vendor = "apple", target_os = "freebsd"),
        link_name = "__stderrp"
    )]
    pub static stderr: *mut FILE;

    /// `<stdio.h>`.  Variadic: the format checker does not cover it, so each
    /// call's arguments must be checked against its format by hand.
    pub fn sscanf(s: *const c_char, format: *const c_char, ...) -> c_int;

    pub fn strcat(dest: *mut c_char, src: *const c_char) -> *mut c_char;

    pub fn strcmp(s1: *const c_char, s2: *const c_char) -> c_int;

    pub fn strcpy(dest: *mut c_char, src: *const c_char) -> *mut c_char;

    pub fn strlen(s: *const c_char) -> usize;

    pub fn strncmp(s1: *const c_char, s2: *const c_char, n: usize) -> c_int;

    pub fn strncpy(dest: *mut c_char, src: *const c_char, n: usize) -> *mut c_char;

    pub fn strspn(s: *const c_char, accept: *const c_char) -> usize;

    pub fn strtoul(nptr: *const c_char, endptr: *mut *mut c_char, base: c_int) -> c_ulong;
}
