//! Twins of the inline functions in src/include/access/gin.h.

use crate::*;

/// ```c
/// static inline Datum
/// GinTernaryValueGetDatum(GinTernaryValue X)
/// {
///     return (Datum) X;
/// }
/// ```
///
/// GinTernaryValue is a `char`, so the conversion extends the sign where
/// `char` is signed, as in C.
#[inline(always)]
pub fn GinTernaryValueGetDatum(X: GinTernaryValue) -> Datum {
    X as Datum
}
