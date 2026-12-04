//! Twins of the macros of the lz4 library's <lz4.h> (added by e46).

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// ```c
/// #define LZ4_COMPRESSBOUND(isize)  ((unsigned)(isize) > (unsigned)LZ4_MAX_INPUT_SIZE ? 0 : (isize) + ((isize)/255) + 16)
/// ```
///
/// Every caller passes an int (access/transam/xloginsert.c: BLCKSZ); both
/// arms are then ints, and so is the result.  The sum wraps as the C's does
/// under -fwrapv (it cannot for an isize the test lets through).
#[inline(always)]
pub const fn LZ4_COMPRESSBOUND(isize: c_int) -> c_int {
    if isize as c_uint > LZ4_MAX_INPUT_SIZE as c_uint {
        0
    } else {
        isize.wrapping_add(isize / 255).wrapping_add(16)
    }
}
