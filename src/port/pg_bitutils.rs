/*-------------------------------------------------------------------------
 *
 * pg_bitutils.rs
 *	  Miscellaneous functions for bit-wise operations.
 *
 * Copyright (c) 2019-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/port/pg_bitutils.rs
 *
 * Ported from pg_bitutils.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links this
 * port.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};

use pg_sys::*;

pg_check_decl!(pg_popcount_portable(_, _));
pg_check_decl!(pg_popcount_masked_portable(_, _, _));
#[cfg(not(any(
    HAVE_X86_64_POPCNTQ,
    all(target_arch = "aarch64", target_feature = "neon")
)))]
pg_check_decl!(pg_popcount_optimized(_, _));
#[cfg(not(any(
    HAVE_X86_64_POPCNTQ,
    all(target_arch = "aarch64", target_feature = "neon")
)))]
pg_check_decl!(pg_popcount_masked_optimized(_, _, _));
/*
 * The three tables against port/pg_bitutils.h's
 * "extern PGDLLIMPORT const uint8 pg_leftmost_one_pos[256];" and the others:
 * pg_check_decl! takes functions only.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const [uint8; 256]; 2] = [
            &raw const pg_sys::pg_leftmost_one_pos,
            &raw const pg_leftmost_one_pos,
        ];
        let _: [*const [uint8; 256]; 2] = [
            &raw const pg_sys::pg_rightmost_one_pos,
            &raw const pg_rightmost_one_pos,
        ];
        let _: [*const [uint8; 256]; 2] = [
            &raw const pg_sys::pg_number_of_ones,
            &raw const pg_number_of_ones,
        ];
    }
};

/*
 * Array giving the position of the left-most set bit for each possible
 * byte value.  We count the right-most position as the 0th bit, and the
 * left-most the 7th bit.  The 0th entry of the array should not be used.
 *
 * Note: this is not used by the functions in pg_bitutils.h when
 * HAVE__BUILTIN_CLZ is defined, but we provide it anyway, so that
 * extensions possibly compiled with a different compiler can use it.
 */
#[rustfmt::skip]
#[unsafe(no_mangle)]
pub static pg_leftmost_one_pos: [uint8; 256] = [
    0, 0, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3,
    4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4,
    5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5,
    5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5,
    6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6,
    6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6,
    6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6,
    6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
];

/*
 * Array giving the position of the right-most set bit for each possible
 * byte value.  We count the right-most position as the 0th bit, and the
 * left-most the 7th bit.  The 0th entry of the array should not be used.
 *
 * Note: this is not used by the functions in pg_bitutils.h when
 * HAVE__BUILTIN_CTZ is defined, but we provide it anyway, so that
 * extensions possibly compiled with a different compiler can use it.
 */
#[rustfmt::skip]
#[unsafe(no_mangle)]
pub static pg_rightmost_one_pos: [uint8; 256] = [
    0, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    4, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    5, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    4, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    6, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    4, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    5, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    4, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    7, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    4, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    5, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    4, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    6, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    4, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    5, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
    4, 0, 1, 0, 2, 0, 1, 0, 3, 0, 1, 0, 2, 0, 1, 0,
];

/*
 * Array giving the number of 1-bits in each possible byte value.
 *
 * Note: we export this for use by functions in which explicit use
 * of the popcount functions seems unlikely to be a win.
 */
#[rustfmt::skip]
#[unsafe(no_mangle)]
pub static pg_number_of_ones: [uint8; 256] = [
    0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4,
    1, 2, 2, 3, 2, 3, 3, 4, 2, 3, 3, 4, 3, 4, 4, 5,
    1, 2, 2, 3, 2, 3, 3, 4, 2, 3, 3, 4, 3, 4, 4, 5,
    2, 3, 3, 4, 3, 4, 4, 5, 3, 4, 4, 5, 4, 5, 5, 6,
    1, 2, 2, 3, 2, 3, 3, 4, 2, 3, 3, 4, 3, 4, 4, 5,
    2, 3, 3, 4, 3, 4, 4, 5, 3, 4, 4, 5, 4, 5, 5, 6,
    2, 3, 3, 4, 3, 4, 4, 5, 3, 4, 4, 5, 4, 5, 5, 6,
    3, 4, 4, 5, 4, 5, 5, 6, 4, 5, 5, 6, 5, 6, 6, 7,
    1, 2, 2, 3, 2, 3, 3, 4, 2, 3, 3, 4, 3, 4, 4, 5,
    2, 3, 3, 4, 3, 4, 4, 5, 3, 4, 4, 5, 4, 5, 5, 6,
    2, 3, 3, 4, 3, 4, 4, 5, 3, 4, 4, 5, 4, 5, 5, 6,
    3, 4, 4, 5, 4, 5, 5, 6, 4, 5, 5, 6, 5, 6, 6, 7,
    2, 3, 3, 4, 3, 4, 4, 5, 3, 4, 4, 5, 4, 5, 5, 6,
    3, 4, 4, 5, 4, 5, 5, 6, 4, 5, 5, 6, 5, 6, 6, 7,
    3, 4, 4, 5, 4, 5, 5, 6, 4, 5, 5, 6, 5, 6, 6, 7,
    4, 5, 5, 6, 5, 6, 6, 7, 5, 6, 6, 7, 6, 7, 7, 8,
];

/*
 * pg_popcount_portable
 *		Returns the number of 1-bits in buf
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_popcount_portable(mut buf: *const c_char, mut bytes: c_int) -> uint64 {
    let mut popcnt: uint64 = 0;

    /* #if SIZEOF_VOID_P >= 8: a test of the pointer's size, a constant */
    if SIZEOF_VOID_P >= 8 {
        /* Process in 64-bit chunks if the buffer is aligned. */
        if buf as usize == TYPEALIGN(8, buf as usize) {
            let mut words: *const uint64 = buf as *const uint64;

            while bytes >= 8 {
                popcnt += pg_popcount64(*words) as uint64;
                words = words.add(1);
                bytes -= 8;
            }

            buf = words as *const c_char;
        }
    }

    /* Process any remaining bytes */
    /* while (bytes--): bytes is not read after the loop */
    while bytes != 0 {
        bytes -= 1;
        popcnt += pg_number_of_ones[*buf as c_uchar as usize] as uint64;
        buf = buf.add(1);
    }

    popcnt
}

/*
 * pg_popcount_masked_portable
 *		Returns the number of 1-bits in buf after applying the mask to each byte
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_popcount_masked_portable(
    mut buf: *const c_char,
    mut bytes: c_int,
    mask: uint8,
) -> uint64 {
    let mut popcnt: uint64 = 0;

    /* #if SIZEOF_VOID_P >= 8: a test of the pointer's size, a constant */
    if SIZEOF_VOID_P >= 8 {
        /* Process in 64-bit chunks if the buffer is aligned */
        let maskv: uint64 = !0_u64 / 0xFF * mask as uint64;

        if buf as usize == TYPEALIGN(8, buf as usize) {
            let mut words: *const uint64 = buf as *const uint64;

            while bytes >= 8 {
                popcnt += pg_popcount64(*words & maskv) as uint64;
                words = words.add(1);
                bytes -= 8;
            }

            buf = words as *const c_char;
        }
    }

    /* Process any remaining bytes */
    /* while (bytes--): bytes is not read after the loop */
    while bytes != 0 {
        bytes -= 1;
        popcnt += pg_number_of_ones[(*buf as c_uchar as c_int & mask as c_int) as usize] as uint64;
        buf = buf.add(1);
    }

    popcnt
}

/*
 * #if !defined(HAVE_X86_64_POPCNTQ) && !defined(USE_NEON)
 *
 * USE_NEON is c.h's, from the compiler's target (defined(__aarch64__) &&
 * defined(__ARM_NEON)), as in port/simd.h's twins.
 */

/*
 * When special CPU instructions are not available, there's no point in using
 * function pointers to vary the implementation.  We instead just make these
 * actual external functions.  The compiler should be able to inline the
 * portable versions here.
 */

/*
 * pg_popcount_optimized
 *		Returns the number of 1-bits in buf
 */
#[cfg(not(any(
    HAVE_X86_64_POPCNTQ,
    all(target_arch = "aarch64", target_feature = "neon")
)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_popcount_optimized(buf: *const c_char, bytes: c_int) -> uint64 {
    pg_popcount_portable(buf, bytes)
}

/*
 * pg_popcount_masked_optimized
 *		Returns the number of 1-bits in buf after applying the mask to each byte
 */
#[cfg(not(any(
    HAVE_X86_64_POPCNTQ,
    all(target_arch = "aarch64", target_feature = "neon")
)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_popcount_masked_optimized(
    buf: *const c_char,
    bytes: c_int,
    mask: uint8,
) -> uint64 {
    pg_popcount_masked_portable(buf, bytes, mask)
}

/* #endif: ! HAVE_X86_64_POPCNTQ && ! USE_NEON */
