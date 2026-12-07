//! Twins of the macros and inline functions in
//! src/include/utils/expandedrecord.h.
//!
//! `ER_MAGIC`, the `ER_FLAG_*` bits and `ER_FLAGS_NON_DATA` are plain `int`
//! constants in C (no cast, no suffix), which is what bindgen emits for them,
//! so they have no twins.

use core::ffi::*;

use crate::*;

/// ```c
/// static inline Datum
/// ExpandedRecordGetRODatum(const ExpandedRecordHeader *erh)
/// {
///     return EOHPGetRODatum(&erh->hdr);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExpandedRecordGetRODatum(erh: *const ExpandedRecordHeader) -> Datum {
    EOHPGetRODatum(&raw const (*erh).hdr)
}

/// ```c
/// #define ExpandedRecordIsEmpty(erh) \
///     (((erh)->flags & (ER_FLAG_DVALUES_VALID | ER_FLAG_FVALUE_VALID)) == 0)
/// ```
#[inline(always)]
pub unsafe fn ExpandedRecordIsEmpty(erh: *const ExpandedRecordHeader) -> bool {
    ((*erh).flags & (ER_FLAG_DVALUES_VALID | ER_FLAG_FVALUE_VALID)) == 0
}

/// Get the tupdesc for the expanded record's actual type
///
/// ```c
/// static inline TupleDesc
/// expanded_record_get_tupdesc(ExpandedRecordHeader *erh)
/// {
///     Assert(erh->er_tupdesc != NULL);
///     return erh->er_tupdesc;
/// }
/// ```
#[inline(always)]
pub unsafe fn expanded_record_get_tupdesc(erh: *mut ExpandedRecordHeader) -> TupleDesc {
    Assert!(!(*erh).er_tupdesc.is_null());
    (*erh).er_tupdesc
}

/// Get value of record field
///
/// ```c
/// static inline Datum
/// expanded_record_get_field(ExpandedRecordHeader *erh, int fnumber,
///                           bool *isnull)
/// {
///     if ((erh->flags & ER_FLAG_DVALUES_VALID) &&
///         likely(fnumber > 0 && fnumber <= erh->nfields))
///     {
///         *isnull = erh->dnulls[fnumber - 1];
///         return erh->dvalues[fnumber - 1];
///     }
///     else
///         return expanded_record_fetch_field(erh, fnumber, isnull);
/// }
/// ```
#[inline(always)]
pub unsafe fn expanded_record_get_field(
    erh: *mut ExpandedRecordHeader,
    fnumber: c_int,
    isnull: *mut bool,
) -> Datum {
    if ((*erh).flags & ER_FLAG_DVALUES_VALID) != 0
        && likely(fnumber > 0 && fnumber <= (*erh).nfields)
    {
        *isnull = *(*erh).dnulls.offset((fnumber - 1) as isize);
        *(*erh).dvalues.offset((fnumber - 1) as isize)
    } else {
        expanded_record_fetch_field(erh, fnumber, isnull)
    }
}

/* added by pe1 */

/// ```c
/// #define ExpandedRecordIsDomain(erh) \
///     (((erh)->flags & ER_FLAG_IS_DOMAIN) != 0)
/// ```
///
/// `flags` is an int and ER_FLAG_IS_DOMAIN a plain int constant; the C's
/// `!= 0` gives an int that is 0 or 1, returned as a bool.
#[inline(always)]
pub unsafe fn ExpandedRecordIsDomain(erh: *const ExpandedRecordHeader) -> bool {
    ((*erh).flags & ER_FLAG_IS_DOMAIN as c_int) != 0
}

/* added by pe2 */

/// ```c
/// static inline Datum
/// ExpandedRecordGetDatum(const ExpandedRecordHeader *erh)
/// {
///     return EOHPGetRWDatum(&erh->hdr);
/// }
/// ```
#[inline(always)]
pub unsafe fn ExpandedRecordGetDatum(erh: *const ExpandedRecordHeader) -> Datum {
    EOHPGetRWDatum(&raw const (*erh).hdr)
}

/// ```c
/// /* outside code should never call expanded_record_set_field_internal as such */
/// #define expanded_record_set_field(erh, fnumber, newValue, isnull, expand_external) \
///     expanded_record_set_field_internal(erh, fnumber, newValue, isnull, expand_external, true)
/// ```
#[inline(always)]
pub unsafe fn expanded_record_set_field(
    erh: *mut ExpandedRecordHeader,
    fnumber: c_int,
    newValue: Datum,
    isnull: bool,
    expand_external: bool,
) {
    expanded_record_set_field_internal(erh, fnumber, newValue, isnull, expand_external, true)
}

/* added by pe3 */

/// ```c
/// #define TransferExpandedRecord(erh, cxt) \
///     MemoryContextSetParent((erh)->hdr.eoh_context, cxt)
/// ```
#[inline(always)]
pub unsafe fn TransferExpandedRecord(erh: *mut ExpandedRecordHeader, cxt: MemoryContext) {
    MemoryContextSetParent((*erh).hdr.eoh_context, cxt)
}
