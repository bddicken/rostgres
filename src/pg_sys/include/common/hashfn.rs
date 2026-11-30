//! Twins of the inline functions in src/include/common/hashfn.h.

use core::ffi::{c_int, c_uchar};

use crate::{
    Datum, UInt32GetDatum, UInt64GetDatum, hash_bytes, hash_bytes_extended, hash_bytes_uint32,
    hash_bytes_uint32_extended, uint32, uint64,
};

/// Rotate the high 32 bits and the low 32 bits separately.  The standard
/// hash function sometimes rotates the low 32 bits by one bit when
/// combining elements.  We want extended hash functions to be compatible with
/// that algorithm when the seed is 0, so we can't just do a normal rotation.
/// This works, though.
#[inline(always)]
pub fn ROTATE_HIGH_AND_LOW_32BITS(v: uint64) -> uint64 {
    ((v << 1) & 0xfffffffefffffffe) | ((v >> 31) & 0x100000001)
}

/// Note: this is the same as hash_bytes, but returns a Datum.
#[inline(always)]
pub unsafe fn hash_any(k: *const c_uchar, keylen: c_int) -> Datum {
    UInt32GetDatum(hash_bytes(k, keylen))
}

#[inline(always)]
pub unsafe fn hash_any_extended(k: *const c_uchar, keylen: c_int, seed: uint64) -> Datum {
    UInt64GetDatum(hash_bytes_extended(k, keylen, seed))
}

#[inline(always)]
pub unsafe fn hash_uint32(k: uint32) -> Datum {
    UInt32GetDatum(hash_bytes_uint32(k))
}

#[inline(always)]
pub unsafe fn hash_uint32_extended(k: uint32, seed: uint64) -> Datum {
    UInt64GetDatum(hash_bytes_uint32_extended(k, seed))
}

/// Combine two 32-bit hash values, resulting in another hash value, with
/// decent bit mixing.
///
/// Similar to boost's hash_combine().
#[inline(always)]
pub fn hash_combine(mut a: uint32, b: uint32) -> uint32 {
    a ^= b
        .wrapping_add(0x9e3779b9)
        .wrapping_add(a << 6)
        .wrapping_add(a >> 2);
    a
}

/// Combine two 64-bit hash values, resulting in another hash value, using the
/// same kind of technique as hash_combine().  Testing shows that this also
/// produces good bit mixing.
#[inline(always)]
pub fn hash_combine64(mut a: uint64, b: uint64) -> uint64 {
    /* 0x49a0f4dd15e5a8e3 is 64bit random data */
    a ^= b
        .wrapping_add(0x49a0f4dd15e5a8e3)
        .wrapping_add(a << 54)
        .wrapping_add(a >> 7);
    a
}

/// Simple inline murmur hash implementation hashing a 32 bit integer, for
/// performance.
#[inline(always)]
pub fn murmurhash32(data: uint32) -> uint32 {
    let mut h: uint32 = data;

    h ^= h >> 16;
    h = h.wrapping_mul(0x85ebca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2ae35);
    h ^= h >> 16;
    h
}

/// 64-bit variant
#[inline(always)]
pub fn murmurhash64(data: uint64) -> uint64 {
    let mut h: uint64 = data;

    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ceb9fe1a85ec53);
    h ^= h >> 33;
    h
}
