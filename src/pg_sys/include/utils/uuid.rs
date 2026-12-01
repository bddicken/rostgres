//! Twins of the inline functions and macros in src/include/utils/uuid.h.

use crate::*;

/* fmgr interface macros */

/// ```c
/// static inline Datum
/// UUIDPGetDatum(const pg_uuid_t *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
#[inline(always)]
pub fn UUIDPGetDatum(X: *const pg_uuid_t) -> Datum {
    PointerGetDatum(X)
}

/// ```c
/// static inline pg_uuid_t *
/// DatumGetUUIDP(Datum X)
/// {
///     return (pg_uuid_t *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetUUIDP(X: Datum) -> *mut pg_uuid_t {
    DatumGetPointer(X) as *mut pg_uuid_t
}

/// `#define PG_GETARG_UUID_P(X) DatumGetUUIDP(PG_GETARG_DATUM(X))`
#[inline(always)]
pub unsafe fn PG_GETARG_UUID_P(fcinfo: FunctionCallInfo, n: usize) -> *mut pg_uuid_t {
    DatumGetUUIDP(PG_GETARG_DATUM(fcinfo, n))
}
