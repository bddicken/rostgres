//! Twins of the inline functions in src/include/common/int.h.
//!
//! The header chooses between the compiler's overflow builtins and a
//! portable fallback with `#if defined(HAVE__BUILTIN_OP_OVERFLOW)`.  The two
//! return the same value but leave different things in `*result` after an
//! overflow, so the twins choose the same way (see CONFIG_CFGS in build.rs).

use core::ffi::*;

use crate::*;

/*
 * INT16
 */

/// ```c
/// static inline bool
/// pg_add_s16_overflow(int16 a, int16 b, int16 *result)
/// ```
///
/// If a + b overflows, return true, otherwise store the result of a + b
/// into *result.  The content of *result is implementation defined in case
/// of overflow.
#[inline(always)]
pub unsafe fn pg_add_s16_overflow(a: int16, b: int16, result: *mut int16) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_add_overflow(): the wrapped sum, and whether it wrapped */
        let (res, overflow) = a.overflowing_add(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: int32 = a as int32 + b as int32;

        if res > PG_INT16_MAX || res < PG_INT16_MIN {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int16;
        false
    }
}

/// ```c
/// static inline bool
/// pg_sub_s16_overflow(int16 a, int16 b, int16 *result)
/// ```
///
/// If a - b overflows, return true, otherwise store the result of a - b
/// into *result.  The content of *result is implementation defined in case
/// of overflow.
#[inline(always)]
pub unsafe fn pg_sub_s16_overflow(a: int16, b: int16, result: *mut int16) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_sub_overflow(): the wrapped difference, and whether it wrapped */
        let (res, overflow) = a.overflowing_sub(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: int32 = a as int32 - b as int32;

        if res > PG_INT16_MAX || res < PG_INT16_MIN {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int16;
        false
    }
}

/// ```c
/// static inline bool
/// pg_mul_s16_overflow(int16 a, int16 b, int16 *result)
/// ```
///
/// If a * b overflows, return true, otherwise store the result of a * b
/// into *result.  The content of *result is implementation defined in case
/// of overflow.
#[inline(always)]
pub unsafe fn pg_mul_s16_overflow(a: int16, b: int16, result: *mut int16) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_mul_overflow(): the wrapped product, and whether it wrapped */
        let (res, overflow) = a.overflowing_mul(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: int32 = a as int32 * b as int32;

        if res > PG_INT16_MAX || res < PG_INT16_MIN {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int16;
        false
    }
}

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
/// pg_sub_s32_overflow(int32 a, int32 b, int32 *result)
/// ```
///
/// If a - b overflows, return true, otherwise store the result of a - b
/// into *result.  The content of *result is implementation defined in case
/// of overflow.
#[inline(always)]
pub unsafe fn pg_sub_s32_overflow(a: int32, b: int32, result: *mut int32) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_sub_overflow(): the wrapped difference, and whether it wrapped */
        let (res, overflow) = a.overflowing_sub(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: int64 = a as int64 - b as int64;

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

/// ```c
/// static inline bool
/// pg_neg_s32_overflow(int32 a, int32 *result)
/// ```
///
/// If -a overflows, return true, otherwise store -a into *result.
///
/// The builtin computes 0 - a: the negation wrapped to int32, and whether it
/// wrapped, which is what overflowing_neg() does.
#[inline(always)]
pub unsafe fn pg_neg_s32_overflow(a: int32, result: *mut int32) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        let (res, overflow) = a.overflowing_neg();

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        if unlikely(a == PG_INT32_MIN) {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = -a;
        false
    }
}

/// ```c
/// static inline uint32
/// pg_abs_s32(int32 a)
/// {
///     /*
///      * This first widens the argument from int32 to int64 for use with
///      * i64abs().  The result is then narrowed from int64 to uint32.  This
///      * prevents any possibility of overflow.
///      */
///     return (uint32) i64abs((int64) a);
/// }
/// ```
#[inline(always)]
pub unsafe fn pg_abs_s32(a: int32) -> uint32 {
    i64abs(a as int64) as uint32
}

/*
 * INT64
 */

/// ```c
/// static inline bool
/// pg_add_s64_overflow(int64 a, int64 b, int64 *result)
/// ```
///
/// The header has three branches: the compiler builtin, int128 arithmetic
/// (HAVE_INT128, which c.h defines when pg_config.h has PG_INT128_TYPE and
/// the compiler can align it, as every supported compiler can), and a
/// portable test.
#[inline(always)]
pub unsafe fn pg_add_s64_overflow(a: int64, b: int64, result: *mut int64) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_add_overflow(): the wrapped sum, and whether it wrapped */
        let (res, overflow) = a.overflowing_add(b);

        *result = res;
        overflow
    }
    #[cfg(all(not(HAVE__BUILTIN_OP_OVERFLOW), PG_INT128_TYPE))]
    {
        let res: i128 = a as i128 + b as i128;

        if res > PG_INT64_MAX as i128 || res < PG_INT64_MIN as i128 {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int64;
        false
    }
    #[cfg(all(not(HAVE__BUILTIN_OP_OVERFLOW), not(PG_INT128_TYPE)))]
    {
        if (a > 0 && b > 0 && a > PG_INT64_MAX - b) || (a < 0 && b < 0 && a < PG_INT64_MIN - b) {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = a.wrapping_add(b);
        false
    }
}

/// ```c
/// static inline bool
/// pg_sub_s64_overflow(int64 a, int64 b, int64 *result)
/// ```
///
/// Branches as in pg_add_s64_overflow().
#[inline(always)]
pub unsafe fn pg_sub_s64_overflow(a: int64, b: int64, result: *mut int64) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_sub_overflow(): the wrapped difference, and whether it wrapped */
        let (res, overflow) = a.overflowing_sub(b);

        *result = res;
        overflow
    }
    #[cfg(all(not(HAVE__BUILTIN_OP_OVERFLOW), PG_INT128_TYPE))]
    {
        let res: i128 = a as i128 - b as i128;

        if res > PG_INT64_MAX as i128 || res < PG_INT64_MIN as i128 {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int64;
        false
    }
    #[cfg(all(not(HAVE__BUILTIN_OP_OVERFLOW), not(PG_INT128_TYPE)))]
    {
        /*
         * Note: overflow is also possible when a == 0 and b < 0 (specifically,
         * when b == PG_INT64_MIN).
         */
        if (a < 0 && b > 0 && a < PG_INT64_MIN + b) || (a >= 0 && b < 0 && a > PG_INT64_MAX + b) {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = a.wrapping_sub(b);
        false
    }
}

/// ```c
/// static inline bool
/// pg_mul_s64_overflow(int64 a, int64 b, int64 *result)
/// ```
///
/// Branches as in pg_add_s64_overflow().
#[inline(always)]
pub unsafe fn pg_mul_s64_overflow(a: int64, b: int64, result: *mut int64) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_mul_overflow(): the wrapped product, and whether it wrapped */
        let (res, overflow) = a.overflowing_mul(b);

        *result = res;
        overflow
    }
    #[cfg(all(not(HAVE__BUILTIN_OP_OVERFLOW), PG_INT128_TYPE))]
    {
        let res: i128 = a as i128 * b as i128;

        if res > PG_INT64_MAX as i128 || res < PG_INT64_MIN as i128 {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as int64;
        false
    }
    #[cfg(all(not(HAVE__BUILTIN_OP_OVERFLOW), not(PG_INT128_TYPE)))]
    {
        /*
         * Overflow can only happen if at least one value is outside the range
         * sqrt(min)..sqrt(max) so check that first as the division can be quite a
         * bit more expensive than the multiplication.
         *
         * Multiplying by 0 or 1 can't overflow of course and checking for 0
         * separately avoids any risk of dividing by 0.  Be careful about dividing
         * INT_MIN by -1 also, note reversing the a and b to ensure we're always
         * dividing it by a positive value.
         *
         */
        if (a > PG_INT32_MAX as int64
            || a < PG_INT32_MIN as int64
            || b > PG_INT32_MAX as int64
            || b < PG_INT32_MIN as int64)
            && a != 0
            && a != 1
            && b != 0
            && b != 1
            && ((a > 0 && b > 0 && a > PG_INT64_MAX / b)
                || (a > 0 && b < 0 && b < PG_INT64_MIN / a)
                || (a < 0 && b > 0 && a < PG_INT64_MIN / b)
                || (a < 0 && b < 0 && a < PG_INT64_MAX / b))
        {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = a.wrapping_mul(b);
        false
    }
}

/// ```c
/// static inline uint64
/// pg_abs_s64(int64 a)
/// {
///     if (unlikely(a == PG_INT64_MIN))
///         return (uint64) PG_INT64_MAX + 1;
///     return (uint64) i64abs(a);
/// }
/// ```
#[inline(always)]
pub unsafe fn pg_abs_s64(a: int64) -> uint64 {
    if unlikely(a == PG_INT64_MIN) {
        return PG_INT64_MAX as uint64 + 1;
    }
    i64abs(a) as uint64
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

/*
 * UINT64
 */

/// ```c
/// static inline bool
/// pg_add_u64_overflow(uint64 a, uint64 b, uint64 *result)
/// ```
#[inline(always)]
pub unsafe fn pg_add_u64_overflow(a: uint64, b: uint64, result: *mut uint64) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_add_overflow(): the wrapped sum, and whether it wrapped */
        let (res, overflow) = a.overflowing_add(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: uint64 = a.wrapping_add(b);

        if res < a {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res;
        false
    }
}

/// ```c
/// static inline bool
/// pg_mul_u64_overflow(uint64 a, uint64 b, uint64 *result)
/// ```
///
/// The header has three branches: the compiler builtin, uint128 arithmetic
/// (HAVE_INT128, see pg_add_s64_overflow) and a portable test.
#[inline(always)]
pub unsafe fn pg_mul_u64_overflow(a: uint64, b: uint64, result: *mut uint64) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_mul_overflow(): the wrapped product, and whether it wrapped */
        let (res, overflow) = a.overflowing_mul(b);

        *result = res;
        overflow
    }
    #[cfg(all(not(HAVE__BUILTIN_OP_OVERFLOW), PG_INT128_TYPE))]
    {
        let res: u128 = a as u128 * b as u128;

        if res > PG_UINT64_MAX as u128 {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res as uint64;
        false
    }
    #[cfg(all(not(HAVE__BUILTIN_OP_OVERFLOW), not(PG_INT128_TYPE)))]
    {
        let res: uint64 = a.wrapping_mul(b);

        if a != 0 && b != res / a {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res;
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

/*
 * size_t
 */

/// ```c
/// static inline bool
/// pg_add_size_overflow(size_t a, size_t b, size_t *result)
/// ```
///
/// size_t is `usize`, as everywhere in the bindings.
#[inline(always)]
pub unsafe fn pg_add_size_overflow(a: usize, b: usize, result: *mut usize) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_add_overflow(): the wrapped sum, and whether it wrapped */
        let (res, overflow) = a.overflowing_add(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: usize = a.wrapping_add(b);

        if res < a {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res;
        false
    }
}

/// ```c
/// static inline bool
/// pg_mul_size_overflow(size_t a, size_t b, size_t *result)
/// ```
#[inline(always)]
pub unsafe fn pg_mul_size_overflow(a: usize, b: usize, result: *mut usize) -> bool {
    #[cfg(HAVE__BUILTIN_OP_OVERFLOW)]
    {
        /* __builtin_mul_overflow(): the wrapped product, and whether it wrapped */
        let (res, overflow) = a.overflowing_mul(b);

        *result = res;
        overflow
    }
    #[cfg(not(HAVE__BUILTIN_OP_OVERFLOW))]
    {
        let res: usize = a.wrapping_mul(b);

        if a != 0 && b != res / a {
            *result = 0x5EED; /* to avoid spurious warnings */
            return true;
        }
        *result = res;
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
/// pg_cmp_s16(int16 a, int16 b)
/// {
///     return (int32) a - (int32) b;
/// }
/// ```
///
/// The difference of two int16 values fits in an int32, so it cannot wrap.
#[inline(always)]
pub fn pg_cmp_s16(a: int16, b: int16) -> c_int {
    a as int32 - b as int32
}

/// ```c
/// static inline int
/// pg_cmp_u16(uint16 a, uint16 b)
/// {
///     return (int32) a - (int32) b;
/// }
/// ```
///
/// The difference of two uint16 values fits in an int32, so it cannot wrap.
#[inline(always)]
pub fn pg_cmp_u16(a: uint16, b: uint16) -> c_int {
    a as int32 - b as int32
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

/// ```c
/// static inline int
/// pg_cmp_u64(uint64 a, uint64 b)
/// {
///     return (a > b) - (a < b);
/// }
/// ```
///
/// Each comparison is an int, 0 or 1.
#[inline(always)]
pub fn pg_cmp_u64(a: uint64, b: uint64) -> c_int {
    (a > b) as c_int - (a < b) as c_int
}
