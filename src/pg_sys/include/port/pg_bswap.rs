//! Twins of the macros and inline functions in src/include/port/pg_bswap.h.
//!
//! Note that all of these functions accept unsigned integers as arguments and
//! return the same.  Use caution when using these wrapper macros with signed
//! integers.

use crate::*;

/// implementation of uint64 pg_bswap64(uint64)
///
/// The header has three bodies for this: `__builtin_bswap64(x)` where
/// configure found it, `_byteswap_uint64(x)` under MSVC, and eight shifts
/// and masks otherwise.  All three reverse the byte order of `x` and are
/// defined for every input, so there is nothing for the twin to choose:
/// `swap_bytes()` is the builtin.
#[inline(always)]
pub fn pg_bswap64(x: uint64) -> uint64 {
    x.swap_bytes()
}

/*
 * Portable and fast equivalents for ntohs, ntohl, htons, htonl,
 * additionally extended to 64 bits.
 *
 * The header chooses on WORDS_BIGENDIAN, which pg_config.h defines exactly
 * when the target is big-endian.
 */

/// `#define pg_hton64(x) (x)`
#[cfg(target_endian = "big")]
#[inline(always)]
pub fn pg_hton64(x: uint64) -> uint64 {
    x
}

/// `#define pg_hton64(x) pg_bswap64(x)`
#[cfg(target_endian = "little")]
#[inline(always)]
pub fn pg_hton64(x: uint64) -> uint64 {
    pg_bswap64(x)
}
