//! Twins of the macros and inline functions in src/include/tsearch/ts_type.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// pointer to start of a tsvector's WordEntry array
///
/// `#define ARRPTR(tsv) ( (tsv)->entries )`
#[inline(always)]
pub unsafe fn ARRPTR(tsv: *const TSVectorData) -> *mut WordEntry {
    (&raw const (*tsv).entries).cast::<WordEntry>().cast_mut()
}

/// pointer to start of a tsvector's lexeme storage
///
/// `#define STRPTR(tsv) ( (char *) &(tsv)->entries[(tsv)->size] )`
#[inline(always)]
pub unsafe fn STRPTR(tsv: *const TSVectorData) -> *mut c_char {
    ARRPTR(tsv).offset((*tsv).size as isize) as *mut c_char
}

/*
 * fmgr interface functions
 */

/// ```c
/// static inline TSVector
/// DatumGetTSVector(Datum X)
/// {
///     return (TSVector) PG_DETOAST_DATUM(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetTSVector(X: Datum) -> TSVector {
    PG_DETOAST_DATUM(X) as TSVector
}

/// `#define PG_GETARG_TSVECTOR(n) DatumGetTSVector(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TSVECTOR(fcinfo: FunctionCallInfo, n: usize) -> TSVector {
    DatumGetTSVector(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define HDRSIZETQ ( VARHDRSZ + sizeof(int32) )`
///
/// VARHDRSZ is an int32; added to a size_t, the sum is a size_t.
pub const HDRSIZETQ: usize = VARHDRSZ as usize + size_of::<int32>();

/// Returns a pointer to the first QueryItem in a TSQuery
///
/// `#define GETQUERY(x) ((QueryItem*)( (char*)(x)+HDRSIZETQ ))`
#[inline(always)]
pub unsafe fn GETQUERY<T>(x: *const T) -> *mut QueryItem {
    (x as *mut c_char).add(HDRSIZETQ) as *mut QueryItem
}

/// Returns a pointer to the beginning of operands in a TSQuery
///
/// `#define GETOPERAND(x) ( (char*)GETQUERY(x) + ((TSQuery)(x))->size * sizeof(QueryItem) )`
///
/// size is an int32.  The multiplication by a size_t converts it to size_t,
/// and the product is computed in that type, wrapping.
#[inline(always)]
pub unsafe fn GETOPERAND<T>(x: *const T) -> *mut c_char {
    (GETQUERY(x) as *mut c_char)
        .add(((*(x as TSQuery)).size as usize).wrapping_mul(size_of::<QueryItem>()))
}

/*
 * fmgr interface functions
 * Note, TSQuery type marked as plain storage, so it can't be toasted
 * but PG_DETOAST_DATUM_COPY is used for simplicity
 */

/// ```c
/// static inline TSQuery
/// DatumGetTSQuery(Datum X)
/// {
///     return (TSQuery) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetTSQuery(X: Datum) -> TSQuery {
    DatumGetPointer(X) as TSQuery
}

/// ```c
/// static inline TSQuery
/// DatumGetTSQueryCopy(Datum X)
/// {
///     return (TSQuery) PG_DETOAST_DATUM_COPY(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetTSQueryCopy(X: Datum) -> TSQuery {
    PG_DETOAST_DATUM_COPY(X) as TSQuery
}

/// ```c
/// static inline Datum
/// TSQueryGetDatum(const TSQueryData *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn TSQueryGetDatum(X: *const TSQueryData) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_TSQUERY(n) DatumGetTSQuery(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TSQUERY(fcinfo: FunctionCallInfo, n: usize) -> TSQuery {
    DatumGetTSQuery(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_TSQUERY_COPY(n) DatumGetTSQueryCopy(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TSQUERY_COPY(fcinfo: FunctionCallInfo, n: usize) -> TSQuery {
    DatumGetTSQueryCopy(PG_GETARG_DATUM(fcinfo, n))
}
