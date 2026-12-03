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

/// ```c
/// #define SET_LOCKTAG_RELATION_EXTEND(locktag,dboid,reloid) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (reloid), \
///      (locktag).locktag_field3 = 0, \
///      (locktag).locktag_field4 = 0, \
///      (locktag).locktag_type = LOCKTAG_RELATION_EXTEND, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_RELATION_EXTEND (an enumerator) and DEFAULT_LOCKMETHOD (an int)
/// are truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_RELATION_EXTEND(locktag: *mut LOCKTAG, dboid: uint32, reloid: uint32) {
    (*locktag).locktag_field1 = dboid;
    (*locktag).locktag_field2 = reloid;
    (*locktag).locktag_field3 = 0;
    (*locktag).locktag_field4 = 0;
    (*locktag).locktag_type = LOCKTAG_RELATION_EXTEND as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}

/// ID info for frozen IDs is DB OID
///
/// ```c
/// #define SET_LOCKTAG_DATABASE_FROZEN_IDS(locktag,dboid) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = 0, \
///      (locktag).locktag_field3 = 0, \
///      (locktag).locktag_field4 = 0, \
///      (locktag).locktag_type = LOCKTAG_DATABASE_FROZEN_IDS, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_DATABASE_FROZEN_IDS (an enumerator) and DEFAULT_LOCKMETHOD (an
/// int) are truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_DATABASE_FROZEN_IDS(locktag: *mut LOCKTAG, dboid: uint32) {
    (*locktag).locktag_field1 = dboid;
    (*locktag).locktag_field2 = 0;
    (*locktag).locktag_field3 = 0;
    (*locktag).locktag_field4 = 0;
    (*locktag).locktag_type = LOCKTAG_DATABASE_FROZEN_IDS as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}

/// ID info for a page is RELATION info + BlockNumber
///
/// ```c
/// #define SET_LOCKTAG_PAGE(locktag,dboid,reloid,blocknum) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (reloid), \
///      (locktag).locktag_field3 = (blocknum), \
///      (locktag).locktag_field4 = 0, \
///      (locktag).locktag_type = LOCKTAG_PAGE, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_PAGE (an enumerator) and DEFAULT_LOCKMETHOD (an int) are
/// truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_PAGE(
    locktag: *mut LOCKTAG,
    dboid: uint32,
    reloid: uint32,
    blocknum: uint32,
) {
    (*locktag).locktag_field1 = dboid;
    (*locktag).locktag_field2 = reloid;
    (*locktag).locktag_field3 = blocknum;
    (*locktag).locktag_field4 = 0;
    (*locktag).locktag_type = LOCKTAG_PAGE as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}

/// ID info for a transaction is its TransactionId
///
/// ```c
/// #define SET_LOCKTAG_TRANSACTION(locktag,xid) \
///     ((locktag).locktag_field1 = (xid), \
///      (locktag).locktag_field2 = 0, \
///      (locktag).locktag_field3 = 0, \
///      (locktag).locktag_field4 = 0, \
///      (locktag).locktag_type = LOCKTAG_TRANSACTION, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_TRANSACTION (an enumerator) and DEFAULT_LOCKMETHOD (an int) are
/// truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_TRANSACTION(locktag: *mut LOCKTAG, xid: uint32) {
    (*locktag).locktag_field1 = xid;
    (*locktag).locktag_field2 = 0;
    (*locktag).locktag_field3 = 0;
    (*locktag).locktag_field4 = 0;
    (*locktag).locktag_type = LOCKTAG_TRANSACTION as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}

/// ID info for a speculative insert is TRANSACTION info +
/// its speculative insert counter.
///
/// ```c
/// #define SET_LOCKTAG_SPECULATIVE_INSERTION(locktag,xid,token) \
///     ((locktag).locktag_field1 = (xid), \
///      (locktag).locktag_field2 = (token),     \
///      (locktag).locktag_field3 = 0, \
///      (locktag).locktag_field4 = 0, \
///      (locktag).locktag_type = LOCKTAG_SPECULATIVE_TOKEN, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_SPECULATIVE_TOKEN (an enumerator) and DEFAULT_LOCKMETHOD (an
/// int) are truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_SPECULATIVE_INSERTION(locktag: *mut LOCKTAG, xid: uint32, token: uint32) {
    (*locktag).locktag_field1 = xid;
    (*locktag).locktag_field2 = token;
    (*locktag).locktag_field3 = 0;
    (*locktag).locktag_field4 = 0;
    (*locktag).locktag_type = LOCKTAG_SPECULATIVE_TOKEN as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}

/// ID info for a remote transaction on a logical replication subscriber is:
/// DB OID + SUBSCRIPTION OID + TRANSACTION ID + OBJID
///
/// ```c
/// #define SET_LOCKTAG_APPLY_TRANSACTION(locktag,dboid,suboid,xid,objid) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (suboid), \
///      (locktag).locktag_field3 = (xid), \
///      (locktag).locktag_field4 = (objid), \
///      (locktag).locktag_type = LOCKTAG_APPLY_TRANSACTION, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// LOCKTAG_APPLY_TRANSACTION (an enumerator) and DEFAULT_LOCKMETHOD (an int)
/// are truncated to the uint8 fields by the assignments; both fit.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_APPLY_TRANSACTION(
    locktag: *mut LOCKTAG,
    dboid: uint32,
    suboid: uint32,
    xid: uint32,
    objid: uint16,
) {
    (*locktag).locktag_field1 = dboid;
    (*locktag).locktag_field2 = suboid;
    (*locktag).locktag_field3 = xid;
    (*locktag).locktag_field4 = objid;
    (*locktag).locktag_type = LOCKTAG_APPLY_TRANSACTION as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}

/// ID info for a virtual transaction is its VirtualTransactionId
///
/// ```c
/// #define SET_LOCKTAG_VIRTUALTRANSACTION(locktag,vxid) \
///     ((locktag).locktag_field1 = (vxid).procNumber, \
///      (locktag).locktag_field2 = (vxid).localTransactionId, \
///      (locktag).locktag_field3 = 0, \
///      (locktag).locktag_field4 = 0, \
///      (locktag).locktag_type = LOCKTAG_VIRTUALTRANSACTION, \
///      (locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD)
/// ```
///
/// The C macro takes the VirtualTransactionId itself; so does the twin, by
/// value.  The int procNumber is converted to the uint32 field, as the
/// assignment converts it.
#[inline(always)]
pub unsafe fn SET_LOCKTAG_VIRTUALTRANSACTION(locktag: *mut LOCKTAG, vxid: VirtualTransactionId) {
    (*locktag).locktag_field1 = vxid.procNumber as uint32;
    (*locktag).locktag_field2 = vxid.localTransactionId;
    (*locktag).locktag_field3 = 0;
    (*locktag).locktag_field4 = 0;
    (*locktag).locktag_type = LOCKTAG_VIRTUALTRANSACTION as uint8;
    (*locktag).locktag_lockmethodid = DEFAULT_LOCKMETHOD as uint8;
}
