//! Twins of the macros and inline functions in src/include/tsearch/ts_locale.h.

use core::ffi::*;

use crate::libc::memcpy;
use crate::*;

/// `#define TOUCHAR(x) (*((const unsigned char *) (x)))`
#[inline(always)]
pub unsafe fn TOUCHAR<T>(x: *const T) -> c_uchar {
    *(x as *const c_uchar)
}

/// The second argument of t_iseq() must be a plain ASCII character
///
/// `#define t_iseq(x,c) (TOUCHAR(x) == (unsigned char) (c))`
///
/// The C converts the character literal to unsigned char.  The caller writes
/// it as a byte literal, `b'x'`, which is that conversion.
#[inline(always)]
pub unsafe fn t_iseq<T>(x: *const T, c: c_uchar) -> bool {
    TOUCHAR(x) == c
}

/// Copy multibyte character of known byte length, return byte length.
///
/// ```c
/// static inline int
/// ts_copychar_with_len(void *dest, const void *src, int length)
/// {
///     memcpy(dest, src, length);
///     return length;
/// }
/// ```
#[inline(always)]
pub unsafe fn ts_copychar_with_len<T, U>(dest: *mut T, src: *const U, length: c_int) -> c_int {
    /* the int length is converted to size_t by the call */
    memcpy(dest as *mut c_void, src as *const c_void, length as usize);
    length
}

/// Copy multibyte character from null-terminated string,  return byte length.
///
/// ```c
/// static inline int
/// ts_copychar_cstr(void *dest, const void *src)
/// {
///     return ts_copychar_with_len(dest, src, pg_mblen_cstr((const char *) src));
/// }
/// ```
#[inline(always)]
pub unsafe fn ts_copychar_cstr<T, U>(dest: *mut T, src: *const U) -> c_int {
    ts_copychar_with_len(dest, src, pg_mblen_cstr(src as *const c_char))
}
