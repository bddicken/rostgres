//! Twins of the macros and inline functions in src/include/utils/jsonpath.h.

use core::ffi::*;

use crate::*;

/// `#define JSONPATH_LAX (0x80000000)`
///
/// The literal does not fit an int, so in C it is an unsigned int.  Bindgen
/// gives it an i64.
pub const JSONPATH_LAX: c_uint = 0x80000000;

/// `#define JSONPATH_HDRSZ (offsetof(JsonPath, data))`
///
/// offsetof gives a size_t.
pub const JSONPATH_HDRSZ: usize = core::mem::offset_of!(JsonPath, data);

/// ```c
/// static inline JsonPath *
/// DatumGetJsonPathP(Datum d)
/// {
///     return (JsonPath *) PG_DETOAST_DATUM(d);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetJsonPathP(d: Datum) -> *mut JsonPath {
    PG_DETOAST_DATUM(d) as *mut JsonPath
}

/// `#define PG_GETARG_JSONPATH_P(x) DatumGetJsonPathP(PG_GETARG_DATUM(x))`
#[inline(always)]
pub unsafe fn PG_GETARG_JSONPATH_P(fcinfo: FunctionCallInfo, x: usize) -> *mut JsonPath {
    DatumGetJsonPathP(PG_GETARG_DATUM(fcinfo, x))
}

/// ```c
/// static inline JsonPath *
/// DatumGetJsonPathPCopy(Datum d)
/// {
///     return (JsonPath *) PG_DETOAST_DATUM_COPY(d);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetJsonPathPCopy(d: Datum) -> *mut JsonPath {
    PG_DETOAST_DATUM_COPY(d) as *mut JsonPath
}

/// `#define PG_GETARG_JSONPATH_P_COPY(x) DatumGetJsonPathPCopy(PG_GETARG_DATUM(x))`
#[inline(always)]
pub unsafe fn PG_GETARG_JSONPATH_P_COPY(fcinfo: FunctionCallInfo, x: usize) -> *mut JsonPath {
    DatumGetJsonPathPCopy(PG_GETARG_DATUM(fcinfo, x))
}

/// `#define jspIsScalar(type) ((type) >= jpiNull && (type) <= jpiBool)`
///
/// JsonPathItemType is an unsigned enum here, as bindgen declares it; the
/// comparisons are made in that type.
#[inline(always)]
pub fn jspIsScalar(type_: JsonPathItemType) -> bool {
    #[allow(clippy::absurd_extreme_comparisons, unused_comparisons)]
    let ge_null: bool = type_ >= jpiNull;
    ge_null && type_ <= jpiBool
}

/// `#define jspHasNext(jsp) ((jsp)->nextPos > 0)`
#[inline(always)]
pub unsafe fn jspHasNext(jsp: *const JsonPathItem) -> bool {
    (*jsp).nextPos > 0
}
