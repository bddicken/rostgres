//! Twins of the macros and inline functions in
//! src/include/utils/expandeddatum.h.
//!
//! `#define EOH_HEADER_MAGIC (-1)` is a plain `int` in C, which is what
//! bindgen emits for it.

use core::ffi::*;

use crate::*;

/// ```c
/// #define VARATT_IS_EXPANDED_HEADER(PTR) \
///     (((varattrib_4b *) (PTR))->va_4byte.va_header == (uint32) EOH_HEADER_MAGIC)
/// ```
#[inline(always)]
pub unsafe fn VARATT_IS_EXPANDED_HEADER<T>(PTR: *const T) -> bool {
    (*PTR.cast::<varattrib_4b__bindgen_ty_1>()).va_header == EOH_HEADER_MAGIC as uint32
}

/*
 * Generic support functions for expanded objects.
 * (More of these might be worth inlining later.)
 */

#[inline(always)]
pub unsafe fn EOHPGetRWDatum(eohptr: *const ExpandedObjectHeader) -> Datum {
    PointerGetDatum((&raw const (*eohptr).eoh_rw_ptr).cast::<c_char>())
}

#[inline(always)]
pub unsafe fn EOHPGetRODatum(eohptr: *const ExpandedObjectHeader) -> Datum {
    PointerGetDatum((&raw const (*eohptr).eoh_ro_ptr).cast::<c_char>())
}

/// Does the Datum represent a writable expanded object?
///
/// ```c
/// #define DatumIsReadWriteExpandedObject(d, isnull, typlen) \
///     (((isnull) || (typlen) != -1) ? false : \
///      VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(d)))
/// ```
///
/// As for MakeExpandedObjectReadOnly below, typlen is an int16 at every call
/// site so far; it is promoted to int for the comparison with -1.
#[inline(always)]
pub unsafe fn DatumIsReadWriteExpandedObject(d: Datum, isnull: bool, typlen: int16) -> bool {
    if isnull || typlen as c_int != -1 {
        false
    } else {
        VARATT_IS_EXTERNAL_EXPANDED_RW(DatumGetPointer(d))
    }
}

/// ```c
/// #define MakeExpandedObjectReadOnly(d, isnull, typlen) \
///     (((isnull) || (typlen) != -1) ? (d) : \
///      MakeExpandedObjectReadOnlyInternal(d))
/// ```
///
/// typlen is an int16 at every call site so far; it is promoted to int for
/// the comparison with -1.
#[inline(always)]
pub unsafe fn MakeExpandedObjectReadOnly(d: Datum, isnull: bool, typlen: int16) -> Datum {
    if isnull || typlen as c_int != -1 {
        d
    } else {
        MakeExpandedObjectReadOnlyInternal(d)
    }
}
