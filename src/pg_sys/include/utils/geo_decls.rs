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

/// `#define FPzero(A) (fabs(A) <= EPSILON)`
///
/// The argument is converted to double by fabs()'s prototype.
#[inline(always)]
pub unsafe fn FPzero(A: c_double) -> bool {
    crate::libc::fabs(A) <= EPSILON
}

/// ```c
/// static inline bool
/// FPeq(double A, double B)
/// {
///     return A == B || fabs(A - B) <= EPSILON;
/// }
/// ```
#[inline(always)]
pub unsafe fn FPeq(A: c_double, B: c_double) -> bool {
    A == B || crate::libc::fabs(A - B) <= EPSILON
}

/// ```c
/// static inline bool
/// FPne(double A, double B)
/// {
///     return A != B && fabs(A - B) > EPSILON;
/// }
/// ```
#[inline(always)]
pub unsafe fn FPne(A: c_double, B: c_double) -> bool {
    A != B && crate::libc::fabs(A - B) > EPSILON
}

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
/// static inline Datum
/// PointPGetDatum(const Point *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_POINT_P(x) return PointPGetDatum(x)`
#[inline(always)]
pub fn PointPGetDatum(X: *const Point) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_POINT_P(n) DatumGetPointP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_POINT_P(fcinfo: FunctionCallInfo, n: usize) -> *mut Point {
    DatumGetPointP(PG_GETARG_DATUM(fcinfo, n))
}

/// ```c
/// static inline LSEG *
/// DatumGetLsegP(Datum X)
/// {
///     return (LSEG *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetLsegP(X: Datum) -> *mut LSEG {
    DatumGetPointer(X) as *mut LSEG
}

/// ```c
/// static inline Datum
/// LsegPGetDatum(const LSEG *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_LSEG_P(x) return LsegPGetDatum(x)`
#[inline(always)]
pub fn LsegPGetDatum(X: *const LSEG) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_LSEG_P(n) DatumGetLsegP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_LSEG_P(fcinfo: FunctionCallInfo, n: usize) -> *mut LSEG {
    DatumGetLsegP(PG_GETARG_DATUM(fcinfo, n))
}

/// ```c
/// static inline PATH *
/// DatumGetPathP(Datum X)
/// {
///     return (PATH *) PG_DETOAST_DATUM(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetPathP(X: Datum) -> *mut PATH {
    PG_DETOAST_DATUM(X) as *mut PATH
}

/// ```c
/// static inline PATH *
/// DatumGetPathPCopy(Datum X)
/// {
///     return (PATH *) PG_DETOAST_DATUM_COPY(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetPathPCopy(X: Datum) -> *mut PATH {
    PG_DETOAST_DATUM_COPY(X) as *mut PATH
}

/// ```c
/// static inline Datum
/// PathPGetDatum(const PATH *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_PATH_P(x) return PathPGetDatum(x)`
#[inline(always)]
pub fn PathPGetDatum(X: *const PATH) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_PATH_P(n) DatumGetPathP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_PATH_P(fcinfo: FunctionCallInfo, n: usize) -> *mut PATH {
    DatumGetPathP(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_PATH_P_COPY(n) DatumGetPathPCopy(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_PATH_P_COPY(fcinfo: FunctionCallInfo, n: usize) -> *mut PATH {
    DatumGetPathPCopy(PG_GETARG_DATUM(fcinfo, n))
}

/// ```c
/// static inline LINE *
/// DatumGetLineP(Datum X)
/// {
///     return (LINE *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetLineP(X: Datum) -> *mut LINE {
    DatumGetPointer(X) as *mut LINE
}

/// ```c
/// static inline Datum
/// LinePGetDatum(const LINE *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_LINE_P(x) return LinePGetDatum(x)`
#[inline(always)]
pub fn LinePGetDatum(X: *const LINE) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_LINE_P(n) DatumGetLineP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_LINE_P(fcinfo: FunctionCallInfo, n: usize) -> *mut LINE {
    DatumGetLineP(PG_GETARG_DATUM(fcinfo, n))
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

/// `#define PG_GETARG_BOX_P(n) DatumGetBoxP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_BOX_P(fcinfo: FunctionCallInfo, n: usize) -> *mut BOX {
    DatumGetBoxP(PG_GETARG_DATUM(fcinfo, n))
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

/// ```c
/// static inline Datum
/// PolygonPGetDatum(const POLYGON *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_POLYGON_P(x) return PolygonPGetDatum(x)`
#[inline(always)]
pub fn PolygonPGetDatum(X: *const POLYGON) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_POLYGON_P(n) DatumGetPolygonP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_POLYGON_P(fcinfo: FunctionCallInfo, n: usize) -> *mut POLYGON {
    DatumGetPolygonP(PG_GETARG_DATUM(fcinfo, n))
}

/// ```c
/// static inline CIRCLE *
/// DatumGetCircleP(Datum X)
/// {
///     return (CIRCLE *) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetCircleP(X: Datum) -> *mut CIRCLE {
    DatumGetPointer(X) as *mut CIRCLE
}

/// ```c
/// static inline Datum
/// CirclePGetDatum(const CIRCLE *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_CIRCLE_P(x) return CirclePGetDatum(x)`
#[inline(always)]
pub fn CirclePGetDatum(X: *const CIRCLE) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_CIRCLE_P(n) DatumGetCircleP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_CIRCLE_P(fcinfo: FunctionCallInfo, n: usize) -> *mut CIRCLE {
    DatumGetCircleP(PG_GETARG_DATUM(fcinfo, n))
}
