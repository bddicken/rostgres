//! Twins of the macros in <openssl/bio.h> (OpenSSL 3; see opensslv.rs).

use core::ffi::*;

use crate::*;

/// ```c
/// #define BIO_get_mem_data(b, pp) BIO_ctrl(b, BIO_CTRL_INFO, 0, (char *)(pp))
/// ```
///
/// The C passes a `char **`.
#[inline(always)]
pub unsafe fn BIO_get_mem_data(b: *mut BIO, pp: *mut *mut c_char) -> c_long {
    BIO_ctrl(b, BIO_CTRL_INFO, 0, pp as *mut c_char as *mut c_void)
}

/// ```c
/// #define BIO_get_mem_ptr(b, pp) BIO_ctrl(b, BIO_C_GET_BUF_MEM_PTR, 0, \
///     (char *)(pp))
/// ```
///
/// The C passes a `BUF_MEM **`.
#[inline(always)]
pub unsafe fn BIO_get_mem_ptr(b: *mut BIO, pp: *mut *mut BUF_MEM) -> c_long {
    BIO_ctrl(
        b,
        BIO_C_GET_BUF_MEM_PTR,
        0,
        pp as *mut c_char as *mut c_void,
    )
}

/// ```c
/// #define BIO_set_close(b, c) (int)BIO_ctrl(b, BIO_CTRL_SET_CLOSE, (c), NULL)
/// ```
///
/// `c` is converted to BIO_ctrl()'s `long larg`; the caller writes the
/// conversion.
#[inline(always)]
pub unsafe fn BIO_set_close(b: *mut BIO, c: c_long) -> c_int {
    BIO_ctrl(b, BIO_CTRL_SET_CLOSE, c, core::ptr::null_mut()) as c_int
}

/// ```c
/// #define BIO_set_retry_read(b) \
///     BIO_set_flags(b, (BIO_FLAGS_READ | BIO_FLAGS_SHOULD_RETRY))
/// ```
#[inline(always)]
pub unsafe fn BIO_set_retry_read(b: *mut BIO) {
    BIO_set_flags(b, BIO_FLAGS_READ | BIO_FLAGS_SHOULD_RETRY)
}

/// ```c
/// #define BIO_set_retry_write(b) \
///     BIO_set_flags(b, (BIO_FLAGS_WRITE | BIO_FLAGS_SHOULD_RETRY))
/// ```
#[inline(always)]
pub unsafe fn BIO_set_retry_write(b: *mut BIO) {
    BIO_set_flags(b, BIO_FLAGS_WRITE | BIO_FLAGS_SHOULD_RETRY)
}

/// ```c
/// #define BIO_clear_retry_flags(b) \
///     BIO_clear_flags(b, (BIO_FLAGS_RWS | BIO_FLAGS_SHOULD_RETRY))
/// ```
#[inline(always)]
pub unsafe fn BIO_clear_retry_flags(b: *mut BIO) {
    BIO_clear_flags(b, BIO_FLAGS_RWS | BIO_FLAGS_SHOULD_RETRY)
}

/* the flags are ints, as BIO_set_flags() and BIO_clear_flags() take them */
const _: () = {
    let _: c_int = BIO_FLAGS_READ;
    let _: c_int = BIO_FLAGS_WRITE;
    let _: c_int = BIO_FLAGS_RWS;
    let _: c_int = BIO_FLAGS_SHOULD_RETRY;
    let _: c_int = BIO_CTRL_INFO;
    let _: c_int = BIO_C_GET_BUF_MEM_PTR;
    let _: c_int = BIO_CTRL_SET_CLOSE;
};
