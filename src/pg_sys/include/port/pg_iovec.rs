//! Twins of the macros and inline functions in src/include/port/pg_iovec.h.
//!
//! The header's WIN32 branch (its own struct iovec) has no twin: the Rust
//! port supports only Unix-like targets so far, where `struct iovec`,
//! `pread()`, `preadv()`, `pwrite()` and `pwritev()` come from the system
//! headers (SYSTEM_ALLOWLIST in build.rs).  `PG_IOV_MAX`, `Min(IOV_MAX,
//! 128)`, is an `int` constant that bindgen evaluates itself.

use core::ffi::*;

use crate::*;

/// ```c
/// static inline ssize_t
/// pg_preadv(int fd, const struct iovec *iov, int iovcnt, pgoff_t offset)
/// {
/// #if HAVE_DECL_PREADV
///     /*
///      * Avoid a small amount of argument copying overhead in the kernel if
///      * there is only one iovec.
///      */
///     if (iovcnt == 1)
///         return pread(fd, iov[0].iov_base, iov[0].iov_len, offset);
///     else
///         return preadv(fd, iov, iovcnt, offset);
/// #else
///     ssize_t     sum = 0;
///     ssize_t     part;
///
///     for (int i = 0; i < iovcnt; ++i)
///     {
///         part = pg_pread(fd, iov[i].iov_base, iov[i].iov_len, offset);
///         if (part < 0)
///         {
///             if (i == 0)
///                 return -1;
///             else
///                 return sum;
///         }
///         sum += part;
///         offset += part;
///         if ((size_t) part < iov[i].iov_len)
///             return sum;
///     }
///     return sum;
/// #endif
/// }
/// ```
///
/// `#if HAVE_DECL_PREADV` tests the value pg_config.h gives (0 or 1), so it
/// is an `if` on the constant and both branches are compiled (RULES.md
/// section 4).  `sum` and `offset` grow by at most the bytes read, which the
/// kernel bounds by the buffers' total length.
#[inline(always)]
pub unsafe fn pg_preadv(fd: c_int, iov: *const iovec, iovcnt: c_int, mut offset: pgoff_t) -> isize {
    if HAVE_DECL_PREADV != 0 {
        /*
         * Avoid a small amount of argument copying overhead in the kernel if
         * there is only one iovec.
         */
        if iovcnt == 1 {
            pread(fd, (*iov).iov_base, (*iov).iov_len, offset)
        } else {
            preadv(fd, iov, iovcnt, offset)
        }
    } else {
        let mut sum: isize = 0;
        let mut part: isize;

        let mut i: c_int = 0;
        while i < iovcnt {
            let iov_i: *const iovec = iov.add(i as usize);
            part = pg_pread(fd, (*iov_i).iov_base, (*iov_i).iov_len, offset);
            if part < 0 {
                if i == 0 {
                    return -1;
                } else {
                    return sum;
                }
            }
            sum = sum.wrapping_add(part);
            offset = offset.wrapping_add(part as pgoff_t);
            if (part as usize) < (*iov_i).iov_len as usize {
                return sum;
            }
            i += 1;
        }
        sum
    }
}

/// ```c
/// static inline ssize_t
/// pg_pwritev(int fd, const struct iovec *iov, int iovcnt, pgoff_t offset)
/// {
/// #if HAVE_DECL_PWRITEV
///     /*
///      * Avoid a small amount of argument copying overhead in the kernel if
///      * there is only one iovec.
///      */
///     if (iovcnt == 1)
///         return pwrite(fd, iov[0].iov_base, iov[0].iov_len, offset);
///     else
///         return pwritev(fd, iov, iovcnt, offset);
/// #else
///     ssize_t     sum = 0;
///     ssize_t     part;
///
///     for (int i = 0; i < iovcnt; ++i)
///     {
///         part = pg_pwrite(fd, iov[i].iov_base, iov[i].iov_len, offset);
///         if (part < 0)
///         {
///             if (i == 0)
///                 return -1;
///             else
///                 return sum;
///         }
///         sum += part;
///         offset += part;
///         if ((size_t) part < iov[i].iov_len)
///             return sum;
///     }
///     return sum;
/// #endif
/// }
/// ```
///
/// As pg_preadv.
#[inline(always)]
pub unsafe fn pg_pwritev(
    fd: c_int,
    iov: *const iovec,
    iovcnt: c_int,
    mut offset: pgoff_t,
) -> isize {
    if HAVE_DECL_PWRITEV != 0 {
        /*
         * Avoid a small amount of argument copying overhead in the kernel if
         * there is only one iovec.
         */
        if iovcnt == 1 {
            pwrite(fd, (*iov).iov_base, (*iov).iov_len, offset)
        } else {
            pwritev(fd, iov, iovcnt, offset)
        }
    } else {
        let mut sum: isize = 0;
        let mut part: isize;

        let mut i: c_int = 0;
        while i < iovcnt {
            let iov_i: *const iovec = iov.add(i as usize);
            part = pg_pwrite(fd, (*iov_i).iov_base, (*iov_i).iov_len, offset);
            if part < 0 {
                if i == 0 {
                    return -1;
                } else {
                    return sum;
                }
            }
            sum = sum.wrapping_add(part);
            offset = offset.wrapping_add(part as pgoff_t);
            if (part as usize) < (*iov_i).iov_len as usize {
                return sum;
            }
            i += 1;
        }
        sum
    }
}
