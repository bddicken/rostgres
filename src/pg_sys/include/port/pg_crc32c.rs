//! Twins of the macros and inline functions in src/include/port/pg_crc32c.h.
//!
//! The header chooses the CRC-32C implementation with `#if`s on pg_config.h
//! symbols (USE_SSE42_CRC32C, USE_ARMV8_CRC32C, ...).  Bindgen follows the
//! same `#if`, so only the chosen branch's functions are in the bindings;
//! the twins carry every branch under the same symbols, which are
//! CONFIG_CFGS.  As in src/include/utils/pg_crc.h's twins, the macros that
//! take the CRC variable as an lvalue take its address.
//!
//! Where the header tests `pg_integer_constant_p(len)` (c.h defines it, and
//! HAVE_PG_INTEGER_CONSTANT_P, when HAVE__BUILTIN_CONSTANT_P is set), the C
//! compiler decides after inlining whether the length is a compile-time
//! constant.  A twin is an ordinary function and cannot know, so it always
//! takes the branch for a length that is not constant, which is the branch
//! the C takes for every caller passing a computed length.  Both branches
//! compute the same CRC; they differ only in which instructions do it.

#[allow(unused_imports)]
use core::ffi::*;

use crate::*;

/// `#define INIT_CRC32C(crc) ((crc) = 0xFFFFFFFF)`
#[inline(always)]
pub unsafe fn INIT_CRC32C(crc: *mut pg_crc32c) {
    *crc = 0xFFFFFFFF;
}

/// `#define EQ_CRC32C(c1, c2) ((c1) == (c2))`
#[inline(always)]
pub fn EQ_CRC32C(c1: pg_crc32c, c2: pg_crc32c) -> bool {
    c1 == c2
}

/// USE_SSE42_CRC32C:
///
/// ```c
/// static inline
/// pg_crc32c
/// pg_comp_crc32c_dispatch(pg_crc32c crc, const void *data, size_t len)
/// {
/// #ifdef HAVE_PG_INTEGER_CONSTANT_P
///     if (pg_integer_constant_p(len) && len < 32)
///     {
///         ... _mm_crc32_u64/u32/u8 over the bytes, inline ...
///         return crc;
///     }
///     else
///         /* Otherwise, use a runtime check for AVX-512 instructions. */
///         return pg_comp_crc32c(crc, data, len);
/// #else
///     return pg_comp_crc32c(crc, data, len);
/// #endif
/// }
/// ```
///
/// Both branches of the `#ifdef` call pg_comp_crc32c() for a length that is
/// not a constant (see the head of this file).
#[cfg(USE_SSE42_CRC32C)]
#[inline(always)]
pub unsafe fn pg_comp_crc32c_dispatch(
    crc: pg_crc32c,
    data: *const c_void,
    len: usize,
) -> pg_crc32c {
    let f = pg_comp_crc32c;
    f.unwrap_unchecked()(crc, data, len)
}

/// ```c
/// #define COMP_CRC32C(crc, data, len) \
///     ((crc) = pg_comp_crc32c_dispatch((crc), (data), (len)))
/// ```
#[cfg(USE_SSE42_CRC32C)]
#[inline(always)]
pub unsafe fn COMP_CRC32C<T>(crc: *mut pg_crc32c, data: *const T, len: usize) {
    *crc = pg_comp_crc32c_dispatch(*crc, data as *const c_void, len);
}

/// USE_SSE42_CRC32C_WITH_RUNTIME_CHECK, USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK,
/// and USE_ARMV8_CRC32C without HAVE_PG_INTEGER_CONSTANT_P:
///
/// ```c
/// #define COMP_CRC32C(crc, data, len) \
///     ((crc) = pg_comp_crc32c((crc), (data), (len)))
/// ```
///
/// USE_ARMV8_CRC32C with HAVE_PG_INTEGER_CONSTANT_P:
///
/// ```c
/// #define COMP_CRC32C(crc, data, len)                         \
///     ((crc) = pg_integer_constant_p(len) ?                   \
///         pg_comp_crc32c_armv8((crc), (data), (len)) :        \
///         pg_comp_crc32c((crc), (data), (len)))
/// ```
///
/// which calls pg_comp_crc32c() for a length that is not a constant (see
/// the head of this file).
#[cfg(all(
    not(USE_SSE42_CRC32C),
    any(
        USE_SSE42_CRC32C_WITH_RUNTIME_CHECK,
        USE_ARMV8_CRC32C,
        all(not(USE_LOONGARCH_CRC32C), USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK)
    )
))]
#[inline(always)]
pub unsafe fn COMP_CRC32C<T>(crc: *mut pg_crc32c, data: *const T, len: usize) {
    let f = pg_comp_crc32c;
    *crc = f.unwrap_unchecked()(*crc, data as *const c_void, len);
}

/// USE_LOONGARCH_CRC32C:
///
/// ```c
/// #define COMP_CRC32C(crc, data, len) \
///     ((crc) = pg_comp_crc32c_loongarch((crc), (data), (len)))
/// ```
#[cfg(all(
    not(USE_SSE42_CRC32C),
    not(USE_SSE42_CRC32C_WITH_RUNTIME_CHECK),
    not(USE_ARMV8_CRC32C),
    USE_LOONGARCH_CRC32C
))]
#[inline(always)]
pub unsafe fn COMP_CRC32C<T>(crc: *mut pg_crc32c, data: *const T, len: usize) {
    *crc = pg_comp_crc32c_loongarch(*crc, data as *const c_void, len);
}

/// Slicing-by-8, when none of the above is configured:
///
/// ```c
/// #define COMP_CRC32C(crc, data, len) \
///     ((crc) = pg_comp_crc32c_sb8((crc), (data), (len)))
/// ```
#[cfg(not(any(
    USE_SSE42_CRC32C,
    USE_SSE42_CRC32C_WITH_RUNTIME_CHECK,
    USE_ARMV8_CRC32C,
    USE_LOONGARCH_CRC32C,
    USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK
)))]
#[inline(always)]
pub unsafe fn COMP_CRC32C<T>(crc: *mut pg_crc32c, data: *const T, len: usize) {
    *crc = pg_comp_crc32c_sb8(*crc, data as *const c_void, len);
}

/// Every branch but slicing-by-8 on a big-endian machine:
///
/// `#define FIN_CRC32C(crc) ((crc) ^= 0xFFFFFFFF)`
#[cfg(any(
    USE_SSE42_CRC32C,
    USE_SSE42_CRC32C_WITH_RUNTIME_CHECK,
    USE_ARMV8_CRC32C,
    USE_LOONGARCH_CRC32C,
    USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK,
    not(WORDS_BIGENDIAN)
))]
#[inline(always)]
pub unsafe fn FIN_CRC32C(crc: *mut pg_crc32c) {
    *crc ^= 0xFFFFFFFF;
}

/// Slicing-by-8 on a big-endian machine, where the intermediate value is
/// kept in reverse byte order:
///
/// `#define FIN_CRC32C(crc) ((crc) = pg_bswap32(crc) ^ 0xFFFFFFFF)`
#[cfg(not(any(
    USE_SSE42_CRC32C,
    USE_SSE42_CRC32C_WITH_RUNTIME_CHECK,
    USE_ARMV8_CRC32C,
    USE_LOONGARCH_CRC32C,
    USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK,
    not(WORDS_BIGENDIAN)
)))]
#[inline(always)]
pub unsafe fn FIN_CRC32C(crc: *mut pg_crc32c) {
    *crc = pg_bswap32(*crc) ^ 0xFFFFFFFF;
}
