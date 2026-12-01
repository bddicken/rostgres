//! Twins of the inline functions in src/include/utils/float.h.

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

/*
 * Routines for operations with the checks for overflow and underflow.
 * The _safe variants report to escontext, which may be NULL.
 */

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
