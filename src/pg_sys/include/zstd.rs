//! Twins of the macros of the zstd library's <zstd.h> (added by e46).

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// ```c
/// #define ZSTD_MAX_INPUT_SIZE ((sizeof(size_t)==8) ? 0xFF00FF00FF00FF00ULL : 0xFF00FF00U)
/// ```
///
/// An unsigned long long (the arms are converted to it).
pub const ZSTD_MAX_INPUT_SIZE: c_ulonglong = if core::mem::size_of::<usize>() == 8 {
    0xFF00FF00FF00FF00
} else {
    0xFF00FF00 as c_ulonglong
};

/// ```c
/// #define ZSTD_COMPRESSBOUND(srcSize)   (((size_t)(srcSize) >= ZSTD_MAX_INPUT_SIZE) ? 0 : (srcSize) + ((srcSize)>>8) + (((srcSize) < (128<<10)) ? (((128<<10) - (srcSize)) >> 11) /* margin, from 64 to 0 */ : 0))  /* this formula ensures that bound(A) + bound(B) <= bound(A+B) as long as A and B >= 128 KB */
/// ```
///
/// Every caller passes an int (access/transam/xloginsert.c: BLCKSZ); the
/// arms are then ints, and so is the result.  The int is converted to
/// size_t, then to unsigned long long, for the test.  The sums wrap as the
/// C's do under -fwrapv.
#[inline(always)]
pub const fn ZSTD_COMPRESSBOUND(srcSize: c_int) -> c_int {
    if srcSize as usize as c_ulonglong >= ZSTD_MAX_INPUT_SIZE {
        0
    } else {
        srcSize
            .wrapping_add(srcSize >> 8)
            .wrapping_add(if srcSize < (128 << 10) {
                /* margin, from 64 to 0 */
                (128_i32 << 10).wrapping_sub(srcSize) >> 11
            } else {
                0
            })
    }
}
