//! Twins of the macros in src/include/utils/pg_crc.h.
//!
//! The C macros take the CRC variable as an lvalue; the twins take its
//! address.

use core::ffi::*;

use crate::*;

/// CRC-32, the same used e.g. in Ethernet.
///
/// `#define INIT_TRADITIONAL_CRC32(crc) ((crc) = 0xFFFFFFFF)`
#[inline(always)]
pub unsafe fn INIT_TRADITIONAL_CRC32(crc: *mut pg_crc32) {
    *crc = 0xFFFFFFFF;
}

/// `#define FIN_TRADITIONAL_CRC32(crc) ((crc) ^= 0xFFFFFFFF)`
#[inline(always)]
pub unsafe fn FIN_TRADITIONAL_CRC32(crc: *mut pg_crc32) {
    *crc ^= 0xFFFFFFFF;
}

/// ```c
/// #define COMP_TRADITIONAL_CRC32(crc, data, len)  \
///     COMP_CRC32_NORMAL_TABLE(crc, data, len, pg_crc32_table)
/// ```
///
/// `len` is converted to uint32 by the initialization of `__len` in
/// COMP_CRC32_NORMAL_TABLE; the caller writes that conversion.
#[inline(always)]
pub unsafe fn COMP_TRADITIONAL_CRC32<T>(crc: *mut pg_crc32, data: *const T, len: uint32) {
    COMP_CRC32_NORMAL_TABLE(crc, data, len, &raw const pg_crc32_table);
}

/// Sarwate's algorithm, for use with a "normal" lookup table
///
/// ```c
/// #define COMP_CRC32_NORMAL_TABLE(crc, data, len, table)            \
/// do {                                                              \
///     const unsigned char *__data = (const unsigned char *) (data); \
///     uint32      __len = (len); \
///
///     while (__len-- > 0) \
///     { \
///         int     __tab_index = ((int) (crc) ^ *__data++) & 0xFF; \
///         (crc) = table[__tab_index] ^ ((crc) >> 8); \
///     } \
/// } while (0)
/// ```
#[inline(always)]
pub unsafe fn COMP_CRC32_NORMAL_TABLE<T>(
    crc: *mut pg_crc32,
    data: *const T,
    len: uint32,
    table: *const [uint32; 256],
) {
    let mut __data: *const c_uchar = data as *const c_uchar;
    let mut __len: uint32 = len;

    /* while (__len-- > 0): __len is not read after the loop */
    while __len > 0 {
        __len -= 1;
        /* the unsigned char is promoted to int for the ^ */
        let __tab_index: c_int = ((*crc) as c_int ^ *__data as c_int) & 0xFF;
        __data = __data.add(1);
        *crc = (*table)[__tab_index as usize] ^ ((*crc) >> 8);
    }
}

/// The CRC algorithm used for WAL et al in pre-9.5 versions.
///
/// `#define INIT_LEGACY_CRC32(crc) ((crc) = 0xFFFFFFFF)`
#[inline(always)]
pub unsafe fn INIT_LEGACY_CRC32(crc: *mut pg_crc32) {
    *crc = 0xFFFFFFFF;
}

/// `#define FIN_LEGACY_CRC32(crc) ((crc) ^= 0xFFFFFFFF)`
#[inline(always)]
pub unsafe fn FIN_LEGACY_CRC32(crc: *mut pg_crc32) {
    *crc ^= 0xFFFFFFFF;
}

/// ```c
/// #define COMP_LEGACY_CRC32(crc, data, len)    \
///     COMP_CRC32_REFLECTED_TABLE(crc, data, len, pg_crc32_table)
/// ```
///
/// `len` is converted to uint32 by the initialization of `__len` in
/// COMP_CRC32_REFLECTED_TABLE; the caller writes that conversion.
#[inline(always)]
pub unsafe fn COMP_LEGACY_CRC32<T>(crc: *mut pg_crc32, data: *const T, len: uint32) {
    COMP_CRC32_REFLECTED_TABLE(crc, data, len, &raw const pg_crc32_table);
}

/// Sarwate's algorithm, for use with a "reflected" lookup table (but in the
/// legacy algorithm, we actually use it on a "normal" table, see above)
///
/// ```c
/// #define COMP_CRC32_REFLECTED_TABLE(crc, data, len, table) \
/// do {                                                              \
///     const unsigned char *__data = (const unsigned char *) (data); \
///     uint32      __len = (len); \
///
///     while (__len-- > 0) \
///     { \
///         int     __tab_index = ((int) ((crc) >> 24) ^ *__data++) & 0xFF; \
///         (crc) = table[__tab_index] ^ ((crc) << 8); \
///     } \
/// } while (0)
/// ```
#[inline(always)]
pub unsafe fn COMP_CRC32_REFLECTED_TABLE<T>(
    crc: *mut pg_crc32,
    data: *const T,
    len: uint32,
    table: *const [uint32; 256],
) {
    let mut __data: *const c_uchar = data as *const c_uchar;
    let mut __len: uint32 = len;

    /* while (__len-- > 0): __len is not read after the loop */
    while __len > 0 {
        __len -= 1;
        /* the unsigned char is promoted to int for the ^ */
        let __tab_index: c_int = (((*crc) >> 24) as c_int ^ *__data as c_int) & 0xFF;
        __data = __data.add(1);
        *crc = (*table)[__tab_index as usize] ^ ((*crc) << 8);
    }
}
