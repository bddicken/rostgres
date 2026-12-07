//! Twins of the inline functions in src/include/utils/ascii.h.
//!
//! The header is not in wrapper.h (it includes port/simd.h; see
//! extra_decls.h, which carries its one prototype, ascii_safe_strlcpy).

use core::ffi::*;

use crate::*;

/* added by c2 */

/// Verify a chunk of bytes for valid ASCII.
///
/// Returns false if the input contains any zero bytes or bytes with the
/// high-bit set. Input len must be a multiple of the chunk size (8 or 16).
///
/// ```c
/// static inline bool
/// is_valid_ascii(const unsigned char *s, int len)
/// ```
///
/// The header's `#ifdef USE_NO_SIMD` arms are the cfg of simd.rs's
/// `Vector8 = uint64` (neither SSE2 nor NEON).  `chunk + vector8_broadcast(0x7F)`
/// is a uint64 addition there, which wraps in C; it cannot carry out of a
/// byte unless a byte has its high bit set (the header's comment), and the
/// wrapping form keeps the C's value in that case too.  `len % sizeof(chunk)`
/// is computed in size_t.
#[inline(always)]
pub unsafe fn is_valid_ascii(s: *const c_uchar, len: c_int) -> bool {
    let mut s = s;
    let s_end: *const c_uchar = s.offset(len as isize);
    let mut chunk: Vector8 = core::mem::zeroed(); /* uninitialized in the C */
    let mut highbit_cum: Vector8 = vector8_broadcast(0);
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    let mut zero_cum: Vector8 = vector8_broadcast(0x80);

    Assert!((len as usize).is_multiple_of(size_of::<Vector8>())); /* len % sizeof(chunk) == 0 */

    while s < s_end {
        vector8_load(&raw mut chunk, s);

        /* Capture any zero bytes in this chunk. */
        #[cfg(not(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_feature = "neon")
        )))]
        {
            /*
             * First, add 0x7f to each byte. This sets the high bit in each byte,
             * unless it was a zero. If any resulting high bits are zero, the
             * corresponding high bits in the zero accumulator will be cleared.
             *
             * If none of the bytes in the chunk had the high bit set, the max
             * value each byte can have after the addition is 0x7f + 0x7f = 0xfe,
             * and we don't need to worry about carrying over to the next byte. If
             * any input bytes did have the high bit set, it doesn't matter
             * because we check for those separately.
             */
            zero_cum &= chunk.wrapping_add(vector8_broadcast(0x7F));
        }
        #[cfg(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_feature = "neon")
        ))]
        {
            /*
             * Set all bits in each lane of the highbit accumulator where input
             * bytes are zero.
             */
            highbit_cum = vector8_or(highbit_cum, vector8_eq(chunk, vector8_broadcast(0)));
        }

        /* Capture all set bits in this chunk. */
        highbit_cum = vector8_or(highbit_cum, chunk);

        s = s.add(size_of::<Vector8>());
    }

    /* Check if any high bits in the high bit accumulator got set. */
    if vector8_is_highbit_set(highbit_cum) {
        return false;
    }

    /* Check if any high bits in the zero accumulator got cleared. */
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    if zero_cum != vector8_broadcast(0x80) {
        return false;
    }

    true
}
