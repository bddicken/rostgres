//! Twins of the macros and inline functions in src/include/port/pg_bswap.h.
//!
//! Note that all of these functions accept unsigned integers as arguments and
//! return the same.  Use caution when using these wrapper macros with signed
//! integers.

use crate::*;

/// implementation of uint16 pg_bswap16(uint16)
///
/// The header has three bodies for this: `__builtin_bswap16(x)` where
/// configure found it, `_byteswap_ushort(x)` under MSVC, and two shifts and
/// masks otherwise.  All three swap the two bytes of `x` and are defined for
/// every input; `swap_bytes()` is the builtin.
#[inline(always)]
pub fn pg_bswap16(x: uint16) -> uint16 {
    x.swap_bytes()
}

/// `#define pg_hton16(x) (x)`
#[cfg(target_endian = "big")]
#[inline(always)]
pub fn pg_hton16(x: uint16) -> uint16 {
    x
}

/// `#define pg_hton16(x) pg_bswap16(x)`
#[cfg(target_endian = "little")]
#[inline(always)]
pub fn pg_hton16(x: uint16) -> uint16 {
    pg_bswap16(x)
}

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

/// implementation of uint32 pg_bswap32(uint32)
///
/// As for pg_bswap64, the header's three bodies (`__builtin_bswap32(x)`,
/// `_byteswap_ulong(x)`, and shifts and masks) all reverse the byte order of
/// `x` for every input; `swap_bytes()` is the builtin.
#[inline(always)]
pub fn pg_bswap32(x: uint32) -> uint32 {
    x.swap_bytes()
}

/// `#define pg_hton32(x) (x)`
#[cfg(target_endian = "big")]
#[inline(always)]
pub fn pg_hton32(x: uint32) -> uint32 {
    x
}

/// `#define pg_hton32(x) pg_bswap32(x)`
#[cfg(target_endian = "little")]
#[inline(always)]
pub fn pg_hton32(x: uint32) -> uint32 {
    pg_bswap32(x)
}

/// `#define pg_ntoh16(x) (x)`
#[cfg(target_endian = "big")]
#[inline(always)]
pub fn pg_ntoh16(x: uint16) -> uint16 {
    x
}

/// `#define pg_ntoh16(x) pg_bswap16(x)`
#[cfg(target_endian = "little")]
#[inline(always)]
pub fn pg_ntoh16(x: uint16) -> uint16 {
    pg_bswap16(x)
}

/// `#define pg_ntoh32(x) (x)`
#[cfg(target_endian = "big")]
#[inline(always)]
pub fn pg_ntoh32(x: uint32) -> uint32 {
    x
}

/// `#define pg_ntoh32(x) pg_bswap32(x)`
#[cfg(target_endian = "little")]
#[inline(always)]
pub fn pg_ntoh32(x: uint32) -> uint32 {
    pg_bswap32(x)
}

/// `#define pg_ntoh64(x) (x)`
#[cfg(target_endian = "big")]
#[inline(always)]
pub fn pg_ntoh64(x: uint64) -> uint64 {
    x
}

/// `#define pg_ntoh64(x) pg_bswap64(x)`
#[cfg(target_endian = "little")]
#[inline(always)]
pub fn pg_ntoh64(x: uint64) -> uint64 {
    pg_bswap64(x)
}

/// Rearrange the bytes of a Datum from big-endian order into the native byte
/// order.  On big-endian machines, this does nothing at all.
///
/// `#define DatumBigEndianToNative(x) (x)`
#[cfg(target_endian = "big")]
#[inline(always)]
pub fn DatumBigEndianToNative(x: Datum) -> Datum {
    x
}

/// `#define DatumBigEndianToNative(x) UInt64GetDatum(pg_bswap64(DatumGetUInt64(x)))`
#[cfg(target_endian = "little")]
#[inline(always)]
pub fn DatumBigEndianToNative(x: Datum) -> Datum {
    UInt64GetDatum(pg_bswap64(DatumGetUInt64(x)))
}
