//! Twins of the inline functions in src/include/common/hashfn_unstable.h.
//!
//! Only what ported files use so far: the incremental interface's
//! fasthash_init, fasthash_mix, fasthash_combine, fasthash_accum,
//! fasthash_final64 and fasthash_reduce32, and the standalone fasthash64
//! and fasthash32 built on them.  The string functions (fasthash_accum_cstring
//! and its helpers, hash_string) are for the first port that needs them.

use core::ffi::*;

use crate::*;

/// `#define FH_SIZEOF_ACCUM sizeof(uint64)`: a size_t, which bindgen would
/// make an i32.
pub const FH_SIZEOF_ACCUM: usize = core::mem::size_of::<uint64>();

/*
 * Initialize the hash state.
 *
 * 'seed' can be zero.
 */
/// ```c
/// static inline void
/// fasthash_init(fasthash_state *hs, uint64 seed)
/// {
///     memset(hs, 0, sizeof(fasthash_state));
///     hs->hash = seed ^ 0x880355f21e6d1965;
/// }
/// ```
#[inline(always)]
pub unsafe fn fasthash_init(hs: *mut fasthash_state, seed: uint64) {
    crate::libc::memset(
        hs.cast::<c_void>(),
        0,
        core::mem::size_of::<fasthash_state>() as _,
    );
    (*hs).hash = seed ^ 0x880355f21e6d1965;
}

/* both the finalizer and part of the combining step */
/// ```c
/// static inline uint64
/// fasthash_mix(uint64 h, uint64 tweak)
/// {
///     h ^= (h >> 23) + tweak;
///     h *= 0x2127599bf4325c37;
///     h ^= h >> 47;
///     return h;
/// }
/// ```
#[inline(always)]
pub fn fasthash_mix(mut h: uint64, tweak: uint64) -> uint64 {
    h ^= (h >> 23).wrapping_add(tweak);
    h = h.wrapping_mul(0x2127599bf4325c37);
    h ^= h >> 47;
    h
}

/* combine one chunk of input into the hash */
/// ```c
/// static inline void
/// fasthash_combine(fasthash_state *hs)
/// {
///     hs->hash ^= fasthash_mix(hs->accum, 0);
///     hs->hash *= 0x880355f21e6d1965;
/// }
/// ```
#[inline(always)]
pub unsafe fn fasthash_combine(hs: *mut fasthash_state) {
    (*hs).hash ^= fasthash_mix((*hs).accum, 0);
    (*hs).hash = (*hs).hash.wrapping_mul(0x880355f21e6d1965);
}

/* accumulate up to 8 bytes of input and combine it into the hash */
///
/// `k` is a `const char *`: each `(uint64) k[i]` converts a `char`, which
/// sign-extends where `char` is signed, as `c_char as uint64` does.  The
/// cases that fall through in the C (`pg_fallthrough`) are written as a
/// chain of `if len >= n`, which runs the same statements in the same order.
#[inline(always)]
pub unsafe fn fasthash_accum(hs: *mut fasthash_state, k: *const c_char, len: usize) {
    let lower_four: uint32;

    Assert!(len <= FH_SIZEOF_ACCUM);
    (*hs).accum = 0;

    /*
     * For consistency, bytewise loads must match the platform's endianness.
     */
    #[cfg(WORDS_BIGENDIAN)]
    {
        match len {
            8 => {
                crate::libc::memcpy(
                    (&raw mut (*hs).accum).cast::<c_void>(),
                    k.cast::<c_void>(),
                    8,
                );
            }
            1..=7 => {
                if len >= 5 {
                    if len >= 7 {
                        (*hs).accum |= (*k.add(6) as uint64) << 8;
                    }
                    if len >= 6 {
                        (*hs).accum |= (*k.add(5) as uint64) << 16;
                    }
                    (*hs).accum |= (*k.add(4) as uint64) << 24;
                }
                if len >= 4 {
                    lower_four = core::ptr::read_unaligned(k.cast::<uint32>());
                    (*hs).accum |= (lower_four as uint64) << 32;
                } else {
                    if len >= 3 {
                        (*hs).accum |= (*k.add(2) as uint64) << 40;
                    }
                    if len >= 2 {
                        (*hs).accum |= (*k.add(1) as uint64) << 48;
                    }
                    (*hs).accum |= (*k.add(0) as uint64) << 56;
                }
            }
            0 => return,
            _ => {}
        }
    }
    #[cfg(not(WORDS_BIGENDIAN))]
    {
        match len {
            8 => {
                crate::libc::memcpy(
                    (&raw mut (*hs).accum).cast::<c_void>(),
                    k.cast::<c_void>(),
                    8,
                );
            }
            1..=7 => {
                if len >= 5 {
                    if len >= 7 {
                        (*hs).accum |= (*k.add(6) as uint64) << 48;
                    }
                    if len >= 6 {
                        (*hs).accum |= (*k.add(5) as uint64) << 40;
                    }
                    (*hs).accum |= (*k.add(4) as uint64) << 32;
                }
                if len >= 4 {
                    lower_four = core::ptr::read_unaligned(k.cast::<uint32>());
                    (*hs).accum |= lower_four as uint64;
                } else {
                    if len >= 3 {
                        (*hs).accum |= (*k.add(2) as uint64) << 16;
                    }
                    if len >= 2 {
                        (*hs).accum |= (*k.add(1) as uint64) << 8;
                    }
                    (*hs).accum |= *k.add(0) as uint64;
                }
            }
            0 => return,
            _ => {}
        }
    }

    fasthash_combine(hs);
}

/*
 * The finalizer
 *
 * 'tweak' is intended to be the input length when the caller doesn't know
 * the length ahead of time, such as for NUL-terminated strings, otherwise
 * zero.
 */
/// ```c
/// static inline uint64
/// fasthash_final64(fasthash_state *hs, uint64 tweak)
/// {
///     return fasthash_mix(hs->hash, tweak);
/// }
/// ```
#[inline(always)]
pub unsafe fn fasthash_final64(hs: *mut fasthash_state, tweak: uint64) -> uint64 {
    fasthash_mix((*hs).hash, tweak)
}

/*
 * Reduce a 64-bit hash to a 32-bit hash.
 *
 * This optional step provides a bit more additional mixing compared to
 * just taking the lower 32-bits.
 */
/// ```c
/// static inline uint32
/// fasthash_reduce32(uint64 h)
/// {
///     return h - (h >> 32);
/// }
/// ```
#[inline(always)]
pub fn fasthash_reduce32(h: uint64) -> uint32 {
    /*
     * Convert the 64-bit hashcode to Fermat residue, which shall retain
     * information from both the higher and lower parts of hashcode.
     */
    h.wrapping_sub(h >> 32) as uint32
}

/* Standalone functions */

/*
 * The original fasthash64 function, re-implemented using the incremental
 * interface. Returns the same 64-bit hashcode as the original,
 * at least on little-endian machines. 'len' controls not only how
 * many bytes to hash, but also modifies the internal seed.
 * 'seed' can be zero.
 */
#[inline(always)]
pub unsafe fn fasthash64(mut k: *const c_char, mut len: usize, seed: uint64) -> uint64 {
    let mut hs: fasthash_state = fasthash_state { accum: 0, hash: 0 }; /* uninitialized in the C */

    fasthash_init(&raw mut hs, 0);

    /* re-initialize the seed according to input length */
    hs.hash = seed ^ (len as uint64).wrapping_mul(0x880355f21e6d1965);

    while len >= FH_SIZEOF_ACCUM {
        fasthash_accum(&raw mut hs, k, FH_SIZEOF_ACCUM);
        k = k.add(FH_SIZEOF_ACCUM);
        len -= FH_SIZEOF_ACCUM;
    }

    fasthash_accum(&raw mut hs, k, len);

    /*
     * Since we already mixed the input length into the seed, we can just pass
     * zero here. This matches upstream behavior as well.
     */
    fasthash_final64(&raw mut hs, 0)
}

/* like fasthash64, but returns a 32-bit hashcode */
#[inline(always)]
pub unsafe fn fasthash32(k: *const c_char, len: usize, seed: uint64) -> uint32 {
    fasthash_reduce32(fasthash64(k, len, seed))
}
