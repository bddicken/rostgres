//! Twins of the inline functions in src/include/utils/float.h.

use crate::*;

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
