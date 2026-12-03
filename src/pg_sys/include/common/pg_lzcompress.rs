//! Twins of the macros in src/include/common/pg_lzcompress.h.

#[allow(unused_imports)]
use core::ffi::*;

use crate::*;

/// PGLZ_MAX_OUTPUT -
///
///      Macro to compute the buffer size required by pglz_compress().
///      We allow 4 bytes for overrun before detecting compression failure.
///
/// `#define PGLZ_MAX_OUTPUT(_dlen)  ((_dlen) + 4)`
///
/// Every caller passes an int32 (toast_compression.c: the value's size), so
/// the sum is an int; it wraps as the C's does under -fwrapv.
#[inline(always)]
pub const fn PGLZ_MAX_OUTPUT(_dlen: int32) -> int32 {
    _dlen.wrapping_add(4)
}
