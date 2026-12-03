//! Twins of the macros and inline functions in src/include/storage/fd.h.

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

/// ```c
/// #if defined(O_DIRECT)
/// #define     PG_O_DIRECT O_DIRECT
/// #elif defined(F_NOCACHE)
/// #define     PG_O_DIRECT 0x80000000
/// #define     PG_O_DIRECT_USE_F_NOCACHE
/// #else
/// #define     PG_O_DIRECT 0
/// #endif
/// ```
///
/// The type follows the branch: O_DIRECT is an int (glibc's `0200000` on
/// arm64, `040000` on x86-64), `0x80000000` does not fit an int and is an
/// unsigned int (macOS), `0` is an int.  Bindgen gives the macro an i64.
/// On Linux, O_DIRECT exists only under _GNU_SOURCE, which the C has and
/// the bindings do not: libc.rs gives it.
#[cfg(all(O_DIRECT, target_os = "linux"))]
pub const PG_O_DIRECT: c_int = crate::libc::O_DIRECT;
/// See the first PG_O_DIRECT.
#[cfg(all(O_DIRECT, not(target_os = "linux")))]
pub const PG_O_DIRECT: c_int = O_DIRECT;
/// See the first PG_O_DIRECT.
#[cfg(all(not(O_DIRECT), F_NOCACHE))]
pub const PG_O_DIRECT: c_uint = 0x80000000;
/// See the first PG_O_DIRECT.
#[cfg(all(not(O_DIRECT), not(F_NOCACHE)))]
pub const PG_O_DIRECT: c_int = 0;

/*
 * The value we defined to stand in for O_DIRECT when simulating it with
 * F_NOCACHE had better not collide with any of the standard flags.
 */
#[cfg(all(not(O_DIRECT), F_NOCACHE))]
const _: () = assert!(
    (PG_O_DIRECT
        & (O_APPEND
            | O_CLOEXEC
            | O_CREAT
            | O_DSYNC
            | O_EXCL
            | O_RDWR
            | O_RDONLY
            | O_SYNC
            | O_TRUNC
            | O_WRONLY) as c_uint)
        == 0,
    "PG_O_DIRECT value collides with standard flag"
);

/// ```c
/// static inline ssize_t
/// FileRead(File file, void *buffer, size_t amount, pgoff_t offset,
///          uint32 wait_event_info)
/// ```
#[inline(always)]
pub unsafe fn FileRead(
    file: File,
    buffer: *mut c_void,
    amount: usize,
    offset: pgoff_t,
    wait_event_info: uint32,
) -> isize {
    let iov: iovec = iovec {
        iov_base: buffer,
        iov_len: amount,
    };

    FileReadV(file, &iov, 1, offset, wait_event_info)
}

/// ```c
/// static inline ssize_t
/// FileWrite(File file, const void *buffer, size_t amount, pgoff_t offset,
///           uint32 wait_event_info)
/// ```
#[inline(always)]
pub unsafe fn FileWrite(
    file: File,
    buffer: *const c_void,
    amount: usize,
    offset: pgoff_t,
    wait_event_info: uint32,
) -> isize {
    let iov: iovec = iovec {
        /* unconstify(void *, buffer) */
        iov_base: buffer as *mut c_void,
        iov_len: amount,
    };

    FileWriteV(file, &iov, 1, offset, wait_event_info)
}
