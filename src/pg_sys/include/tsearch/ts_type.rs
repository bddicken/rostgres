//! Twins of the macros and inline functions in src/include/tsearch/ts_type.h.

use core::ffi::*;
use core::mem::{offset_of, size_of};

use crate::*;

/* Macros for getting/setting the fields of a WordEntryPos */

/// `#define WEP_GETWEIGHT(x) ( (x) >> 14 )`
///
/// The uint16 is promoted to int, so the result is an int.
#[inline(always)]
pub fn WEP_GETWEIGHT(x: WordEntryPos) -> c_int {
    (x as c_int) >> 14
}

/// `#define WEP_GETPOS(x) ( (x) & 0x3fff )`
///
/// The uint16 is promoted to int, so the result is an int.
#[inline(always)]
pub fn WEP_GETPOS(x: WordEntryPos) -> c_int {
    (x as c_int) & 0x3fff
}

/// `#define WEP_SETWEIGHT(x,v) ( (x) = ( (v) << 14 ) | ( (x) & 0x3fff ) )`
///
/// The C macro assigns to the lvalue x; the twin takes its address.  The
/// expression is computed in int (x is promoted; the caller converts v to
/// int, as the usual arithmetic conversions do for the types callers pass)
/// and the assignment converts it back to uint16.
#[inline(always)]
pub unsafe fn WEP_SETWEIGHT(x: *mut WordEntryPos, v: c_int) {
    *x = ((v << 14) | ((*x as c_int) & 0x3fff)) as WordEntryPos;
}

/// `#define WEP_SETPOS(x,v) ( (x) = ( (x) & 0xc000 ) | ( (v) & 0x3fff ) )`
///
/// As WEP_SETWEIGHT: x by address, computed in int, stored as uint16.
#[inline(always)]
pub unsafe fn WEP_SETPOS(x: *mut WordEntryPos, v: c_int) {
    *x = (((*x as c_int) & 0xc000) | (v & 0x3fff)) as WordEntryPos;
}

/// Macro for clamping a position to what will fit in WordEntryPos pos field
///
/// `#define LIMITPOS(x) ( ( (x) >= MAXENTRYPOS ) ? (MAXENTRYPOS-1) : (x) )`
///
/// MAXENTRYPOS is an int; the twin takes x as an int, and the caller writes
/// any conversion the comparison applies.
#[inline(always)]
pub fn LIMITPOS(x: c_int) -> c_int {
    if x >= MAXENTRYPOS { MAXENTRYPOS - 1 } else { x }
}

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

/// Calculate the size of a TSVector given the number of WordEntries and
/// the total space needed for lexeme text and positions.  NOTE: callers
/// must enforce lenstr <= MAXSTRPOS, which ensures that WordEntry.pos
/// fields will not overflow, and also protects against integer overflow here.
/// (Since we prohibit empty lexemes, nentries can't exceed lenstr.)
///
/// `#define DATAHDRSIZE (offsetof(TSVectorData, entries))`
///
/// A size_t, as offsetof is.  In BLOCKLIST: bindgen evaluates it to a bare
/// i32.
pub const DATAHDRSIZE: usize = offset_of!(TSVectorData, entries);

/// `#define CALCDATASIZE(nentries, lenstr) (DATAHDRSIZE + (nentries) * sizeof(WordEntry) + (lenstr) )`
///
/// DATAHDRSIZE and sizeof are size_t, so the whole sum is computed in
/// size_t, wrapping.  The twin takes both arguments as size_t; the caller
/// writes their conversion, which sign-extends an int.
#[inline(always)]
pub fn CALCDATASIZE(nentries: usize, lenstr: usize) -> usize {
    DATAHDRSIZE
        .wrapping_add(nentries.wrapping_mul(size_of::<WordEntry>()))
        .wrapping_add(lenstr)
}

/// pointer to WordEntryPosVector for a WordEntry
///
/// ```c
/// #define _POSVECPTR(tsv,we) ((WordEntryPosVector *) \
///                             (STRPTR(tsv) + SHORTALIGN((we)->pos + (we)->len)))
/// ```
///
/// pos and len are bit-fields of a uint32, narrower than an int, so each is
/// promoted to int and the sum is an int; SHORTALIGN converts it to
/// uintptr_t.
#[inline(always)]
pub unsafe fn _POSVECPTR(
    tsv: *const TSVectorData,
    we: *const WordEntry,
) -> *mut WordEntryPosVector {
    STRPTR(tsv).add(SHORTALIGN(
        ((WordEntry::pos_raw(we) as c_int) + (WordEntry::len_raw(we) as c_int)) as usize,
    )) as *mut WordEntryPosVector
}

/// number of positions stored for a WordEntry
///
/// `#define POSDATALEN(tsv,we) ( (we)->haspos ? _POSVECPTR(tsv,we)->npos : 0 )`
///
/// The uint16 npos and the int 0 are brought to int, the type of the
/// result.
#[inline(always)]
pub unsafe fn POSDATALEN(tsv: *const TSVectorData, we: *const WordEntry) -> c_int {
    if WordEntry::haspos_raw(we) != 0 {
        (*_POSVECPTR(tsv, we)).npos as c_int
    } else {
        0
    }
}

/// pointer to start of positions stored for a WordEntry
///
/// `#define POSDATAPTR(tsv,we) (_POSVECPTR(tsv,we)->pos)`
///
/// The flexible array member decays to a pointer to its first element.
#[inline(always)]
pub unsafe fn POSDATAPTR(tsv: *const TSVectorData, we: *const WordEntry) -> *mut WordEntryPos {
    (&raw mut (*_POSVECPTR(tsv, we)).pos).cast::<WordEntryPos>()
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

/// ```c
/// static inline TSVector
/// DatumGetTSVectorCopy(Datum X)
/// {
///     return (TSVector) PG_DETOAST_DATUM_COPY(X);
/// }
/// ```
#[inline(always)]
pub unsafe fn DatumGetTSVectorCopy(X: Datum) -> TSVector {
    PG_DETOAST_DATUM_COPY(X) as TSVector
}

/// ```c
/// static inline Datum
/// TSVectorGetDatum(const TSVectorData *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
///
/// `#define PG_RETURN_TSVECTOR(x) return TSVectorGetDatum(x)` is written
/// `return TSVectorGetDatum(x)`.
#[inline(always)]
pub fn TSVectorGetDatum(X: *const TSVectorData) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_TSVECTOR(n) DatumGetTSVector(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TSVECTOR(fcinfo: FunctionCallInfo, n: usize) -> TSVector {
    DatumGetTSVector(PG_GETARG_DATUM(fcinfo, n))
}

/// `#define PG_GETARG_TSVECTOR_COPY(n) DatumGetTSVectorCopy(PG_GETARG_DATUM(n))`
#[inline(always)]
pub unsafe fn PG_GETARG_TSVECTOR_COPY(fcinfo: FunctionCallInfo, n: usize) -> TSVector {
    DatumGetTSVectorCopy(PG_GETARG_DATUM(fcinfo, n))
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

/// `#define COMPUTESIZE(size, lenofoperand) ( HDRSIZETQ + (size) * sizeof(QueryItem) + (lenofoperand) )`
///
/// HDRSIZETQ is a size_t, so the whole sum is computed in size_t: size and
/// lenofoperand are converted to it, with sign extension, and it wraps.  The
/// twin takes both as the int32 they are at every call site so far.
#[inline(always)]
pub fn COMPUTESIZE(size: int32, lenofoperand: int32) -> usize {
    HDRSIZETQ
        .wrapping_add((size as usize).wrapping_mul(size_of::<QueryItem>()))
        .wrapping_add(lenofoperand as usize)
}

/// ```c
/// #define TSQUERY_TOO_BIG(size, lenofoperand) \
///     ((size_t) (lenofoperand) > MaxAllocSize - HDRSIZETQ || \
///      (size) > (MaxAllocSize - HDRSIZETQ - (lenofoperand)) / sizeof(QueryItem))
/// ```
///
/// MaxAllocSize and HDRSIZETQ are size_t, so both comparisons and the
/// subtraction are done in size_t: each argument is converted to size_t
/// wherever it appears.  The twin takes both as size_t; the caller writes
/// the conversion.  The subtraction cannot wrap, as the first test has
/// already failed when it is evaluated.
#[inline(always)]
pub fn TSQUERY_TOO_BIG(size: usize, lenofoperand: usize) -> bool {
    lenofoperand > MaxAllocSize - HDRSIZETQ
        || size > (MaxAllocSize - HDRSIZETQ - lenofoperand) / size_of::<QueryItem>()
}

/// get operation priority by its code
///
/// `#define OP_PRIORITY(x) ( tsearch_op_priority[(x) - 1] )`
///
/// The argument is an int8 operator code at every call site, promoted to
/// int; the twin takes the int, and the caller writes the promotion.  The
/// element is read through a pointer, as the C subscript does, without a
/// bounds check.
#[inline(always)]
pub unsafe fn OP_PRIORITY(x: c_int) -> c_int {
    *(&raw const tsearch_op_priority)
        .cast::<c_int>()
        .offset((x - 1) as isize)
}

/// get QueryOperator priority
///
/// `#define QO_PRIORITY(x) OP_PRIORITY(((QueryOperator *) (x))->oper)`
#[inline(always)]
pub unsafe fn QO_PRIORITY<T>(x: *const T) -> c_int {
    OP_PRIORITY((*(x as *const QueryOperator)).oper as c_int)
}
