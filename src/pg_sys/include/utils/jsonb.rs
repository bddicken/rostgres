//! Twins of the macros and inline functions in src/include/utils/jsonb.h.

use crate::*;

/* convenience macros for accessing the root container in a Jsonb datum */

/// `#define JB_ROOT_COUNT(jbp_) (*(uint32 *) VARDATA(jbp_) & JB_CMASK)`
///
/// JB_CMASK is an int; the `&` is computed in uint32.
#[inline(always)]
pub unsafe fn JB_ROOT_COUNT<T>(jbp_: *const T) -> uint32 {
    *(VARDATA(jbp_) as *mut uint32) & JB_CMASK as uint32
}

/// `#define JB_ROOT_IS_OBJECT(jbp_) ((*(uint32 *) VARDATA(jbp_) & JB_FOBJECT) != 0)`
#[inline(always)]
pub unsafe fn JB_ROOT_IS_OBJECT<T>(jbp_: *const T) -> bool {
    (*(VARDATA(jbp_) as *mut uint32) & JB_FOBJECT as uint32) != 0
}

/* Convenience macros */

/// ```c
/// static inline Jsonb *
/// DatumGetJsonbP(Datum d)
/// {
///     return (Jsonb *) PG_DETOAST_DATUM(d);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetJsonbP(d: Datum) -> *mut Jsonb {
    PG_DETOAST_DATUM(d) as *mut Jsonb
}

/// `#define PG_GETARG_JSONB_P(x) DatumGetJsonbP(PG_GETARG_DATUM(x))`
#[inline(always)]
pub unsafe fn PG_GETARG_JSONB_P(fcinfo: FunctionCallInfo, x: usize) -> *mut Jsonb {
    DatumGetJsonbP(PG_GETARG_DATUM(fcinfo, x))
}
