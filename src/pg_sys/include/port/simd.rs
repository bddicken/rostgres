//! Twins of the inline functions in src/include/port/simd.h.
//!
//! The header picks an implementation with symbols that c.h defines from the
//! compiler's target macros, not from pg_config.h:
//!
//! * `USE_SSE2` when `__x86_64__` is defined: `cfg(target_arch = "x86_64")`.
//! * `USE_NEON` when `__aarch64__` and `__ARM_NEON` are defined:
//!   `cfg(all(target_arch = "aarch64", target_feature = "neon"))`.
//! * `USE_NO_SIMD` otherwise: the negation of both.
//!
//! The intrinsics are those of `core::arch`, which have the names and
//! semantics of the C ones.  A C cast between vector types reinterprets the
//! bits; it is written as the `vreinterpretq_*` intrinsic that does the same.
//!
//! Only the functions that ported code uses so far have twins.  A function
//! that the header defines for every platform has all three bodies; one that
//! it defines only `#ifndef USE_NO_SIMD` is compiled only there.

use core::ffi::*;

use crate::*;

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
use core::arch::aarch64::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

/// `typedef __m128i Vector8;`
#[cfg(target_arch = "x86_64")]
pub type Vector8 = __m128i;
/// `typedef __m128i Vector32;`
#[cfg(target_arch = "x86_64")]
pub type Vector32 = __m128i;

/// `typedef uint8x16_t Vector8;`
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
pub type Vector8 = uint8x16_t;
/// `typedef uint32x4_t Vector32;`
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
pub type Vector32 = uint32x4_t;

/// `typedef uint64 Vector8;` (USE_NO_SIMD)
#[cfg(not(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
)))]
pub type Vector8 = uint64;

/// Load a chunk of memory into the given vector.
///
/// ```c
/// #if defined(USE_SSE2)
///     *v = _mm_loadu_si128((const __m128i *) s);
/// #elif defined(USE_NEON)
///     *v = vld1q_u8(s);
/// #else
///     memcpy(v, s, sizeof(Vector8));
/// #endif
/// ```
#[inline(always)]
pub unsafe fn vector8_load(v: *mut Vector8, s: *const uint8) {
    #[cfg(target_arch = "x86_64")]
    {
        *v = _mm_loadu_si128(s as *const __m128i);
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        *v = vld1q_u8(s);
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    {
        crate::libc::memcpy(
            v as *mut c_void,
            s as *const c_void,
            core::mem::size_of::<Vector8>(),
        );
    }
}

/// Store a vector into the given memory address.
///
/// ```c
/// #ifdef USE_SSE2
///     _mm_storeu_si128((Vector8 *) s, v);
/// #elif defined(USE_NEON)
///     vst1q_u8(s, v);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_store(s: *mut uint8, v: Vector8) {
    #[cfg(target_arch = "x86_64")]
    {
        _mm_storeu_si128(s as *mut Vector8, v);
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        vst1q_u8(s, v);
    }
}

/// Create a vector with all elements set to the same value.
///
/// ```c
/// #if defined(USE_SSE2)
///     return _mm_set1_epi8(c);
/// #elif defined(USE_NEON)
///     return vdupq_n_u8(c);
/// #else
///     return ~UINT64CONST(0) / 0xFF * c;
/// #endif
/// ```
///
/// `_mm_set1_epi8` takes a char; the uint8 is converted to it.  In the last
/// branch c is converted to uint64 for the multiplication, which cannot
/// overflow: 0x0101010101010101 * 255 fits.
#[inline(always)]
pub unsafe fn vector8_broadcast(c: uint8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_set1_epi8(c as i8);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vdupq_n_u8(c);
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    return !UINT64CONST(0) / 0xFF * c as uint64;
}

/// Return true if any elements in the vector are equal to the given scalar.
///
/// ```c
///     bool        result;
///
///     /* pre-compute the result for assert checking */
/// #ifdef USE_ASSERT_CHECKING
///     bool        assert_result = false;
///
///     for (Size i = 0; i < sizeof(Vector8); i++)
///     {
///         if (((const uint8 *) &v)[i] == c)
///         {
///             assert_result = true;
///             break;
///         }
///     }
/// #endif                          /* USE_ASSERT_CHECKING */
///
/// #if defined(USE_NO_SIMD)
///     /* any bytes in v equal to c will evaluate to zero via XOR */
///     result = vector8_has_zero(v ^ vector8_broadcast(c));
/// #else
///     result = vector8_is_highbit_set(vector8_eq(v, vector8_broadcast(c)));
/// #endif
///
///     Assert(assert_result == result);
///     return result;
/// ```
#[inline(always)]
pub unsafe fn vector8_has(v: Vector8, c: uint8) -> bool {
    let result: bool;

    /* pre-compute the result for assert checking */
    let mut assert_result: bool = false;

    if ASSERT_CHECKING {
        let mut i: Size = 0;
        while i < size_of::<Vector8>() {
            if *(&raw const v).cast::<uint8>().add(i) == c {
                assert_result = true;
                break;
            }
            i += 1;
        }
    }

    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    {
        /* any bytes in v equal to c will evaluate to zero via XOR */
        result = vector8_has_zero(v ^ vector8_broadcast(c));
    }
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    {
        result = vector8_is_highbit_set(vector8_eq(v, vector8_broadcast(c)));
    }

    Assert!(assert_result == result);
    result
}

/// Convenience function equivalent to vector8_has(v, 0)
///
/// ```c
/// #if defined(USE_NO_SIMD)
///     /*
///      * We cannot call vector8_has() here, because that would lead to a
///      * circular definition.
///      */
///     return vector8_has_le(v, 0);
/// #else
///     return vector8_has(v, 0);
/// #endif
/// ```
#[inline(always)]
pub unsafe fn vector8_has_zero(v: Vector8) -> bool {
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    {
        /*
         * We cannot call vector8_has() here, because that would lead to a
         * circular definition.
         */
        return vector8_has_le(v, 0);
    }
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    return vector8_has(v, 0);
}

/// Return true if any elements in the vector are less than or equal to the
/// given scalar.
///
/// ```c
///     bool        result = false;
/// #ifdef USE_SSE2
///     Vector8     umin;
///     Vector8     cmpe;
/// #endif
///
///     /* pre-compute the result for assert checking */
/// #ifdef USE_ASSERT_CHECKING
///     bool        assert_result = false;
///
///     for (Size i = 0; i < sizeof(Vector8); i++)
///     {
///         if (((const uint8 *) &v)[i] <= c)
///         {
///             assert_result = true;
///             break;
///         }
///     }
/// #endif                          /* USE_ASSERT_CHECKING */
///
/// #if defined(USE_NO_SIMD)
///
///     /*
///      * To find bytes <= c, we can use bitwise operations to find bytes < c+1,
///      * but it only works if c+1 <= 128 and if the highest bit in v is not set.
///      * Adapted from
///      * https://graphics.stanford.edu/~seander/bithacks.html#HasLessInWord
///      */
///     if ((int64) v >= 0 && c < 0x80)
///         result = (v - vector8_broadcast(c + 1)) & ~v & vector8_broadcast(0x80);
///     else
///     {
///         /* one byte at a time */
///         for (Size i = 0; i < sizeof(Vector8); i++)
///         {
///             if (((const uint8 *) &v)[i] <= c)
///             {
///                 result = true;
///                 break;
///             }
///         }
///     }
/// #elif defined(USE_SSE2)
///     umin = vector8_min(v, vector8_broadcast(c));
///     cmpe = vector8_eq(umin, v);
///     result = vector8_is_highbit_set(cmpe);
/// #elif defined(USE_NEON)
///     result = vminvq_u8(v) <= c;
/// #endif
///
///     Assert(assert_result == result);
///     return result;
/// ```
///
/// No-SIMD branch: `c + 1` is an int (at most 0x80 there) converted to the
/// uint8 parameter; the uint64 subtraction wraps as unsigned arithmetic does,
/// and the uint64 result is converted to bool: true when nonzero.
#[inline(always)]
#[allow(unused_assignments, unused_mut)]
pub unsafe fn vector8_has_le(v: Vector8, c: uint8) -> bool {
    let mut result: bool = false;
    #[cfg(target_arch = "x86_64")]
    let umin: Vector8;
    #[cfg(target_arch = "x86_64")]
    let cmpe: Vector8;

    /* pre-compute the result for assert checking */
    let mut assert_result: bool = false;

    if ASSERT_CHECKING {
        let mut i: Size = 0;
        while i < size_of::<Vector8>() {
            if *(&raw const v).cast::<uint8>().add(i) <= c {
                assert_result = true;
                break;
            }
            i += 1;
        }
    }

    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    {
        /*
         * To find bytes <= c, we can use bitwise operations to find bytes < c+1,
         * but it only works if c+1 <= 128 and if the highest bit in v is not set.
         * Adapted from
         * https://graphics.stanford.edu/~seander/bithacks.html#HasLessInWord
         */
        if v as int64 >= 0 && (c as c_int) < 0x80 {
            result = (v.wrapping_sub(vector8_broadcast((c as c_int + 1) as uint8))
                & !v
                & vector8_broadcast(0x80))
                != 0;
        } else {
            /* one byte at a time */
            let mut i: Size = 0;
            while i < size_of::<Vector8>() {
                if *(&raw const v).cast::<uint8>().add(i) <= c {
                    result = true;
                    break;
                }
                i += 1;
            }
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        umin = vector8_min(v, vector8_broadcast(c));
        cmpe = vector8_eq(umin, v);
        result = vector8_is_highbit_set(cmpe);
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        result = vminvq_u8(v) <= c;
    }

    Assert!(assert_result == result);
    result
}

/// Returns true if any elements in the vector are greater than or equal to the
/// given scalar.
///
/// ```c
/// #ifdef USE_SSE2
///     Vector8     umax = _mm_max_epu8(v, vector8_broadcast(c));
///     Vector8     cmpe = vector8_eq(umax, v);
///
///     return vector8_is_highbit_set(cmpe);
/// #elif defined(USE_NEON)
///     return vmaxvq_u8(v) >= c;
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_has_ge(v: Vector8, c: uint8) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        let umax: Vector8 = _mm_max_epu8(v, vector8_broadcast(c));
        let cmpe: Vector8 = vector8_eq(umax, v);

        return vector8_is_highbit_set(cmpe);
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vmaxvq_u8(v) >= c;
}

/// Return true if the high bit of any element is set
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_movemask_epi8(v) != 0;
/// #elif defined(USE_NEON)
///     return vmaxvq_u8(v) > 0x7F;
/// #else
///     return v & vector8_broadcast(0x80);
/// #endif
/// ```
///
/// In the last branch the uint64 is converted to bool: true when nonzero.
#[inline(always)]
pub unsafe fn vector8_is_highbit_set(v: Vector8) -> bool {
    #[cfg(target_arch = "x86_64")]
    return _mm_movemask_epi8(v) != 0;
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vmaxvq_u8(v) > 0x7F;
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    return (v & vector8_broadcast(0x80)) != 0;
}

/// Return the bitwise OR of the inputs
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_or_si128(v1, v2);
/// #elif defined(USE_NEON)
///     return vorrq_u8(v1, v2);
/// #else
///     return v1 | v2;
/// #endif
/// ```
#[inline(always)]
pub unsafe fn vector8_or(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_or_si128(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vorrq_u8(v1, v2);
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    return v1 | v2;
}

/// Return the bitwise AND of the inputs.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_and_si128(v1, v2);
/// #elif defined(USE_NEON)
///     return vandq_u8(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_and(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_and_si128(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vandq_u8(v1, v2);
}

/// Return the result of adding the respective elements of the input vectors.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_add_epi8(v1, v2);
/// #elif defined(USE_NEON)
///     return vaddq_u8(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_add(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_add_epi8(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vaddq_u8(v1, v2);
}

/// Return the result of subtracting the respective elements of the input
/// vectors using signed saturation (i.e., if the operation would yield a value
/// less than -128, -128 is returned instead).  For more information on
/// saturation arithmetic, see
/// https://en.wikipedia.org/wiki/Saturation_arithmetic
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_subs_epi8(v1, v2);
/// #elif defined(USE_NEON)
///     return (Vector8) vqsubq_s8((int8x16_t) v1, (int8x16_t) v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_issub(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_subs_epi8(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vreinterpretq_u8_s8(vqsubq_s8(vreinterpretq_s8_u8(v1), vreinterpretq_s8_u8(v2)));
}

/// Return a vector with all bits set in each lane where the corresponding
/// lanes in the inputs are equal.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_cmpeq_epi8(v1, v2);
/// #elif defined(USE_NEON)
///     return vceqq_u8(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_eq(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_cmpeq_epi8(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vceqq_u8(v1, v2);
}

/// Return a vector with all bits set for each lane of v1 that is greater than
/// the corresponding lane of v2.  NB: The comparison treats the elements as
/// signed.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_cmpgt_epi8(v1, v2);
/// #elif defined(USE_NEON)
///     return vcgtq_s8((int8x16_t) v1, (int8x16_t) v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_gt(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_cmpgt_epi8(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vcgtq_s8(vreinterpretq_s8_u8(v1), vreinterpretq_s8_u8(v2));
}

/// Given two vectors, return a vector with the minimum element of each.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_min_epu8(v1, v2);
/// #elif defined(USE_NEON)
///     return vminq_u8(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_min(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_min_epu8(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vminq_u8(v1, v2);
}

/// Interleave elements of low halves (e.g., for SSE2, bits 0-63) of given
/// vectors.  Bytes 0, 2, 4, etc. use v1, and bytes 1, 3, 5, etc. use v2.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_unpacklo_epi8(v1, v2);
/// #elif defined(USE_NEON)
///     return vzip1q_u8(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_interleave_low(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_unpacklo_epi8(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vzip1q_u8(v1, v2);
}

/// Interleave elements of high halves (e.g., for SSE2, bits 64-127) of given
/// vectors.  Bytes 0, 2, 4, etc. use v1, and bytes 1, 3, 5, etc. use v2.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_unpackhi_epi8(v1, v2);
/// #elif defined(USE_NEON)
///     return vzip2q_u8(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_interleave_high(v1: Vector8, v2: Vector8) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_unpackhi_epi8(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vzip2q_u8(v1, v2);
}

/// Pack 16-bit elements in the given vectors into a single vector of 8-bit
/// elements.  The first half of the return vector (e.g., for SSE2, bits 0-63)
/// uses v1, and the second half (e.g., for SSE2, bits 64-127) uses v2.
///
/// NB: The upper 8-bits of each 16-bit element must be zeros, else this will
/// produce different results on different architectures.
///
/// ```c
///     Vector8     mask PG_USED_FOR_ASSERTS_ONLY;
///
///     mask = vector8_interleave_low(vector8_broadcast(0), vector8_broadcast(0xff));
///     Assert(!vector8_has_ge(vector8_and(v1, mask), 1));
///     Assert(!vector8_has_ge(vector8_and(v2, mask), 1));
/// #ifdef USE_SSE2
///     return _mm_packus_epi16(v1, v2);
/// #elif defined(USE_NEON)
///     return vuzp1q_u8(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_pack_16(v1: Vector8, v2: Vector8) -> Vector8 {
    let mask: Vector8; /* PG_USED_FOR_ASSERTS_ONLY */

    mask = vector8_interleave_low(vector8_broadcast(0), vector8_broadcast(0xff));
    Assert!(!vector8_has_ge(vector8_and(v1, mask), 1));
    Assert!(!vector8_has_ge(vector8_and(v2, mask), 1));
    #[cfg(target_arch = "x86_64")]
    return _mm_packus_epi16(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vuzp1q_u8(v1, v2);
}

/// Unsigned shift left of each 32-bit element in the vector by "i" bits.
///
/// XXX AArch64 requires an integer literal, so we have to list all expected
/// values of "i" from all callers in a switch statement.  If you add a new
/// caller, be sure your expected values of "i" are handled.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_slli_epi32(v1, i);
/// #elif defined(USE_NEON)
///     switch (i)
///     {
///         case 4:
///             return (Vector8) vshlq_n_u32((Vector32) v1, 4);
///         default:
///             Assert(false);
///             return vector8_broadcast(0);
///     }
/// #endif
/// ```
///
/// SSE2: Rust's `_mm_slli_epi32` takes the count as a const generic, while
/// C's takes an int.  With a count that is not a constant, C compilers emit
/// the shift by a count held in a register (`pslld xmm, xmm`), which is
/// `_mm_sll_epi32` with the int zero-extended into the low lane by
/// `_mm_cvtsi32_si128`.  Both give 0 for a count above 31.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_shift_left(v1: Vector8, i: c_int) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_sll_epi32(v1, _mm_cvtsi32_si128(i));
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    match i {
        4 => return vreinterpretq_u8_u32(vshlq_n_u32::<4>(vreinterpretq_u32_u8(v1))),
        _ => {
            Assert!(false);
            return vector8_broadcast(0);
        }
    }
}

/// Unsigned shift right of each 32-bit element in the vector by "i" bits.
///
/// XXX AArch64 requires an integer literal, so we have to list all expected
/// values of "i" from all callers in a switch statement.  If you add a new
/// caller, be sure your expected values of "i" are handled.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_srli_epi32(v1, i);
/// #elif defined(USE_NEON)
///     switch (i)
///     {
///         case 4:
///             return (Vector8) vshrq_n_u32((Vector32) v1, 4);
///         case 8:
///             return (Vector8) vshrq_n_u32((Vector32) v1, 8);
///         default:
///             Assert(false);
///             return vector8_broadcast(0);
///     }
/// #endif
/// ```
///
/// SSE2: see vector8_shift_left for `_mm_srl_epi32`.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_shift_right(v1: Vector8, i: c_int) -> Vector8 {
    #[cfg(target_arch = "x86_64")]
    return _mm_srl_epi32(v1, _mm_cvtsi32_si128(i));
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    match i {
        4 => return vreinterpretq_u8_u32(vshrq_n_u32::<4>(vreinterpretq_u32_u8(v1))),
        8 => return vreinterpretq_u8_u32(vshrq_n_u32::<8>(vreinterpretq_u32_u8(v1))),
        _ => {
            Assert!(false);
            return vector8_broadcast(0);
        }
    }
}

/// Load a chunk of memory into the given vector.
///
/// ```c
/// #ifdef USE_SSE2
///     *v = _mm_loadu_si128((const __m128i *) s);
/// #elif defined(USE_NEON)
///     *v = vld1q_u32(s);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector32_load(v: *mut Vector32, s: *const uint32) {
    #[cfg(target_arch = "x86_64")]
    {
        *v = _mm_loadu_si128(s as *const __m128i);
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        *v = vld1q_u32(s);
    }
}

/// Create a vector with all elements set to the same value.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_set1_epi32(c);
/// #elif defined(USE_NEON)
///     return vdupq_n_u32(c);
/// #endif
/// ```
///
/// `_mm_set1_epi32` takes an int; the uint32 is converted to it.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector32_broadcast(c: uint32) -> Vector32 {
    #[cfg(target_arch = "x86_64")]
    return _mm_set1_epi32(c as i32);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vdupq_n_u32(c);
}

/// Exactly like vector8_is_highbit_set except for the input type, so it
/// looks at each byte separately.
///
/// ```c
/// #if defined(USE_NEON)
///     return vector8_is_highbit_set((Vector8) v);
/// #else
///     return vector8_is_highbit_set(v);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector32_is_highbit_set(v: Vector32) -> bool {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vector8_is_highbit_set(vreinterpretq_u8_u32(v));
    #[cfg(target_arch = "x86_64")]
    return vector8_is_highbit_set(v);
}

/// Return a bitmask formed from the high-bit of each element.
///
/// ```c
/// #ifdef USE_SSE2
///     return (uint32) _mm_movemask_epi8(v);
/// #elif defined(USE_NEON)
///     /*
///      * Note: It would be faster to use vget_lane_u64 and vshrn_n_u16, but that
///      * returns a uint64, making it inconvenient to combine mask values from
///      * multiple vectors.
///      */
///     static const uint8 mask[16] = {
///         1 << 0, 1 << 1, 1 << 2, 1 << 3,
///         1 << 4, 1 << 5, 1 << 6, 1 << 7,
///         1 << 0, 1 << 1, 1 << 2, 1 << 3,
///         1 << 4, 1 << 5, 1 << 6, 1 << 7,
///     };
///
///     uint8x16_t masked = vandq_u8(vld1q_u8(mask), (uint8x16_t) vshrq_n_s8((int8x16_t) v, 7));
///     uint8x16_t maskedhi = vextq_u8(masked, masked, 8);
///
///     return (uint32) vaddvq_u16((uint16x8_t) vzip1q_u8(masked, maskedhi));
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector8_highbit_mask(v: Vector8) -> uint32 {
    #[cfg(target_arch = "x86_64")]
    return _mm_movemask_epi8(v) as uint32;
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        /*
         * Note: It would be faster to use vget_lane_u64 and vshrn_n_u16, but that
         * returns a uint64, making it inconvenient to combine mask values from
         * multiple vectors.
         */
        static mask: [uint8; 16] = [
            1 << 0,
            1 << 1,
            1 << 2,
            1 << 3,
            1 << 4,
            1 << 5,
            1 << 6,
            1 << 7,
            1 << 0,
            1 << 1,
            1 << 2,
            1 << 3,
            1 << 4,
            1 << 5,
            1 << 6,
            1 << 7,
        ];

        let masked: uint8x16_t = vandq_u8(
            vld1q_u8(mask.as_ptr()),
            vreinterpretq_u8_s8(vshrq_n_s8::<7>(vreinterpretq_s8_u8(v))),
        );
        let maskedhi: uint8x16_t = vextq_u8::<8>(masked, masked);

        vaddvq_u16(vreinterpretq_u16_u8(vzip1q_u8(masked, maskedhi))) as uint32
    }
}

/// Return the bitwise OR of the inputs
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_or_si128(v1, v2);
/// #elif defined(USE_NEON)
///     return vorrq_u32(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector32_or(v1: Vector32, v2: Vector32) -> Vector32 {
    #[cfg(target_arch = "x86_64")]
    return _mm_or_si128(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vorrq_u32(v1, v2);
}

/// Return a vector with all bits set in each lane where the corresponding
/// lanes in the inputs are equal.
///
/// ```c
/// #ifdef USE_SSE2
///     return _mm_cmpeq_epi32(v1, v2);
/// #elif defined(USE_NEON)
///     return vceqq_u32(v1, v2);
/// #endif
/// ```
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn vector32_eq(v1: Vector32, v2: Vector32) -> Vector32 {
    #[cfg(target_arch = "x86_64")]
    return _mm_cmpeq_epi32(v1, v2);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return vceqq_u32(v1, v2);
}
