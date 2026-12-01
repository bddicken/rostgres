//! Twins of the macros and inline functions in src/include/utils/geo_decls.h.

use core::ffi::*;

use crate::*;

/*--------------------------------------------------------------------
 * Useful floating point utilities and constants.
 *--------------------------------------------------------------------
 *
 * "Fuzzy" floating-point comparisons: values within EPSILON of each other
 * are considered equal.  Beware of normal reasoning about the behavior of
 * these comparisons, since for example FPeq does not behave transitively.
 *
 * Note that these functions are not NaN-aware and will give FALSE for
 * any case involving NaN inputs.
 *
 * Also note that these will give sane answers for infinite inputs,
 * where it's important to avoid computing Inf minus Inf; we do so
 * by eliminating equality cases before subtracting.
 */

/// `#define EPSILON 1.0E-06`
///
/// A double constant.  Bindgen does not emit it; it is in BLOCKLIST so that
/// this is the only definition should a later bindgen start to.  The header
/// always defines it, so the `#ifdef EPSILON` branches below are the ones
/// taken.
pub const EPSILON: c_double = 1.0E-06;

/// ```c
/// static inline bool
/// FPlt(double A, double B)
/// {
///     return A + EPSILON < B;
/// }
/// ```
#[inline(always)]
pub fn FPlt(A: c_double, B: c_double) -> bool {
    A + EPSILON < B
}

/// ```c
/// static inline bool
/// FPle(double A, double B)
/// {
///     return A <= B + EPSILON;
/// }
/// ```
#[inline(always)]
pub fn FPle(A: c_double, B: c_double) -> bool {
    A <= B + EPSILON
}

/// ```c
/// static inline bool
/// FPgt(double A, double B)
/// {
///     return A > B + EPSILON;
/// }
/// ```
#[inline(always)]
pub fn FPgt(A: c_double, B: c_double) -> bool {
    A > B + EPSILON
}

/// ```c
/// static inline bool
/// FPge(double A, double B)
/// {
///     return A + EPSILON >= B;
/// }
/// ```
#[inline(always)]
pub fn FPge(A: c_double, B: c_double) -> bool {
    A + EPSILON >= B
}

/*
 * fmgr interface functions
 *
 * Path and Polygon are toastable varlena types, the others are just
 * fixed-size pass-by-reference types.
 */

/// ```c
/// static inline Point *
/// DatumGetPointP(Datum X)
/// {
///     return (Point *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetPointP(X: Datum) -> *mut Point {
    DatumGetPointer(X) as *mut Point
}

/// ```c
/// static inline BOX *
/// DatumGetBoxP(Datum X)
/// {
///     return (BOX *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetBoxP(X: Datum) -> *mut BOX {
    DatumGetPointer(X) as *mut BOX
}

/// ```c
/// static inline Datum
/// BoxPGetDatum(const BOX *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_BOX_P(x) return BoxPGetDatum(x)`
#[inline(always)]
pub fn BoxPGetDatum(X: *const BOX) -> Datum {
    PointerGetDatum(X)
}

/// ```c
/// static inline POLYGON *
/// DatumGetPolygonP(Datum X)
/// {
///     return (POLYGON *) PG_DETOAST_DATUM(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetPolygonP(X: Datum) -> *mut POLYGON {
    PG_DETOAST_DATUM(X) as *mut POLYGON
}

/// `#define PG_GETARG_POLYGON_P(n) DatumGetPolygonP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_POLYGON_P(fcinfo: FunctionCallInfo, n: usize) -> *mut POLYGON {
    DatumGetPolygonP(PG_GETARG_DATUM(fcinfo, n))
}
