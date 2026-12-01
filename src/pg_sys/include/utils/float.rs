//! Twins of the inline functions in src/include/utils/float.h.

use core::ffi::*;

use crate::*;

/// ```c
/// static inline float4
/// get_float4_infinity(void)
/// {
///     /* C99 standard way */
///     return (float4) INFINITY;
/// }
/// ```
///
/// INFINITY is the float positive infinity.
#[inline(always)]
pub fn get_float4_infinity() -> float4 {
    f32::INFINITY as float4
}

/// ```c
/// static inline float8
/// get_float8_infinity(void)
/// {
///     /* C99 standard way */
///     return (float8) INFINITY;
/// }
/// ```
///
/// INFINITY is the float positive infinity; converted to double it is the
/// double positive infinity.
#[inline(always)]
pub fn get_float8_infinity() -> float8 {
    f32::INFINITY as float8
}

/// ```c
/// static inline float4
/// get_float4_nan(void)
/// {
///     /* C99 standard way */
///     return (float4) NAN;
/// }
/// ```
///
/// NAN is the float quiet NaN with a clear sign bit and an empty payload
/// (`__builtin_nanf("")`), the bits 0x7fc00000, which is f32::NAN.
#[inline(always)]
pub fn get_float4_nan() -> float4 {
    f32::NAN as float4
}

/// ```c
/// static inline float8
/// get_float8_nan(void)
/// {
///     /* C99 standard way */
///     return (float8) NAN;
/// }
/// ```
///
/// NAN is the float quiet NaN; converted to double it is the double quiet
/// NaN with a clear sign bit and an empty payload, 0x7ff8000000000000.
#[inline(always)]
pub fn get_float8_nan() -> float8 {
    f32::NAN as float8
}

/*
 * Routines for operations with the checks for overflow and underflow.
 * The _safe variants report to escontext, which may be NULL.
 */

/// ```c
/// static inline float4
/// float4_pl(const float4 val1, const float4 val2)
/// {
///     float4      result;
///
///     result = val1 + val2;
///     if (unlikely(isinf(result)) && !isinf(val1) && !isinf(val2))
///         float_overflow_error();
///
///     return result;
/// }
/// ```
///
/// The sum is a float sum.  isinf() of a float is tested on the value
/// widened to double, which is an infinity exactly when the float is.
#[inline(always)]
pub unsafe fn float4_pl(val1: float4, val2: float4) -> float4 {
    let result: float4;

    result = val1 + val2;
    if unlikely(crate::libc::isinf(result as c_double) != 0)
        && crate::libc::isinf(val1 as c_double) == 0
        && crate::libc::isinf(val2 as c_double) == 0
    {
        float_overflow_error();
    }

    result
}

/// ```c
/// static inline float8
/// float8_pl_safe(const float8 val1, const float8 val2, struct Node *escontext)
/// {
///     float8      result;
///
///     result = val1 + val2;
///     if (unlikely(isinf(result)) && !isinf(val1) && !isinf(val2))
///         return float_overflow_error_ext(escontext);
///
///     return result;
/// }
/// ```
#[inline(always)]
pub unsafe fn float8_pl_safe(val1: float8, val2: float8, escontext: *mut Node) -> float8 {
    let result: float8;

    result = val1 + val2;
    if unlikely(crate::libc::isinf(result) != 0)
        && crate::libc::isinf(val1) == 0
        && crate::libc::isinf(val2) == 0
    {
        return float_overflow_error_ext(escontext);
    }

    result
}

/// ```c
/// static inline float8
/// float8_pl(const float8 val1, const float8 val2)
/// {
///     return float8_pl_safe(val1, val2, NULL);
/// }
/// ```
#[inline(always)]
pub unsafe fn float8_pl(val1: float8, val2: float8) -> float8 {
    float8_pl_safe(val1, val2, core::ptr::null_mut())
}

/// ```c
/// static inline float4
/// float4_mi(const float4 val1, const float4 val2)
/// {
///     float4      result;
///
///     result = val1 - val2;
///     if (unlikely(isinf(result)) && !isinf(val1) && !isinf(val2))
///         float_overflow_error();
///
///     return result;
/// }
/// ```
#[inline(always)]
pub unsafe fn float4_mi(val1: float4, val2: float4) -> float4 {
    let result: float4;

    result = val1 - val2;
    if unlikely(crate::libc::isinf(result as c_double) != 0)
        && crate::libc::isinf(val1 as c_double) == 0
        && crate::libc::isinf(val2 as c_double) == 0
    {
        float_overflow_error();
    }

    result
}

/// ```c
/// static inline float8
/// float8_mi_safe(const float8 val1, const float8 val2, struct Node *escontext)
/// {
///     float8      result;
///
///     result = val1 - val2;
///     if (unlikely(isinf(result)) && !isinf(val1) && !isinf(val2))
///         return float_overflow_error_ext(escontext);
///
///     return result;
/// }
/// ```
#[inline(always)]
pub unsafe fn float8_mi_safe(val1: float8, val2: float8, escontext: *mut Node) -> float8 {
    let result: float8;

    result = val1 - val2;
    if unlikely(crate::libc::isinf(result) != 0)
        && crate::libc::isinf(val1) == 0
        && crate::libc::isinf(val2) == 0
    {
        return float_overflow_error_ext(escontext);
    }

    result
}

/// ```c
/// static inline float8
/// float8_mi(const float8 val1, const float8 val2)
/// {
///     return float8_mi_safe(val1, val2, NULL);
/// }
/// ```
#[inline(always)]
pub unsafe fn float8_mi(val1: float8, val2: float8) -> float8 {
    float8_mi_safe(val1, val2, core::ptr::null_mut())
}

/// ```c
/// static inline float4
/// float4_mul(const float4 val1, const float4 val2)
/// {
///     float4      result;
///
///     result = val1 * val2;
///     if (unlikely(isinf(result)) && !isinf(val1) && !isinf(val2))
///         float_overflow_error();
///     if (unlikely(result == 0.0f) && val1 != 0.0f && val2 != 0.0f)
///         float_underflow_error();
///
///     return result;
/// }
/// ```
#[inline(always)]
pub unsafe fn float4_mul(val1: float4, val2: float4) -> float4 {
    let result: float4;

    result = val1 * val2;
    if unlikely(crate::libc::isinf(result as c_double) != 0)
        && crate::libc::isinf(val1 as c_double) == 0
        && crate::libc::isinf(val2 as c_double) == 0
    {
        float_overflow_error();
    }
    if unlikely(result == 0.0f32) && val1 != 0.0f32 && val2 != 0.0f32 {
        float_underflow_error();
    }

    result
}

/// ```c
/// static inline float8
/// float8_mul_safe(const float8 val1, const float8 val2, struct Node *escontext)
/// ```
#[inline(always)]
pub unsafe fn float8_mul_safe(val1: float8, val2: float8, escontext: *mut Node) -> float8 {
    let result: float8;

    result = val1 * val2;
    if unlikely(crate::libc::isinf(result) != 0)
        && crate::libc::isinf(val1) == 0
        && crate::libc::isinf(val2) == 0
    {
        return float_overflow_error_ext(escontext);
    }
    if unlikely(result == 0.0) && val1 != 0.0 && val2 != 0.0 {
        return float_underflow_error_ext(escontext);
    }

    result
}

/// ```c
/// static inline float8
/// float8_mul(const float8 val1, const float8 val2)
/// {
///     return float8_mul_safe(val1, val2, NULL);
/// }
/// ```
#[inline(always)]
pub unsafe fn float8_mul(val1: float8, val2: float8) -> float8 {
    float8_mul_safe(val1, val2, core::ptr::null_mut())
}

/// ```c
/// static inline float4
/// float4_div(const float4 val1, const float4 val2)
/// {
///     float4      result;
///
///     if (unlikely(val2 == 0.0f) && !isnan(val1))
///         float_zero_divide_error();
///     result = val1 / val2;
///     if (unlikely(isinf(result)) && !isinf(val1))
///         float_overflow_error();
///     if (unlikely(result == 0.0f) && val1 != 0.0f && !isinf(val2))
///         float_underflow_error();
///
///     return result;
/// }
/// ```
///
/// isnan() of a float is tested on the value widened to double, which is a
/// NaN exactly when the float is.
#[inline(always)]
pub unsafe fn float4_div(val1: float4, val2: float4) -> float4 {
    let result: float4;

    if unlikely(val2 == 0.0f32) && crate::libc::isnan(val1 as c_double) == 0 {
        float_zero_divide_error();
    }
    result = val1 / val2;
    if unlikely(crate::libc::isinf(result as c_double) != 0)
        && crate::libc::isinf(val1 as c_double) == 0
    {
        float_overflow_error();
    }
    if unlikely(result == 0.0f32) && val1 != 0.0f32 && crate::libc::isinf(val2 as c_double) == 0 {
        float_underflow_error();
    }

    result
}

/// ```c
/// static inline float8
/// float8_div_safe(const float8 val1, const float8 val2, struct Node *escontext)
/// ```
#[inline(always)]
pub unsafe fn float8_div_safe(val1: float8, val2: float8, escontext: *mut Node) -> float8 {
    let result: float8;

    if unlikely(val2 == 0.0) && crate::libc::isnan(val1) == 0 {
        return float_zero_divide_error_ext(escontext);
    }
    result = val1 / val2;
    if unlikely(crate::libc::isinf(result) != 0) && crate::libc::isinf(val1) == 0 {
        return float_overflow_error_ext(escontext);
    }
    if unlikely(result == 0.0) && val1 != 0.0 && crate::libc::isinf(val2) == 0 {
        return float_underflow_error_ext(escontext);
    }

    result
}

/// ```c
/// static inline float8
/// float8_div(const float8 val1, const float8 val2)
/// {
///     return float8_div_safe(val1, val2, NULL);
/// }
/// ```
#[inline(always)]
pub unsafe fn float8_div(val1: float8, val2: float8) -> float8 {
    float8_div_safe(val1, val2, core::ptr::null_mut())
}

/*
 * Routines for NaN-aware comparisons
 *
 * We consider all NaNs to be equal and larger than any non-NaN. This is
 * somewhat arbitrary; the important thing is to have a consistent sort
 * order.
 *
 * isnan() of a float is tested on the value widened to double, which is a
 * NaN exactly when the float is.
 */

/// ```c
/// static inline bool
/// float4_eq(const float4 val1, const float4 val2)
/// {
///     return isnan(val1) ? isnan(val2) : !isnan(val2) && val1 == val2;
/// }
/// ```
#[inline(always)]
pub fn float4_eq(val1: float4, val2: float4) -> bool {
    if crate::libc::isnan(val1 as c_double) != 0 {
        crate::libc::isnan(val2 as c_double) != 0
    } else {
        crate::libc::isnan(val2 as c_double) == 0 && val1 == val2
    }
}

/// ```c
/// static inline bool
/// float8_eq(const float8 val1, const float8 val2)
/// {
///     return isnan(val1) ? isnan(val2) : !isnan(val2) && val1 == val2;
/// }
/// ```
#[inline(always)]
pub fn float8_eq(val1: float8, val2: float8) -> bool {
    if crate::libc::isnan(val1) != 0 {
        crate::libc::isnan(val2) != 0
    } else {
        crate::libc::isnan(val2) == 0 && val1 == val2
    }
}

/// ```c
/// static inline bool
/// float4_ne(const float4 val1, const float4 val2)
/// {
///     return isnan(val1) ? !isnan(val2) : isnan(val2) || val1 != val2;
/// }
/// ```
#[inline(always)]
pub fn float4_ne(val1: float4, val2: float4) -> bool {
    if crate::libc::isnan(val1 as c_double) != 0 {
        crate::libc::isnan(val2 as c_double) == 0
    } else {
        crate::libc::isnan(val2 as c_double) != 0 || val1 != val2
    }
}

/// ```c
/// static inline bool
/// float8_ne(const float8 val1, const float8 val2)
/// {
///     return isnan(val1) ? !isnan(val2) : isnan(val2) || val1 != val2;
/// }
/// ```
#[inline(always)]
pub fn float8_ne(val1: float8, val2: float8) -> bool {
    if crate::libc::isnan(val1) != 0 {
        crate::libc::isnan(val2) == 0
    } else {
        crate::libc::isnan(val2) != 0 || val1 != val2
    }
}

/// ```c
/// static inline bool
/// float4_lt(const float4 val1, const float4 val2)
/// {
///     return !isnan(val1) && (isnan(val2) || val1 < val2);
/// }
/// ```
#[inline(always)]
pub fn float4_lt(val1: float4, val2: float4) -> bool {
    crate::libc::isnan(val1 as c_double) == 0
        && (crate::libc::isnan(val2 as c_double) != 0 || val1 < val2)
}

/// ```c
/// static inline bool
/// float8_lt(const float8 val1, const float8 val2)
/// {
///     return !isnan(val1) && (isnan(val2) || val1 < val2);
/// }
/// ```
#[inline(always)]
pub fn float8_lt(val1: float8, val2: float8) -> bool {
    crate::libc::isnan(val1) == 0 && (crate::libc::isnan(val2) != 0 || val1 < val2)
}

/// ```c
/// static inline bool
/// float4_le(const float4 val1, const float4 val2)
/// {
///     return isnan(val2) || (!isnan(val1) && val1 <= val2);
/// }
/// ```
#[inline(always)]
pub fn float4_le(val1: float4, val2: float4) -> bool {
    crate::libc::isnan(val2 as c_double) != 0
        || (crate::libc::isnan(val1 as c_double) == 0 && val1 <= val2)
}

/// ```c
/// static inline bool
/// float8_le(const float8 val1, const float8 val2)
/// {
///     return isnan(val2) || (!isnan(val1) && val1 <= val2);
/// }
/// ```
#[inline(always)]
pub fn float8_le(val1: float8, val2: float8) -> bool {
    crate::libc::isnan(val2) != 0 || (crate::libc::isnan(val1) == 0 && val1 <= val2)
}

/// ```c
/// static inline bool
/// float4_gt(const float4 val1, const float4 val2)
/// {
///     return !isnan(val2) && (isnan(val1) || val1 > val2);
/// }
/// ```
#[inline(always)]
pub fn float4_gt(val1: float4, val2: float4) -> bool {
    crate::libc::isnan(val2 as c_double) == 0
        && (crate::libc::isnan(val1 as c_double) != 0 || val1 > val2)
}

/// ```c
/// static inline bool
/// float8_gt(const float8 val1, const float8 val2)
/// {
///     return !isnan(val2) && (isnan(val1) || val1 > val2);
/// }
/// ```
#[inline(always)]
pub fn float8_gt(val1: float8, val2: float8) -> bool {
    crate::libc::isnan(val2) == 0 && (crate::libc::isnan(val1) != 0 || val1 > val2)
}

/// ```c
/// static inline bool
/// float4_ge(const float4 val1, const float4 val2)
/// {
///     return isnan(val1) || (!isnan(val2) && val1 >= val2);
/// }
/// ```
#[inline(always)]
pub fn float4_ge(val1: float4, val2: float4) -> bool {
    crate::libc::isnan(val1 as c_double) != 0
        || (crate::libc::isnan(val2 as c_double) == 0 && val1 >= val2)
}

/// ```c
/// static inline bool
/// float8_ge(const float8 val1, const float8 val2)
/// {
///     return isnan(val1) || (!isnan(val2) && val1 >= val2);
/// }
/// ```
#[inline(always)]
pub fn float8_ge(val1: float8, val2: float8) -> bool {
    crate::libc::isnan(val1) != 0 || (crate::libc::isnan(val2) == 0 && val1 >= val2)
}

/// ```c
/// static inline float8
/// float8_min(const float8 val1, const float8 val2)
/// {
///     return float8_lt(val1, val2) ? val1 : val2;
/// }
/// ```
#[inline(always)]
pub fn float8_min(val1: float8, val2: float8) -> float8 {
    if float8_lt(val1, val2) { val1 } else { val2 }
}

/// ```c
/// static inline float8
/// float8_max(const float8 val1, const float8 val2)
/// {
///     return float8_gt(val1, val2) ? val1 : val2;
/// }
/// ```
#[inline(always)]
pub fn float8_max(val1: float8, val2: float8) -> float8 {
    if float8_gt(val1, val2) { val1 } else { val2 }
}
