//! Twins of the macros in src/include/nodes/bitmapset.h.

use core::ffi::*;

use crate::*;

/// `#define bms_is_empty(a)  ((a) == NULL)`
#[inline(always)]
pub fn bms_is_empty(a: *const Bitmapset) -> bool {
    a.is_null()
}

/*
 * Select appropriate bit-twiddling functions for bitmap word size
 *
 * ```c
 * #if BITS_PER_BITMAPWORD == 32
 * #define bmw_leftmost_one_pos(w)     pg_leftmost_one_pos32(w)
 * #define bmw_rightmost_one_pos(w)    pg_rightmost_one_pos32(w)
 * #define bmw_popcount(w)             pg_popcount32(w)
 * #elif BITS_PER_BITMAPWORD == 64
 * #define bmw_leftmost_one_pos(w)     pg_leftmost_one_pos64(w)
 * #define bmw_rightmost_one_pos(w)    pg_rightmost_one_pos64(w)
 * #define bmw_popcount(w)             pg_popcount64(w)
 * #else
 * #error "invalid BITS_PER_BITMAPWORD"
 * #endif
 * ```
 *
 * BITS_PER_BITMAPWORD is 64 where SIZEOF_VOID_P >= 8 and 32 otherwise, and
 * bindgen follows the same #if for bitmapword.  The twins choose by the
 * target's pointer width, which is what SIZEOF_VOID_P measures; the
 * assertions check that the choice agrees with the bindings.
 */
#[cfg(target_pointer_width = "32")]
const _: () = assert!(BITS_PER_BITMAPWORD == 32 && size_of::<bitmapword>() == 4);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(BITS_PER_BITMAPWORD == 64 && size_of::<bitmapword>() == 8);
#[cfg(not(any(target_pointer_width = "32", target_pointer_width = "64")))]
compile_error!("invalid BITS_PER_BITMAPWORD");

/// `#define bmw_leftmost_one_pos(w) pg_leftmost_one_pos32(w)`
#[cfg(target_pointer_width = "32")]
#[inline(always)]
pub unsafe fn bmw_leftmost_one_pos(w: bitmapword) -> c_int {
    pg_leftmost_one_pos32(w)
}

/// `#define bmw_rightmost_one_pos(w) pg_rightmost_one_pos32(w)`
#[cfg(target_pointer_width = "32")]
#[inline(always)]
pub unsafe fn bmw_rightmost_one_pos(w: bitmapword) -> c_int {
    pg_rightmost_one_pos32(w)
}

/// `#define bmw_popcount(w) pg_popcount32(w)`
#[cfg(target_pointer_width = "32")]
#[inline(always)]
pub fn bmw_popcount(w: bitmapword) -> c_int {
    pg_popcount32(w)
}

/// `#define bmw_leftmost_one_pos(w) pg_leftmost_one_pos64(w)`
#[cfg(target_pointer_width = "64")]
#[inline(always)]
pub unsafe fn bmw_leftmost_one_pos(w: bitmapword) -> c_int {
    pg_leftmost_one_pos64(w)
}

/// `#define bmw_rightmost_one_pos(w) pg_rightmost_one_pos64(w)`
#[cfg(target_pointer_width = "64")]
#[inline(always)]
pub unsafe fn bmw_rightmost_one_pos(w: bitmapword) -> c_int {
    pg_rightmost_one_pos64(w)
}

/// `#define bmw_popcount(w) pg_popcount64(w)`
#[cfg(target_pointer_width = "64")]
#[inline(always)]
pub fn bmw_popcount(w: bitmapword) -> c_int {
    pg_popcount64(w)
}
