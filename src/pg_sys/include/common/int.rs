//! Twins of the inline functions in src/include/common/int.h.
//!
//! The header chooses between the compiler's overflow builtins and a
//! portable fallback with `#if defined(HAVE__BUILTIN_OP_OVERFLOW)`.  The two
//! return the same value but leave different things in `*result` after an
//! overflow, so the twins choose the same way (see CONFIG_CFGS in build.rs).

use core::ffi::*;

use crate::*;

/*
 * INT32
 */

/// ```c
/// static inline bool
/// pg_add_s32_overflow(int32 a, int32 b, int32 *result)
/// ```
///
/// If a + b overflows, return true, otherwise store the result of a + b
/// into *result.  The content of *result is implementation defined in case
/// of overflow.
#[inline(always)]
pub unsafe fn pg_add_s32_overflow(a: int32, b: int32, result: *mut int32) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /*
         * __builtin_add_overflow() stores the sum wrapped to the result type
         * and returns whether it wrapped, which is what overflowing_add()
         * does.
         */
        let (res, overflow) = a.overflowing_add(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: int64 = a as int64 + b as int64;

        if res > PG_INT32_MAX as int64 || res < PG_INT32_MIN as int64 {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int32;
        false
    }
}

/// ```c
/// static inline bool
/// pg_mul_s32_overflow(int32 a, int32 b, int32 *result)
/// ```
///
/// If a * b overflows, return true, otherwise store the result of a * b
/// into *result.  The content of *result is implementation defined in case
/// of overflow.
#[inline(always)]
pub unsafe fn pg_mul_s32_overflow(a: int32, b: int32, result: *mut int32) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /*
         * __builtin_mul_overflow() stores the product wrapped to the result
         * type and returns whether it wrapped, which is what
         * overflowing_mul() does.
         */
        let (res, overflow) = a.overflowing_mul(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: int64 = a as int64 * b as int64;

        if res > PG_INT32_MAX as int64 || res < PG_INT32_MIN as int64 {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int32;
        false
    }
}

/// Comparison routines for integer types.  These are meant to be used with
/// qsort() and friends: `(a > b) - (a < b)`, each comparison yielding an int.
#[inline(always)]
pub fn pg_cmp_s32(a: int32, b: int32) -> c_int {
    (a > b) as c_int - (a < b) as c_int
}

/// ```c
/// static inline int
/// pg_cmp_u32(uint32 a, uint32 b)
/// {
///     return (a > b) - (a < b);
/// }
/// ```
///
/// Each comparison is an int, 0 or 1.
#[inline(always)]
pub fn pg_cmp_u32(a: uint32, b: uint32) -> c_int {
    (a > b) as c_int - (a < b) as c_int
}
