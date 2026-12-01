//! Twins of the inline functions and macros in src/include/utils/numeric.h.

use crate::*;

/*
 * fmgr interface macros
 */

#[inline(always)]
pub unsafe fn DatumGetNumeric(X: Datum) -> Numeric {
    PG_DETOAST_DATUM(X) as Numeric
}

#[inline(always)]
pub fn NumericGetDatum(X: Numeric) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_NUMERIC(n) DatumGetNumeric(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_NUMERIC(fcinfo: FunctionCallInfo, n: usize) -> Numeric {
    DatumGetNumeric(PG_GETARG_DATUM(fcinfo, n))
}

/// ```c
/// static inline Numeric
/// DatumGetNumericCopy(Datum X)
/// {
///     return (Numeric) PG_DETOAST_DATUM_COPY(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetNumericCopy(X: Datum) -> Numeric {
    PG_DETOAST_DATUM_COPY(X) as Numeric
}
