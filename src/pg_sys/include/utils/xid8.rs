//! Twins of the inline functions and macros in src/include/utils/xid8.h.

use crate::*;

/// ```c
/// static inline FullTransactionId
/// DatumGetFullTransactionId(Datum X)
/// {
///     return FullTransactionIdFromU64(DatumGetUInt64(X));
/// }
/// ```
#[inline(always)]
pub fn DatumGetFullTransactionId(X: Datum) -> FullTransactionId {
    FullTransactionIdFromU64(DatumGetUInt64(X))
}

/// ```c
/// static inline Datum
/// FullTransactionIdGetDatum(FullTransactionId X)
/// {
///     return UInt64GetDatum(U64FromFullTransactionId(X));
/// }
/// ```
#[inline(always)]
pub fn FullTransactionIdGetDatum(X: FullTransactionId) -> Datum {
    UInt64GetDatum(U64FromFullTransactionId(X))
}

/// `#define PG_GETARG_FULLTRANSACTIONID(X) DatumGetFullTransactionId(PG_GETARG_DATUM(X))`
///
/// `PG_RETURN_FULLTRANSACTIONID(X)` has no twin: write
/// `return FullTransactionIdGetDatum(X);`.
#[inline(always)]
pub unsafe fn PG_GETARG_FULLTRANSACTIONID(fcinfo: FunctionCallInfo, X: usize) -> FullTransactionId {
    DatumGetFullTransactionId(PG_GETARG_DATUM(fcinfo, X))
}
