//! Twins of the inline functions in src/include/port/pg_bitutils.h.
//!
//! The header chooses each function's body with #ifdefs: a compiler builtin
//! where configure found one, _BitScanReverse and friends under MSVC, and a
//! table-driven loop otherwise.  The twins here carry over the builtin
//! branch, which is the one gcc and clang builds take.  The assertion below
//! fails the build if pg_config.h says this platform takes another.

use core::ffi::*;

use crate::*;

const _: () = assert!(HAVE__BUILTIN_CLZ == 1);

/// ```c
/// #ifdef _MSC_VER
/// ...
/// #define HAVE_BITSCAN_REVERSE
/// #else
/// ...
/// #if defined(HAVE__BUILTIN_CLZ)
/// #define HAVE_BITSCAN_REVERSE
/// #endif
/// #endif                          /* _MSC_VER */
/// ```
///
/// A symbol the header derives from pg_config.h, tested with #ifdef by
/// callers (aset.c).  It is a bool constant, so that the callers compile both
/// branches (RULES.md, section 4); MSVC is not a supported compiler for this
/// tree.  The assertion above makes it true in every build that compiles.
pub const HAVE_BITSCAN_REVERSE: bool = HAVE__BUILTIN_CLZ == 1;

/// pg_leftmost_one_pos32
///      Returns the position of the most significant set bit in "word",
///      measured from the least significant bit.  word must not be 0.
///
/// The C is `31 - __builtin_clz(word)`.  For a nonzero word that is exactly
/// `31 - word.leading_zeros()`.
///
/// __builtin_clz(0) is undefined.  In an assert-enabled build the Assert
/// traps first, as in C.  Without assertions the twin returns -1
/// (leading_zeros() of zero is 32), which is what the C function compiled
/// on its own returns on aarch64, where the clz instruction gives 32.  The C
/// compiler is free to produce something else where it inlines the function,
/// so no caller may depend on that value, here or in C.
#[inline(always)]
pub unsafe fn pg_leftmost_one_pos32(word: uint32) -> c_int {
    Assert!(word != 0);

    31 - word.leading_zeros() as c_int
}

/// pg_leftmost_one_pos64
///      As above, but for a 64-bit word.
///
/// The C is `63 - __builtin_clzl(word)` where SIZEOF_LONG is 8 and
/// `63 - __builtin_clzll(word)` where SIZEOF_LONG_LONG is 8.  Either way the
/// builtin counts the leading zeros of a 64-bit value, which for a nonzero
/// word is exactly `word.leading_zeros()`.  As for pg_leftmost_one_pos32, a
/// zero word traps on the Assert in an assert-enabled build and otherwise
/// gives -1, a value no caller may depend on.
#[inline(always)]
pub unsafe fn pg_leftmost_one_pos64(word: uint64) -> c_int {
    Assert!(word != 0);

    63 - word.leading_zeros() as c_int
}

/// pg_rightmost_one_pos32
///      Returns the position of the least significant set bit in "word",
///      measured from the least significant bit.  word must not be 0.
///
/// The C is `__builtin_ctz(word)` (the HAVE__BUILTIN_CTZ branch, asserted
/// below).  For a nonzero word that is exactly `word.trailing_zeros()`.  A
/// zero word traps on the Assert in an assert-enabled build; without
/// assertions the builtin is undefined and the twin gives 32, a value no
/// caller may depend on.
#[inline(always)]
pub unsafe fn pg_rightmost_one_pos32(word: uint32) -> c_int {
    Assert!(word != 0);

    word.trailing_zeros() as c_int
}

const _: () = assert!(HAVE__BUILTIN_CTZ == 1);

/// pg_rightmost_one_pos64
///      As above, but for a 64-bit word.
///
/// The C is `__builtin_ctzl(word)` where SIZEOF_LONG is 8 and
/// `__builtin_ctzll(word)` where SIZEOF_LONG_LONG is 8.  Either way the
/// builtin counts the trailing zeros of a 64-bit value, which for a nonzero
/// word is exactly `word.trailing_zeros()`.  As for pg_rightmost_one_pos32, a
/// zero word traps on the Assert in an assert-enabled build and otherwise
/// gives 64, a value no caller may depend on.
#[inline(always)]
pub unsafe fn pg_rightmost_one_pos64(word: uint64) -> c_int {
    Assert!(word != 0);

    word.trailing_zeros() as c_int
}

/// pg_nextpower2_32
///      Returns the next higher power of 2 above 'num', or 'num' if it's
///      already a power of 2.
///
/// 'num' mustn't be 0 or be above PG_UINT32_MAX / 2 + 1.
///
/// Out of that range the C is undefined (`num - 1` is fine, wrapping as
/// uint32, but the shift is by 32 for num above PG_UINT32_MAX / 2 + 1).  An
/// assert-enabled build traps on the Assert first, as in C.  Without
/// assertions the shift is written `wrapping_shl`, which takes the count
/// modulo 32 as the arm64 and x86-64 shift instructions do, rather than
/// panicking.
#[inline(always)]
pub unsafe fn pg_nextpower2_32(num: uint32) -> uint32 {
    Assert!(num > 0 && num <= PG_UINT32_MAX / 2 + 1);

    /*
     * A power 2 number has only 1 bit set.  Subtracting 1 from such a number
     * will turn on all previous bits resulting in no common bits being set
     * between num and num-1.
     */
    if (num & num.wrapping_sub(1)) == 0 {
        return num; /* already power 2 */
    }

    (1 as uint32).wrapping_shl((pg_leftmost_one_pos32(num) + 1) as u32)
}

const _: () = assert!(
    size_of::<c_ulong>() == 8 || size_of::<c_ulonglong>() == 8,
    "cannot find integer type of the same size as uint64_t"
);

/// Returns the number of 1-bits in buf.
///
/// If there aren't many bytes to process, the function call overhead of the
/// optimized versions isn't worth taking, so we inline a loop that consults
/// pg_number_of_ones in that case.  If there are many bytes to process, we
/// accept the function call overhead because the optimized versions are likely
/// to be faster.
#[inline(always)]
pub unsafe fn pg_popcount(mut buf: *const c_char, mut bytes: c_int) -> uint64 {
    /*
     * We set the threshold to the point at which we'll first use special
     * instructions in the optimized version.
     */
    if bytes < 8 {
        let mut popcnt: uint64 = 0;

        /* while (bytes--): bytes is not read after the loop */
        while bytes != 0 {
            bytes = bytes.wrapping_sub(1);
            popcnt += pg_number_of_ones[*buf as c_uchar as usize] as uint64;
            buf = buf.add(1);
        }
        return popcnt;
    }

    /*
     * The header declares pg_popcount_optimized as a function pointer when
     * the implementation is chosen by a runtime CPU check, and as a function
     * otherwise.  C calls either with the same expression; Rust does not.
     */
    #[cfg(any(HAVE_X86_64_POPCNTQ, USE_SVE_POPCNT_WITH_RUNTIME_CHECK))]
    return pg_popcount_optimized.unwrap_unchecked()(buf, bytes);
    #[cfg(not(any(HAVE_X86_64_POPCNTQ, USE_SVE_POPCNT_WITH_RUNTIME_CHECK)))]
    return pg_popcount_optimized(buf, bytes);
}

/// Returns the number of 1-bits in buf after applying the mask to each byte.
///
/// Similar to pg_popcount(), we only take on the function pointer overhead
/// when it's likely to be faster.
///
/// ```c
/// static inline uint64
/// pg_popcount_masked(const char *buf, int bytes, uint8 mask)
/// {
///     if (bytes < 8)
///     {
///         uint64      popcnt = 0;
///
///         while (bytes--)
///             popcnt += pg_number_of_ones[(unsigned char) *buf++ & mask];
///         return popcnt;
///     }
///
///     return pg_popcount_masked_optimized(buf, bytes, mask);
/// }
/// ```
///
/// The byte and the mask are both promoted to int for the `&`.
#[inline(always)]
pub unsafe fn pg_popcount_masked(mut buf: *const c_char, mut bytes: c_int, mask: uint8) -> uint64 {
    /*
     * We set the threshold to the point at which we'll first use special
     * instructions in the optimized version.
     */
    if bytes < 8 {
        let mut popcnt: uint64 = 0;

        /* while (bytes--): bytes is not read after the loop */
        while bytes != 0 {
            bytes = bytes.wrapping_sub(1);
            popcnt +=
                pg_number_of_ones[(*buf as c_uchar as c_int & mask as c_int) as usize] as uint64;
            buf = buf.add(1);
        }
        return popcnt;
    }

    /* the same choice between a function pointer and a function as pg_popcount() */
    #[cfg(any(HAVE_X86_64_POPCNTQ, USE_SVE_POPCNT_WITH_RUNTIME_CHECK))]
    return pg_popcount_masked_optimized.unwrap_unchecked()(buf, bytes, mask);
    #[cfg(not(any(HAVE_X86_64_POPCNTQ, USE_SVE_POPCNT_WITH_RUNTIME_CHECK)))]
    return pg_popcount_masked_optimized(buf, bytes, mask);
}

/// ```c
/// static inline uint32
/// pg_rotate_right32(uint32 word, int n)
/// {
///     return (word >> n) | (word << (32 - n));
/// }
/// ```
///
/// n = 0 does reach this function: ExecHashGetBucketAndBatch passes
/// log2_nbuckets, which is 0 when ExecChooseHashTableSize settles on one
/// bucket and several batches (a very wide row and a small hash_mem).  The
/// C's `word << 32` is then undefined, and the compiled C gives `word`: the
/// shift instructions of x86-64 and arm64 take the count modulo 32 (and a
/// compiler that sees the rotate idiom emits a rotate, with the same
/// result).  The shifts are written as wrapping shifts, which take the count
/// modulo 32 in the same way, so that n = 0 gives `word` here too instead of
/// trapping in the cassert profile.  For n in 1..31 this is the C body.
#[inline(always)]
pub fn pg_rotate_right32(word: uint32, n: c_int) -> uint32 {
    word.wrapping_shr(n as u32) | word.wrapping_shl(32_i32.wrapping_sub(n) as u32)
}

/// ```c
/// static inline uint32
/// pg_rotate_left32(uint32 word, int n)
/// {
///     return (word << n) | (word >> (32 - n));
/// }
/// ```
///
/// As in C, n must be in 1..31; outside that the C shift is undefined and
/// the cassert profile traps.  The C body is kept rather than rotate_left().
#[inline(always)]
#[allow(clippy::manual_rotate)]
pub fn pg_rotate_left32(word: uint32, n: c_int) -> uint32 {
    (word << n) | (word >> (32 - n))
}

/// pg_nextpower2_64
///      Returns the next higher power of 2 above 'num', or 'num' if it's
///      already a power of 2.
///
/// 'num' mustn't be 0 or be above PG_UINT64_MAX / 2  + 1.
#[inline(always)]
pub unsafe fn pg_nextpower2_64(num: uint64) -> uint64 {
    Assert!(num > 0 && num <= PG_UINT64_MAX / 2 + 1);

    /*
     * A power 2 number has only 1 bit set.  Subtracting 1 from such a number
     * will turn on all previous bits resulting in no common bits being set
     * between num and num-1.
     */
    if (num & (num - 1)) == 0 {
        return num; /* already power 2 */
    }

    (1 as uint64) << (pg_leftmost_one_pos64(num) + 1)
}

/// pg_prevpower2_32
///      Returns the next lower power of 2 below 'num', or 'num' if it's
///      already a power of 2.
///
/// 'num' mustn't be 0.
///
/// ```c
/// static inline uint32
/// pg_prevpower2_32(uint32 num)
/// {
///     return ((uint32) 1) << pg_leftmost_one_pos32(num);
/// }
/// ```
#[inline(always)]
pub unsafe fn pg_prevpower2_32(num: uint32) -> uint32 {
    (1 as uint32) << pg_leftmost_one_pos32(num)
}

/// pg_prevpower2_64
///      Returns the next lower power of 2 below 'num', or 'num' if it's
///      already a power of 2.
///
/// 'num' mustn't be 0.
///
/// ```c
/// static inline uint64
/// pg_prevpower2_64(uint64 num)
/// {
///     return ((uint64) 1) << pg_leftmost_one_pos64(num);
/// }
/// ```
#[inline(always)]
pub unsafe fn pg_prevpower2_64(num: uint64) -> uint64 {
    (1 as uint64) << pg_leftmost_one_pos64(num)
}

/// size_t variants of the above, as required
///
/// ```c
/// #if SIZEOF_SIZE_T == 4
/// ...
/// #define pg_nextpower2_size_t pg_nextpower2_32
/// ...
/// #else
/// ...
/// #define pg_nextpower2_size_t pg_nextpower2_64
/// ...
/// #endif
/// ```
///
/// pg_sys supports only 64-bit targets (see lib.rs), where size_t is 8
/// bytes, so this is pg_nextpower2_64; the conversions between size_t and
/// uint64 at the call change nothing there.
#[inline(always)]
pub unsafe fn pg_nextpower2_size_t(num: usize) -> usize {
    pg_nextpower2_64(num as uint64) as usize
}

/// ```c
/// #if SIZEOF_SIZE_T == 4
/// #define pg_leftmost_one_pos_size_t pg_leftmost_one_pos32
/// ...
/// #else
/// #define pg_leftmost_one_pos_size_t pg_leftmost_one_pos64
/// ...
/// #endif
/// ```
///
/// As for pg_nextpower2_size_t: pg_sys supports only 64-bit targets, so this
/// is pg_leftmost_one_pos64, and the conversion of the argument to uint64
/// changes nothing.
#[inline(always)]
pub unsafe fn pg_leftmost_one_pos_size_t(word: usize) -> c_int {
    pg_leftmost_one_pos64(word as uint64)
}

/// ```c
/// #if SIZEOF_SIZE_T == 4
/// #define pg_prevpower2_size_t pg_prevpower2_32
/// ...
/// #else
/// #define pg_prevpower2_size_t pg_prevpower2_64
/// ...
/// #endif
/// ```
///
/// As for pg_nextpower2_size_t: pg_sys supports only 64-bit targets, so this
/// is pg_prevpower2_64, and the conversions between size_t and uint64 at the
/// call change nothing.
#[inline(always)]
pub unsafe fn pg_prevpower2_size_t(num: usize) -> usize {
    pg_prevpower2_64(num as uint64) as usize
}

/// pg_ceil_log2_32
///      Returns equivalent of ceil(log2(num))
///
/// ```c
/// static inline uint32
/// pg_ceil_log2_32(uint32 num)
/// {
///     if (num < 2)
///         return 0;
///     else
///         return pg_leftmost_one_pos32(num - 1) + 1;
/// }
/// ```
///
/// The int from pg_leftmost_one_pos32 plus 1 (at most 32) is converted to
/// the uint32 result.
#[inline(always)]
pub unsafe fn pg_ceil_log2_32(num: uint32) -> uint32 {
    if num < 2 {
        0
    } else {
        (pg_leftmost_one_pos32(num - 1) + 1) as uint32
    }
}

/// pg_ceil_log2_64
///      Returns equivalent of ceil(log2(num))
///
/// ```c
/// static inline uint64
/// pg_ceil_log2_64(uint64 num)
/// {
///     if (num < 2)
///         return 0;
///     else
///         return pg_leftmost_one_pos64(num - 1) + 1;
/// }
/// ```
///
/// The int sum (at most 64) is converted to uint64 on return.
#[inline(always)]
pub unsafe fn pg_ceil_log2_64(num: uint64) -> uint64 {
    if num < 2 {
        0
    } else {
        (pg_leftmost_one_pos64(num - 1) + 1) as uint64
    }
}

/// pg_popcount32
///      Return the number of 1 bits set in word
///
/// ```c
/// static inline int
/// pg_popcount32(uint32 word)
/// {
///     word -= (word >> 1) & 0x55555555;
///     word = (word & 0x33333333) + ((word >> 2) & 0x33333333);
///     return (((word + (word >> 4)) & 0xf0f0f0f) * 0x1010101) >> 24;
/// }
/// ```
///
/// The int constants are converted to uint32 and all arithmetic is in
/// uint32, which wraps in C; the multiplication does wrap by design.  The
/// result (at most 32) is converted to int on return.
#[inline(always)]
pub fn pg_popcount32(mut word: uint32) -> c_int {
    word = word.wrapping_sub((word >> 1) & 0x55555555_u32);
    word = (word & 0x33333333_u32).wrapping_add((word >> 2) & 0x33333333_u32);
    ((word.wrapping_add(word >> 4) & 0xf0f0f0f_u32).wrapping_mul(0x1010101_u32) >> 24) as c_int
}

/// pg_popcount64
///      Return the number of 1 bits set in word
///
/// ```c
/// static inline int
/// pg_popcount64(uint64 word)
/// {
///     word -= (word >> 1) & UINT64CONST(0x5555555555555555);
///     word = (word & UINT64CONST(0x3333333333333333)) +
///         ((word >> 2) & UINT64CONST(0x3333333333333333));
///     word = (word + (word >> 4)) & UINT64CONST(0xf0f0f0f0f0f0f0f);
///     return (word * UINT64CONST(0x101010101010101)) >> 56;
/// }
/// ```
///
/// All arithmetic is in uint64, which wraps in C; the multiplication does
/// wrap by design.  The result (at most 64) is converted to int on return.
#[inline(always)]
pub fn pg_popcount64(mut word: uint64) -> c_int {
    word = word.wrapping_sub((word >> 1) & 0x5555555555555555_u64);
    word = (word & 0x3333333333333333_u64).wrapping_add((word >> 2) & 0x3333333333333333_u64);
    word = word.wrapping_add(word >> 4) & 0xf0f0f0f0f0f0f0f_u64;
    (word.wrapping_mul(0x101010101010101_u64) >> 56) as c_int
}
