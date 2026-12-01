//! Twins of the macros and inline functions in src/include/utils/inet.h.

use core::ffi::*;

use crate::libc::AF_INET;
use crate::*;

/*
 * We use these values for the "family" field.
 *
 * Referencing all of the non-AF_INET types to AF_INET lets us work on
 * machines which did not have the appropriate address family (like
 * inet6 addresses when AF_INET6 wasn't present) but didn't cause a
 * dump/reload requirement.  Pre-7.4 databases used AF_INET for the family
 * type on disk.
 *
 * Both are int expressions in C.  inet.h does not include <sys/socket.h>
 * itself, so whether bindgen can evaluate them depends on what the other
 * headers in wrapper.h happen to include on the platform.  They are in
 * BLOCKLIST so that these twins are the only definitions either way.
 */

/// `#define PGSQL_AF_INET (AF_INET + 0)`
#[allow(clippy::identity_op)]
pub const PGSQL_AF_INET: c_int = AF_INET + 0;

/// `#define PGSQL_AF_INET6 (AF_INET + 1)`
pub const PGSQL_AF_INET6: c_int = AF_INET + 1;

/// macaddr is a fixed-length pass-by-reference datatype
///
/// ```c
/// static inline macaddr *
/// DatumGetMacaddrP(Datum X)
/// {
///     return (macaddr *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetMacaddrP(X: Datum) -> *mut macaddr {
    DatumGetPointer(X) as *mut macaddr
}

/// ```c
/// static inline Datum
/// MacaddrPGetDatum(const macaddr *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_MACADDR_P(x) return MacaddrPGetDatum(x)` is written
/// `return MacaddrPGetDatum(x)`.
#[inline(always)]
pub fn MacaddrPGetDatum(X: *const macaddr) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_MACADDR_P(n) DatumGetMacaddrP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_MACADDR_P(fcinfo: FunctionCallInfo, n: usize) -> *mut macaddr {
    DatumGetMacaddrP(PG_GETARG_DATUM(fcinfo, n))
}

/// macaddr8 is a fixed-length pass-by-reference datatype
///
/// ```c
/// static inline macaddr8 *
/// DatumGetMacaddr8P(Datum X)
/// {
///     return (macaddr8 *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetMacaddr8P(X: Datum) -> *mut macaddr8 {
    DatumGetPointer(X) as *mut macaddr8
}

/// ```c
/// static inline Datum
/// Macaddr8PGetDatum(const macaddr8 *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_MACADDR8_P(x) return Macaddr8PGetDatum(x)` is written
/// `return Macaddr8PGetDatum(x)`.
#[inline(always)]
pub fn Macaddr8PGetDatum(X: *const macaddr8) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_MACADDR8_P(n) DatumGetMacaddr8P(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_MACADDR8_P(fcinfo: FunctionCallInfo, n: usize) -> *mut macaddr8 {
    DatumGetMacaddr8P(PG_GETARG_DATUM(fcinfo, n))
}
