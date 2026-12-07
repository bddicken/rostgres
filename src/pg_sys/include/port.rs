//! Twins of the macros in src/include/port.h.
//!
//! The headers under src/include/port/ have their twins in the directory of
//! the same name next to this file, declared here because a Rust module and
//! its children share a name the way port.h and port/ do in C.

pub mod atomics;
pub mod pg_bitutils;
pub mod pg_bswap;
pub mod pg_cpu;
pub mod pg_crc32c;
pub mod pg_iovec;
pub mod pg_lfind;
pub mod pg_numa;
pub mod simd;

use core::ffi::*;

use crate::*;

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

/// `#define printf(...) pg_printf(__VA_ARGS__)`
///
/// `printf!("format", args...)`.  See fprintf.
#[macro_export]
macro_rules! printf {
    ($($args:tt)+) => {
        $crate::__pg_printf!(($crate::pg_printf) () $($args)+)
    };
}

/// `#define snprintf pg_snprintf`
///
/// Used as `snprintf!(str, count, "format", args...)`.  The value is the
/// `int` that pg_snprintf() returns.
#[macro_export]
macro_rules! snprintf {
    ($str:expr, $count:expr, $($args:tt)+) => {
        $crate::__pg_printf!(($crate::pg_snprintf) ($str, $count) $($args)+)
    };
}

/// `#define sprintf pg_sprintf`
///
/// `sprintf!(str, "format", args...)`.  See fprintf.
#[macro_export]
macro_rules! sprintf {
    ($str:expr, $($args:tt)+) => {
        $crate::__pg_printf!(($crate::pg_sprintf) ($str) $($args)+)
    };
}

/// `#define IS_NONWINDOWS_DIR_SEP(ch) ((ch) == '/')`
///
/// ch is a char, promoted to int for the comparison; the result is an int.
#[inline(always)]
pub fn IS_NONWINDOWS_DIR_SEP(ch: c_char) -> c_int {
    (ch as c_int == b'/' as c_int) as c_int
}

/// ```c
/// #define is_nonwindows_absolute_path(filename) \
/// ( \
///     IS_NONWINDOWS_DIR_SEP((filename)[0]) \
/// )
/// ```
#[inline(always)]
pub unsafe fn is_nonwindows_absolute_path(filename: *const c_char) -> c_int {
    IS_NONWINDOWS_DIR_SEP(*filename.offset(0))
}

/// is_absolute_path
///
/// `#define is_absolute_path(filename) is_nonwindows_absolute_path(filename)`
///
/// Only the non-WIN32 definition has a twin.  The WIN32 one,
/// is_windows_absolute_path(), also accepts a drive letter.
#[cfg(not(windows))]
#[inline(always)]
pub unsafe fn is_absolute_path(filename: *const c_char) -> c_int {
    is_nonwindows_absolute_path(filename)
}

/// Fold a character to lower case, following C/POSIX locale rules.
///
/// ```c
/// static inline unsigned char
/// pg_ascii_tolower(unsigned char ch)
/// {
///     if (ch >= 'A' && ch <= 'Z')
///         ch += 'a' - 'A';
///     return ch;
/// }
/// ```
///
/// The addition is done in int and stored back into the unsigned char; ch is
/// at most 'Z' there, so it cannot exceed 255.
#[inline(always)]
pub fn pg_ascii_tolower(mut ch: c_uchar) -> c_uchar {
    if ch >= b'A' && ch <= b'Z' {
        ch = (ch as c_int + (b'a' as c_int - b'A' as c_int)) as c_uchar;
    }
    ch
}

/// ```c
/// static inline unsigned char
/// pg_ascii_toupper(unsigned char ch)
/// {
///     if (ch >= 'a' && ch <= 'z')
///         ch += 'A' - 'a';
///     return ch;
/// }
/// ```
///
/// Fold a character to upper case, following C/POSIX locale rules.  The
/// addition is done in int and stored back into the unsigned char; ch is at
/// least 'a' there, so the result is not negative.
#[inline(always)]
pub fn pg_ascii_toupper(mut ch: c_uchar) -> c_uchar {
    if ch >= b'a' && ch <= b'z' {
        ch = (ch as c_int + (b'A' as c_int - b'a' as c_int)) as c_uchar;
    }
    ch
}

/// `#define qsort(a,b,c,d) pg_qsort(a,b,c,d)`
///
/// port.h replaces the C library's qsort() with src/port/qsort.c.  The
/// arguments are converted as a call to pg_qsort() converts them; the
/// caller writes the conversions of the two counts to `size_t`.
#[inline(always)]
pub unsafe fn qsort<T>(
    a: *mut T,
    b: usize,
    c: usize,
    d: unsafe extern "C" fn(*const c_void, *const c_void) -> c_int,
) {
    pg_qsort(a as *mut c_void, b, c, Some(d));
}

/// ```c
/// /* port/pqsignal.c (see also interfaces/libpq/legacy-pqsignal.c) */
/// #ifdef FRONTEND
/// #define pqsignal pqsignal_fe
/// #else
/// #define pqsignal pqsignal_be
/// #endif
/// ```
///
/// Only the backend branch: pg_sys is backend code.
#[inline(always)]
pub unsafe fn pqsignal(signo: c_int, func: pqsigfunc) {
    pqsignal_be(signo, func)
}

/// `#define PG_SIG_DFL (pqsigfunc) (pg_funcptr_t) SIG_DFL`
///
/// A function rather than a constant, as libc.rs explains for SIG_DFL: the
/// value is the C's, the null pointer, which is `None`.  A call of
/// `pqsignal(SIGCHLD, PG_SIG_DFL)` is written
/// `pqsignal(SIGCHLD, PG_SIG_DFL())`.
#[inline(always)]
pub fn PG_SIG_DFL() -> pqsigfunc {
    unsafe { core::mem::transmute::<usize, pqsigfunc>(crate::libc::SIG_DFL) }
}

/// `#define PG_SIG_IGN (pqsigfunc) (pg_funcptr_t) SIG_IGN`
///
/// The address 1 as a pointer to a signal handler, which is never called;
/// see PG_SIG_DFL.
#[inline(always)]
pub fn PG_SIG_IGN() -> pqsigfunc {
    unsafe { core::mem::transmute::<usize, pqsigfunc>(crate::libc::SIG_IGN) }
}

/// `#define pg_pread pread` (outside WIN32; win32_port.h declares a
/// function of that name instead).
#[cfg(not(windows))]
#[inline(always)]
pub unsafe fn pg_pread(fd: c_int, buf: *mut c_void, size: usize, offset: crate::off_t) -> isize {
    crate::pread(fd, buf, size, offset)
}

/// `#define pg_pwrite pwrite` (outside WIN32; win32_port.h declares a
/// function of that name instead).
#[cfg(not(windows))]
#[inline(always)]
pub unsafe fn pg_pwrite(fd: c_int, buf: *const c_void, size: usize, offset: crate::off_t) -> isize {
    crate::pwrite(fd, buf, size, offset)
}

/// Win32 requires a special close for sockets and pipes, while on Unix
/// close() does them all.
///
/// `#define closesocket close` (outside WIN32; win32_port.h names the
/// Winsock function instead).
#[cfg(not(windows))]
#[inline(always)]
pub unsafe fn closesocket(fd: c_int) -> c_int {
    crate::close(fd)
}
/* added by e71 */

/// IS_DIR_SEP
///
/// `#define IS_DIR_SEP(ch) IS_NONWINDOWS_DIR_SEP(ch)`
///
/// Only the non-WIN32 definition has a twin.  The WIN32 one,
/// IS_WINDOWS_DIR_SEP(), also accepts a backslash.  The result is an int.
#[cfg(not(windows))]
#[inline(always)]
pub fn IS_DIR_SEP(ch: c_char) -> c_int {
    IS_NONWINDOWS_DIR_SEP(ch)
}
/* added by el1 */

unsafe extern "C" {
    /// ```c
    /// extern int pg_vfprintf(FILE *stream, const char *fmt, va_list args) pg_attribute_printf(2, 0);
    /// ```
    ///
    /// Bound by hand (the name is in BLOCKLIST in build.rs) with the C
    /// `va_list` as `core::ffi::VaList`, as appendStringInfoVA is (see
    /// include/lib/stringinfo.rs).  port.h's `#define vfprintf pg_vfprintf`
    /// makes it what `vfprintf()` calls in the backend (utils/error/elog.c's
    /// vwrite_stderr()).  Nothing checks this declaration against the
    /// header; its reviewer does.
    pub fn pg_vfprintf(stream: *mut FILE, fmt: *const c_char, args: VaList<'_>) -> c_int;
}

/* added by pt1 */

unsafe extern "C" {
    /// ```c
    /// extern int pg_vsnprintf(char *str, size_t count, const char *fmt, va_list args) pg_attribute_printf(3, 0);
    /// ```
    ///
    /// Bound by hand (the name is in BLOCKLIST in build.rs) with the C
    /// `va_list` as `core::ffi::VaList`, as pg_vfprintf above.  port.h's
    /// `#define vsnprintf pg_vsnprintf` makes it what `vsnprintf()` calls in
    /// the backend.  src/port/snprintf.rs defines it with the same type, and
    /// its check ties the two; nothing checks this declaration against the
    /// header, its reviewer does.
    pub fn pg_vsnprintf(
        str_: *mut c_char,
        count: usize,
        fmt: *const c_char,
        args: VaList<'_>,
    ) -> c_int;

    /// ```c
    /// extern int pg_vsprintf(char *str, const char *fmt, va_list args) pg_attribute_printf(2, 0);
    /// ```
    ///
    /// As pg_vsnprintf; port.h's `#define vsprintf pg_vsprintf`.
    pub fn pg_vsprintf(str_: *mut c_char, fmt: *const c_char, args: VaList<'_>) -> c_int;

    /// ```c
    /// extern int pg_vprintf(const char *fmt, va_list args) pg_attribute_printf(1, 0);
    /// ```
    ///
    /// As pg_vsnprintf; port.h's `#define vprintf pg_vprintf`.
    pub fn pg_vprintf(fmt: *const c_char, args: VaList<'_>) -> c_int;
}
