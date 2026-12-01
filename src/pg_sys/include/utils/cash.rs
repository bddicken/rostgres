//! Twins of the inline functions and macros in src/include/utils/cash.h.

use crate::*;

/* Cash is pass-by-reference if and only if int64 is */

/// ```c
/// static inline Cash
/// DatumGetCash(Datum X)
/// {
///     return DatumGetInt64(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetCash(X: Datum) -> Cash {
    DatumGetInt64(X)
}

/// ```c
/// static inline Datum
/// CashGetDatum(Cash X)
/// {
///     return Int64GetDatum(X);
/// }
/// ```
#[inline(always)]
pub fn CashGetDatum(X: Cash) -> Datum {
    Int64GetDatum(X)
}

/// `#define PG_GETARG_CASH(n) DatumGetCash(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_CASH(fcinfo: FunctionCallInfo, n: usize) -> Cash {
    DatumGetCash(PG_GETARG_DATUM(fcinfo, n))
}
