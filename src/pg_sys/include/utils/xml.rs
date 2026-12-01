//! Twins of the inline functions and macros in src/include/utils/xml.h.

use crate::*;

/// ```c
/// static inline xmltype *
/// DatumGetXmlP(Datum X)
/// {
///     return (xmltype *) PG_DETOAST_DATUM(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetXmlP(X: Datum) -> *mut xmltype {
    PG_DETOAST_DATUM(X) as *mut xmltype
}

/// ```c
/// static inline Datum
/// XmlPGetDatum(const xmltype *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
#[inline(always)]
pub fn XmlPGetDatum(X: *const xmltype) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_XML_P(n) DatumGetXmlP(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_XML_P(fcinfo: FunctionCallInfo, n: usize) -> *mut xmltype {
    DatumGetXmlP(PG_GETARG_DATUM(fcinfo, n))
}

/* #define PG_RETURN_XML_P(x) PG_RETURN_POINTER(x): written return PointerGetDatum(x) */
