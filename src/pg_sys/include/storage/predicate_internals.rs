//! Twins of the macros in src/include/storage/predicate_internals.h.
//!
//! The GET_PREDICATELOCKTARGETTAG_* macros take a PREDICATELOCKTARGETTAG
//! value (callers write `*predTag`); the twins take it by value too.  The
//! SET_PREDICATELOCKTARGETTAG_* macros assign to the tag they are given; the
//! twins take its address.

use core::ffi::*;

use crate::*;

/// `#define InvalidSerCommitSeqNo ((SerCommitSeqNo) PG_UINT64_MAX)`
pub const InvalidSerCommitSeqNo: SerCommitSeqNo = PG_UINT64_MAX as SerCommitSeqNo;

/// `#define RecoverySerCommitSeqNo ((SerCommitSeqNo) 1)`
pub const RecoverySerCommitSeqNo: SerCommitSeqNo = 1;

/// `#define FirstNormalSerCommitSeqNo ((SerCommitSeqNo) 2)`
pub const FirstNormalSerCommitSeqNo: SerCommitSeqNo = 2;

/// ```c
/// #define PredXactListDataSize \
///         ((Size)MAXALIGN(sizeof(PredXactListData)))
/// ```
pub const PredXactListDataSize: Size = MAXALIGN(core::mem::size_of::<PredXactListData>()) as Size;

/// ```c
/// #define RWConflictDataSize \
///         ((Size)MAXALIGN(sizeof(RWConflictData)))
/// ```
pub const RWConflictDataSize: Size = MAXALIGN(core::mem::size_of::<RWConflictData>()) as Size;

/// ```c
/// #define RWConflictPoolHeaderDataSize \
///         ((Size)MAXALIGN(sizeof(RWConflictPoolHeaderData)))
/// ```
pub const RWConflictPoolHeaderDataSize: Size =
    MAXALIGN(core::mem::size_of::<RWConflictPoolHeaderData>()) as Size;

/// ```c
/// #define SET_PREDICATELOCKTARGETTAG_RELATION(locktag,dboid,reloid) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (reloid), \
///      (locktag).locktag_field3 = InvalidBlockNumber, \
///      (locktag).locktag_field4 = InvalidOffsetNumber)
/// ```
///
/// The uint16 InvalidOffsetNumber is converted to the uint32 field.
#[inline(always)]
pub unsafe fn SET_PREDICATELOCKTARGETTAG_RELATION(
    locktag: *mut PREDICATELOCKTARGETTAG,
    dboid: Oid,
    reloid: Oid,
) {
    (*locktag).locktag_field1 = dboid as uint32;
    (*locktag).locktag_field2 = reloid as uint32;
    (*locktag).locktag_field3 = InvalidBlockNumber as uint32;
    (*locktag).locktag_field4 = InvalidOffsetNumber as uint32;
}

/// ```c
/// #define SET_PREDICATELOCKTARGETTAG_PAGE(locktag,dboid,reloid,blocknum) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (reloid), \
///      (locktag).locktag_field3 = (blocknum), \
///      (locktag).locktag_field4 = InvalidOffsetNumber)
/// ```
#[inline(always)]
pub unsafe fn SET_PREDICATELOCKTARGETTAG_PAGE(
    locktag: *mut PREDICATELOCKTARGETTAG,
    dboid: Oid,
    reloid: Oid,
    blocknum: BlockNumber,
) {
    (*locktag).locktag_field1 = dboid as uint32;
    (*locktag).locktag_field2 = reloid as uint32;
    (*locktag).locktag_field3 = blocknum as uint32;
    (*locktag).locktag_field4 = InvalidOffsetNumber as uint32;
}

/// ```c
/// #define SET_PREDICATELOCKTARGETTAG_TUPLE(locktag,dboid,reloid,blocknum,offnum) \
///     ((locktag).locktag_field1 = (dboid), \
///      (locktag).locktag_field2 = (reloid), \
///      (locktag).locktag_field3 = (blocknum), \
///      (locktag).locktag_field4 = (offnum))
/// ```
///
/// The uint16 offnum is converted to the uint32 field.
#[inline(always)]
pub unsafe fn SET_PREDICATELOCKTARGETTAG_TUPLE(
    locktag: *mut PREDICATELOCKTARGETTAG,
    dboid: Oid,
    reloid: Oid,
    blocknum: BlockNumber,
    offnum: OffsetNumber,
) {
    (*locktag).locktag_field1 = dboid as uint32;
    (*locktag).locktag_field2 = reloid as uint32;
    (*locktag).locktag_field3 = blocknum as uint32;
    (*locktag).locktag_field4 = offnum as uint32;
}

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

/// Define a macro to use for an "empty" SERIALIZABLEXACT reference.
///
/// `#define InvalidSerializableXact ((SERIALIZABLEXACT *) NULL)`
pub const InvalidSerializableXact: *mut SERIALIZABLEXACT = core::ptr::null_mut();
