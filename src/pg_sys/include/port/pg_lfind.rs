//! Twins of the inline functions in src/include/port/pg_lfind.h.
//!
//! Optimized linear search routines using SIMD intrinsics where available.
//! The SIMD selection follows port/simd.h (see simd.rs): the `#ifndef
//! USE_NO_SIMD` code is compiled for x86-64 and for aarch64 with NEON.
//!
//! Only the functions that ported code uses so far have twins.

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
use core::mem::size_of;

use crate::*;

/// pg_lfind32_one_by_one_helper
///
/// Searches the array of integers one-by-one.  The caller is responsible for
/// ensuring that there are at least "nelem" integers in the array.
///
/// ```c
/// for (uint32 i = 0; i < nelem; i++)
/// {
///     if (key == base[i])
///         return true;
/// }
///
/// return false;
/// ```
#[inline(always)]
pub unsafe fn pg_lfind32_one_by_one_helper(
    key: uint32,
    base: *const uint32,
    nelem: uint32,
) -> bool {
    let mut i: uint32 = 0;
    while i < nelem {
        if key == *base.add(i as usize) {
            return true;
        }
        i += 1;
    }

    false
}

/// pg_lfind32_simd_helper
///
/// Searches one 4-register-block of integers.  The caller is responsible for
/// ensuring that there are at least 4-registers-worth of integers remaining.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[inline(always)]
pub unsafe fn pg_lfind32_simd_helper(keys: Vector32, base: *const uint32) -> bool {
    let nelem_per_vector: uint32 = (size_of::<Vector32>() / size_of::<uint32>()) as uint32;
    let mut vals1: Vector32 = core::mem::zeroed();
    let mut vals2: Vector32 = core::mem::zeroed();
    let mut vals3: Vector32 = core::mem::zeroed();
    let mut vals4: Vector32 = core::mem::zeroed();
    let result1: Vector32;
    let result2: Vector32;
    let result3: Vector32;
    let result4: Vector32;
    let tmp1: Vector32;
    let tmp2: Vector32;
    let result: Vector32;

    /* load the next block into 4 registers */
    vector32_load(&raw mut vals1, base);
    vector32_load(&raw mut vals2, base.add(nelem_per_vector as usize));
    vector32_load(&raw mut vals3, base.add((nelem_per_vector * 2) as usize));
    vector32_load(&raw mut vals4, base.add((nelem_per_vector * 3) as usize));

    /* compare each value to the key */
    result1 = vector32_eq(keys, vals1);
    result2 = vector32_eq(keys, vals2);
    result3 = vector32_eq(keys, vals3);
    result4 = vector32_eq(keys, vals4);

    /* combine the results into a single variable */
    tmp1 = vector32_or(result1, result2);
    tmp2 = vector32_or(result3, result4);
    result = vector32_or(tmp1, tmp2);

    /* return whether there was a match */
    vector32_is_highbit_set(result)
}

/// pg_lfind32
///
/// Return true if there is an element in 'base' that equals 'key', otherwise
/// return false.
#[inline(always)]
pub unsafe fn pg_lfind32(key: uint32, base: *const uint32, nelem: uint32) -> bool {
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    {
        let mut i: uint32 = 0;

        /*
         * For better instruction-level parallelism, each loop iteration operates
         * on a block of four registers.
         */
        let keys: Vector32 = vector32_broadcast(key); /* load copies of key */
        let nelem_per_vector: uint32 = (size_of::<Vector32>() / size_of::<uint32>()) as uint32;
        let nelem_per_iteration: uint32 = 4 * nelem_per_vector;

        /* round down to multiple of elements per iteration */
        let tail_idx: uint32 = nelem & !(nelem_per_iteration - 1);

        /* #if defined(USE_ASSERT_CHECKING) */
        let assert_result: bool = if ASSERT_CHECKING {
            pg_lfind32_one_by_one_helper(key, base, nelem)
        } else {
            false
        };

        /*
         * If there aren't enough elements for the SIMD code, use the standard
         * one-by-one linear search code.
         */
        if nelem < nelem_per_iteration {
            return pg_lfind32_one_by_one_helper(key, base, nelem);
        }

        /*
         * Process as many elements as possible with a block of 4 registers.
         */
        loop {
            if pg_lfind32_simd_helper(keys, base.add(i as usize)) {
                crate::Assert!(assert_result);
                return true;
            }

            i += nelem_per_iteration;

            if i >= tail_idx {
                break;
            }
        }

        /*
         * Process the last 'nelem_per_iteration' elements in the array with a
         * 4-register block.  This will cause us to check a subset of the elements
         * more than once, but that won't affect correctness, and testing has
         * demonstrated that this helps more cases than it harms.
         */
        crate::Assert!(
            assert_result
                == pg_lfind32_simd_helper(keys, base.add((nelem - nelem_per_iteration) as usize))
        );
        pg_lfind32_simd_helper(keys, base.add((nelem - nelem_per_iteration) as usize))
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    {
        /* Process the elements one at a time. */
        pg_lfind32_one_by_one_helper(key, base, nelem)
    }
}

/* added by c1 */

/// pg_lfind8
///
/// Return true if there is an element in 'base' that equals 'key', otherwise
/// return false.
///
/// `tail_idx = nelem & ~(sizeof(Vector8) - 1)` is computed in size_t and
/// converted to uint32, as in C.
#[inline(always)]
pub unsafe fn pg_lfind8(key: uint8, base: *const uint8, nelem: uint32) -> bool {
    let mut i: uint32;

    /* round down to multiple of vector length */
    let tail_idx: uint32 = (nelem as usize & !(core::mem::size_of::<Vector8>() - 1)) as uint32;
    let mut chunk: Vector8 = core::mem::zeroed(); /* uninitialized in the C */

    i = 0;
    while i < tail_idx {
        vector8_load(&raw mut chunk, base.add(i as usize));
        if vector8_has(chunk, key) {
            return true;
        }
        i += core::mem::size_of::<Vector8>() as uint32;
    }

    /* Process the remaining elements one at a time. */
    while i < nelem {
        if key == *base.add(i as usize) {
            return true;
        }
        i += 1;
    }

    false
}

/// pg_lfind8_le
///
/// Return true if there is an element in 'base' that is less than or equal to
/// 'key', otherwise return false.
#[inline(always)]
pub unsafe fn pg_lfind8_le(key: uint8, base: *const uint8, nelem: uint32) -> bool {
    let mut i: uint32;

    /* round down to multiple of vector length */
    let tail_idx: uint32 = (nelem as usize & !(core::mem::size_of::<Vector8>() - 1)) as uint32;
    let mut chunk: Vector8 = core::mem::zeroed(); /* uninitialized in the C */

    i = 0;
    while i < tail_idx {
        vector8_load(&raw mut chunk, base.add(i as usize));
        if vector8_has_le(chunk, key) {
            return true;
        }
        i += core::mem::size_of::<Vector8>() as uint32;
    }

    /* Process the remaining elements one at a time. */
    while i < nelem {
        if *base.add(i as usize) <= key {
            return true;
        }
        i += 1;
    }

    false
}
