//! Twins of the macros in src/include/storage/locktag.h.
//!
//! The SET_LOCKTAG_* macros assign to the fields of a LOCKTAG lvalue; their
//! twins take its address.  Each argument is converted to the type of the
//! field it is assigned to, as the C assignment converts it; the caller
//! writes that conversion.

use crate::*;

/// ```c
/// #define SET_LOCKTAG_ADVISORY(locktag,id1,id2,id3,id4) \
///     ((locktag).locktag_field1 = (id1), \
///      (locktag).locktag_field2 = (id2), \
///      (locktag).locktag_field3 = (id3), \
///      (locktag).locktag_field4 = (id4), \
///      (locktag).locktag_type = LOCKTAG_ADVISORY, \
///      (locktag).locktag_lockmethodid = USER_LOCKMETHOD)
/// ```
///
/// LOCKTAG_ADVISORY (an enumerator) and USER_LOCKMETHOD (an int) are
/// truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_ADVISORY(
    locktag: *mut LOCKTAG,
    id1: uint32,
    id2: uint32,
    id3: uint32,
    id4: uint16,
) {
    (*locktag).locktag_field1 = id1;
    (*locktag).locktag_field2 = id2;
    (*locktag).locktag_field3 = id3;
    (*locktag).locktag_field4 = id4;
    (*locktag).locktag_type = LOCKTAG_ADVISORY as uint8;
    (*locktag).locktag_lockmethodid = USER_LOCKMETHOD as uint8;
}

/// ```c
/// #define SET_LOCKTAG_TUPLE(locktag,dboid,reloid,blocknum,offnum) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (reloid), \
///      (locktag).locktag_field3 = (blocknum), \
///      (locktag).locktag_field4 = (offnum), \
///      (locktag).locktag_type = LOCKTAG_TUPLE, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_TUPLE (an enumerator) and DEFAULT_LOCKMETHOD (an int) are
/// truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_TUPLE(
    locktag: *mut LOCKTAG,
    dboid: uint32,
    reloid: uint32,
    blocknum: uint32,
    offnum: uint16,
) {
    (*locktag).locktag_field1 = dboid;
    (*locktag).locktag_field2 = reloid;
    (*locktag).locktag_field3 = blocknum;
    (*locktag).locktag_field4 = offnum;
    (*locktag).locktag_type = LOCKTAG_TUPLE as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}

/// ```c
/// #define SET_LOCKTAG_OBJECT(locktag,dboid,classoid,objoid,objsubid) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (classoid), \
///      (locktag).locktag_field3 = (objoid), \
///      (locktag).locktag_field4 = (objsubid), \
///      (locktag).locktag_type = LOCKTAG_OBJECT, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_OBJECT (an enumerator) and DEFAULT_LOCKMETHOD (an int) are
/// truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_OBJECT(
    locktag: *mut LOCKTAG,
    dboid: uint32,
    classoid: uint32,
    objoid: uint32,
    objsubid: uint16,
) {
    (*locktag).locktag_field1 = dboid;
    (*locktag).locktag_field2 = classoid;
    (*locktag).locktag_field3 = objoid;
    (*locktag).locktag_field4 = objsubid;
    (*locktag).locktag_type = LOCKTAG_OBJECT as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}

/// #define SET_LOCKTAG_RELATION(locktag,dboid,reloid) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (reloid), \
///      (locktag).locktag_field3 = 0, \
///      (locktag).locktag_field4 = 0, \
///      (locktag).locktag_type = LOCKTAG_RELATION, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_RELATION (an enumerator) and DEFAULT_LOCKMETHOD (an int) are
/// truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_RELATION(locktag: *mut LOCKTAG, dboid: uint32, reloid: uint32) {
    (*locktag).locktag_field1 = dboid;
    (*locktag).locktag_field2 = reloid;
    (*locktag).locktag_field3 = 0;
    (*locktag).locktag_field4 = 0;
    (*locktag).locktag_type = LOCKTAG_RELATION as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}
