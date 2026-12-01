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

/*
 * UINT16
 */

/// ```c
/// static inline bool
/// pg_neg_u16_overflow(uint16 a, int16 *result)
/// ```
///
/// If -a overflows int16, return true, otherwise store -a into *result.
///
/// `__builtin_sub_overflow(0, a, result)` computes 0 - a in infinite
/// precision, stores it wrapped to int16 and returns whether it did not fit.
/// -(a as i32) is that infinite-precision value, since a is at most 65535.
#[inline(always)]
pub unsafe fn pg_neg_u16_overflow(a: uint16, result: *mut int16) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        let res: int32 = -(a as int32);

        *result = res as int16;
        res < PG_INT16_MIN || res > PG_INT16_MAX
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: int32 = -(a as int32);

        if unlikely(res < PG_INT16_MIN) {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int16;
        false
    }
}

/// ```c
/// static inline bool
/// pg_neg_u32_overflow(uint32 a, int32 *result)
/// ```
///
/// If -a overflows int32, return true, otherwise store -a into *result.
///
/// As for pg_neg_u16_overflow, the builtin's infinite-precision 0 - a is
/// -(a as i64), stored wrapped to int32.
#[inline(always)]
pub unsafe fn pg_neg_u32_overflow(a: uint32, result: *mut int32) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        let res: int64 = -(a as int64);

        *result = res as int32;
        res < PG_INT32_MIN as int64 || res > PG_INT32_MAX as int64
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: int64 = -(a as int64);

        if unlikely(res < PG_INT32_MIN as int64) {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int32;
        false
    }
}

/// ```c
/// static inline bool
/// pg_neg_u64_overflow(uint64 a, int64 *result)
/// ```
///
/// If -a overflows int64, return true, otherwise store -a into *result.
///
/// The builtin's infinite-precision 0 - a is -(a as i128), stored wrapped
/// to int64.
///
/// Without the builtin, the header has two branches, one under HAVE_INT128
/// (which c.h, not pg_config.h, defines) and a portable one.  They return
/// the same value and store the same *result for every a (-a when it fits,
/// 0x5EED otherwise), so the twin carries the portable one only.
#[inline(always)]
pub unsafe fn pg_neg_u64_overflow(a: uint64, result: *mut int64) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        let res: i128 = -(a as i128);

        *result = res as int64;
        res < PG_INT64_MIN as i128 || res > PG_INT64_MAX as i128
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        if unlikely(a > (PG_INT64_MAX as uint64).wrapping_add(1)) {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        if unlikely(a == (PG_INT64_MAX as uint64).wrapping_add(1)) {
            *result = PG_INT64_MIN;
        } else {
            *result = (a as int64).wrapping_neg();
        }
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
