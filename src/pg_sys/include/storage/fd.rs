//! Twins of the macros in src/include/storage/fd.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// On Windows, we have to interpret EACCES as possibly meaning the same as
/// ENOENT, because if a file is unlinked-but-not-yet-gone on that platform,
/// that's what you get.  Ugh.  This code is designed so that we don't
/// actually believe these cases are okay without further evidence (namely,
/// a pending fsync request getting canceled ... see ProcessSyncRequests).
///
/// ```c
/// #ifndef WIN32
/// #define FILE_POSSIBLY_DELETED(err)  ((err) == ENOENT)
/// #else
/// #define FILE_POSSIBLY_DELETED(err)  ((err) == ENOENT || (err) == EACCES)
/// #endif
/// ```
#[cfg(not(windows))]
#[inline(always)]
pub fn FILE_POSSIBLY_DELETED(err: c_int) -> bool {
    err == crate::libc::ENOENT
}

/// See the other branch.
#[cfg(windows)]
#[inline(always)]
pub fn FILE_POSSIBLY_DELETED(err: c_int) -> bool {
    err == crate::libc::ENOENT || err == crate::libc::EACCES
}
