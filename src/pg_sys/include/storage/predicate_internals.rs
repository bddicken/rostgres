//! Twins of the macros in src/include/storage/predicate_internals.h.
//!
//! The GET_PREDICATELOCKTARGETTAG_* macros take a PREDICATELOCKTARGETTAG
//! value (callers write `*predTag`); the twins take it by value too.

use core::ffi::*;

use crate::*;

/// ```c
/// #define GET_PREDICATELOCKTARGETTAG_DB(locktag) \
///     ((Oid) (locktag).locktag_field1)
/// ```
#[inline(always)]
pub fn GET_PREDICATELOCKTARGETTAG_DB(locktag: PREDICATELOCKTARGETTAG) -> Oid {
    locktag.locktag_field1 as Oid
}

/// ```c
/// #define GET_PREDICATELOCKTARGETTAG_RELATION(locktag) \
///     ((Oid) (locktag).locktag_field2)
/// ```
#[inline(always)]
pub fn GET_PREDICATELOCKTARGETTAG_RELATION(locktag: PREDICATELOCKTARGETTAG) -> Oid {
    locktag.locktag_field2 as Oid
}

/// ```c
/// #define GET_PREDICATELOCKTARGETTAG_PAGE(locktag) \
///     ((BlockNumber) (locktag).locktag_field3)
/// ```
#[inline(always)]
pub fn GET_PREDICATELOCKTARGETTAG_PAGE(locktag: PREDICATELOCKTARGETTAG) -> BlockNumber {
    locktag.locktag_field3 as BlockNumber
}

/// ```c
/// #define GET_PREDICATELOCKTARGETTAG_OFFSET(locktag) \
///     ((OffsetNumber) (locktag).locktag_field4)
/// ```
///
/// The uint32 field is truncated to uint16.
#[inline(always)]
pub fn GET_PREDICATELOCKTARGETTAG_OFFSET(locktag: PREDICATELOCKTARGETTAG) -> OffsetNumber {
    locktag.locktag_field4 as OffsetNumber
}

/// ```c
/// #define GET_PREDICATELOCKTARGETTAG_TYPE(locktag)                          \
///     (((locktag).locktag_field4 != InvalidOffsetNumber) ? PREDLOCKTAG_TUPLE : \
///      (((locktag).locktag_field3 != InvalidBlockNumber) ? PREDLOCKTAG_PAGE :   \
///       PREDLOCKTAG_RELATION))
/// ```
///
/// The enumerators have type int in C, and so does the expression.  The
/// uint16 InvalidOffsetNumber is promoted to int and then converted to
/// uint32 for the comparison with the uint32 field.
#[inline(always)]
pub fn GET_PREDICATELOCKTARGETTAG_TYPE(locktag: PREDICATELOCKTARGETTAG) -> c_int {
    if locktag.locktag_field4 != InvalidOffsetNumber as uint32 {
        PREDLOCKTAG_TUPLE as c_int
    } else if locktag.locktag_field3 != InvalidBlockNumber {
        PREDLOCKTAG_PAGE as c_int
    } else {
        PREDLOCKTAG_RELATION as c_int
    }
}
