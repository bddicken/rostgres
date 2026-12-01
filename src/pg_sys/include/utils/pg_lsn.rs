//! Twins of the inline functions and macros in src/include/utils/pg_lsn.h.

use crate::*;

#[inline(always)]
pub fn DatumGetLSN(X: Datum) -> XLogRecPtr {
    DatumGetInt64(X) as XLogRecPtr
}

#[inline(always)]
pub fn LSNGetDatum(X: XLogRecPtr) -> Datum {
    Int64GetDatum(X as int64)
}

/// `#define PG_GETARG_LSN(n) DatumGetLSN(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_LSN(fcinfo: FunctionCallInfo, n: usize) -> XLogRecPtr {
    DatumGetLSN(PG_GETARG_DATUM(fcinfo, n))
}
