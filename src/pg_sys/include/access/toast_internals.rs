//! Twins of the macros in src/include/access/toast_internals.h.

use core::ffi::*;

use crate::*;

/// Utilities for manipulation of header information for compressed
/// toast entries.
///
/// ```c
/// #define TOAST_COMPRESS_EXTSIZE(ptr) \
///     (((toast_compress_header *) (ptr))->tcinfo & VARLENA_EXTSIZE_MASK)
/// ```
///
/// tcinfo is a uint32 and VARLENA_EXTSIZE_MASK an unsigned int: a uint32.
#[inline(always)]
pub unsafe fn TOAST_COMPRESS_EXTSIZE<T>(ptr: *const T) -> uint32 {
    (*(ptr as *const toast_compress_header)).tcinfo & VARLENA_EXTSIZE_MASK
}

/// ```c
/// #define TOAST_COMPRESS_METHOD(ptr) \
///     (((toast_compress_header *) (ptr))->tcinfo >> VARLENA_EXTSIZE_BITS)
/// ```
///
/// A uint32 (the type of the shifted operand).
#[inline(always)]
pub unsafe fn TOAST_COMPRESS_METHOD<T>(ptr: *const T) -> uint32 {
    (*(ptr as *const toast_compress_header)).tcinfo >> VARLENA_EXTSIZE_BITS
}

/// ```c
/// #define TOAST_COMPRESS_SET_SIZE_AND_COMPRESS_METHOD(ptr, len, cm_method) \
///     do { \
///         Assert((len) > 0 && (len) <= VARLENA_EXTSIZE_MASK); \
///         Assert((cm_method) == TOAST_PGLZ_COMPRESSION_ID || \
///                (cm_method) == TOAST_LZ4_COMPRESSION_ID); \
///         ((toast_compress_header *) (ptr))->tcinfo = \
///             (len) | ((uint32) (cm_method) << VARLENA_EXTSIZE_BITS); \
///     } while (0)
/// ```
///
/// The one caller (toast_compress_datum) passes an int32 len and a
/// ToastCompressionId; `len | uint32` is computed in uint32, and
/// `(len) <= VARLENA_EXTSIZE_MASK` compares in unsigned int.
#[inline(always)]
pub unsafe fn TOAST_COMPRESS_SET_SIZE_AND_COMPRESS_METHOD<T>(
    ptr: *mut T,
    len: int32,
    cm_method: ToastCompressionId,
) {
    crate::Assert!(len > 0 && len as c_uint <= VARLENA_EXTSIZE_MASK);
    crate::Assert!(cm_method == TOAST_PGLZ_COMPRESSION_ID || cm_method == TOAST_LZ4_COMPRESSION_ID);
    (*(ptr as *mut toast_compress_header)).tcinfo =
        len as uint32 | ((cm_method as uint32) << VARLENA_EXTSIZE_BITS);
}
