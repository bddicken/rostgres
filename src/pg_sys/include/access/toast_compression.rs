//! Twins of the macros in src/include/access/toast_compression.h.

use core::ffi::*;

use crate::*;

/// `InvalidCompressionMethod` is the character literal `'\0'`, an `int` in
/// C; the column it is compared with (`attcompression`) is a `char`.
///
/// `#define CompressionMethodIsValid(cm)  ((cm) != InvalidCompressionMethod)`
#[inline(always)]
pub fn CompressionMethodIsValid(cm: c_char) -> bool {
    cm as c_int != InvalidCompressionMethod as c_int
}
