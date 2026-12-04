//! Twins of the macros of zlib's <zlib.h> (added by e50).

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/* added by e50 */

/// ```c
/// #  define deflateInit2(strm, level, method, windowBits, memLevel, strategy) \
///           deflateInit2_((strm),(level),(method),(windowBits),(memLevel),\
///                         (strategy), ZLIB_VERSION, (int)sizeof(z_stream))
/// ```
///
/// (zlib 1.2.12, the macOS SDK's <zlib.h>, in its `#else` of
/// `#ifdef Z_PREFIX_SET`, which no Postgres build defines; under
/// Z_PREFIX_SET the macro is z_deflateInit2, with the same expansion.)
/// ZLIB_VERSION is the version string of the header the build reads, as in
/// the C.
#[inline(always)]
pub unsafe fn deflateInit2(
    strm: z_streamp,
    level: c_int,
    method: c_int,
    windowBits: c_int,
    memLevel: c_int,
    strategy: c_int,
) -> c_int {
    deflateInit2_(
        strm,
        level,
        method,
        windowBits,
        memLevel,
        strategy,
        ZLIB_VERSION.as_ptr(),
        core::mem::size_of::<z_stream>() as c_int,
    )
}
