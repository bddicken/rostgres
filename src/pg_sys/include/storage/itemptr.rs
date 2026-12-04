//! Twins of the inline functions and macros in src/include/storage/itemptr.h.
//!
//! ItemPointerData is packed and 2-aligned in C (pg_attribute_packed() and
//! pg_attribute_aligned(2)), six bytes long; the bindings declare it
//! `#[repr(C, packed(2))]`, which gives the same layout and alignment.  Its
//! fields are read and written through the place `(*pointer).field`, never
//! through a reference, so nothing assumes more alignment than the C does.

use core::ffi::*;

use crate::*;

/// `#define MovedPartitionsBlockNumber    InvalidBlockNumber`
///
/// A BlockNumber, as InvalidBlockNumber is; bindgen gives an i64 (in
/// BLOCKLIST).
/// (MovedPartitionsOffsetNumber is a plain int, which bindgen gives.)
pub const MovedPartitionsBlockNumber: BlockNumber = InvalidBlockNumber;

/// ItemPointerGetBlockNumberNoCheck
///      Returns the block number of a disk item pointer.
///
/// ```c
/// static inline BlockNumber
/// ItemPointerGetBlockNumberNoCheck(const ItemPointerData *pointer)
/// {
///     return BlockIdGetBlockNumber(&pointer->ip_blkid);
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerGetBlockNumberNoCheck(pointer: *const ItemPointerData) -> BlockNumber {
    BlockIdGetBlockNumber(&raw const (*pointer).ip_blkid)
}

/// ItemPointerGetOffsetNumberNoCheck
///      Returns the offset number of a disk item pointer.
///
/// ```c
/// static inline OffsetNumber
/// ItemPointerGetOffsetNumberNoCheck(const ItemPointerData *pointer)
/// {
///     return pointer->ip_posid;
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerGetOffsetNumberNoCheck(pointer: *const ItemPointerData) -> OffsetNumber {
    (*pointer).ip_posid
}

/// ItemPointerSet
///      Sets a disk item pointer to the specified block and offset.
///
/// ```c
/// static inline void
/// ItemPointerSet(ItemPointerData *pointer, BlockNumber blockNumber, OffsetNumber offNum)
/// {
///     Assert(pointer);
///     BlockIdSet(&pointer->ip_blkid, blockNumber);
///     pointer->ip_posid = offNum;
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerSet(
    pointer: *mut ItemPointerData,
    blockNumber: BlockNumber,
    offNum: OffsetNumber,
) {
    Assert!(!pointer.is_null());
    BlockIdSet(&raw mut (*pointer).ip_blkid, blockNumber);
    (*pointer).ip_posid = offNum;
}

/// ItemPointerSetBlockNumber
///      Sets a disk item pointer to the specified block.
///
/// ```c
/// static inline void
/// ItemPointerSetBlockNumber(ItemPointerData *pointer, BlockNumber blockNumber)
/// {
///     Assert(pointer);
///     BlockIdSet(&pointer->ip_blkid, blockNumber);
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerSetBlockNumber(pointer: *mut ItemPointerData, blockNumber: BlockNumber) {
    Assert!(!pointer.is_null());
    BlockIdSet(&raw mut (*pointer).ip_blkid, blockNumber);
}

/// ItemPointerSetOffsetNumber
///      Sets a disk item pointer to the specified offset.
///
/// ```c
/// static inline void
/// ItemPointerSetOffsetNumber(ItemPointerData *pointer, OffsetNumber offsetNumber)
/// {
///     Assert(pointer);
///     pointer->ip_posid = offsetNumber;
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerSetOffsetNumber(
    pointer: *mut ItemPointerData,
    offsetNumber: OffsetNumber,
) {
    Assert!(!pointer.is_null());
    (*pointer).ip_posid = offsetNumber;
}

/// ItemPointerCopy
///      Copies the contents of one disk item pointer to another.
///
/// Should there ever be padding in an ItemPointer this would need to be
/// handled differently as it's used as hash key.
///
/// ```c
/// static inline void
/// ItemPointerCopy(const ItemPointerData *fromPointer, ItemPointerData *toPointer)
/// {
///     Assert(toPointer);
///     Assert(fromPointer);
///     *toPointer = *fromPointer;
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerCopy(
    fromPointer: *const ItemPointerData,
    toPointer: *mut ItemPointerData,
) {
    Assert!(!toPointer.is_null());
    Assert!(!fromPointer.is_null());
    *toPointer = *fromPointer;
}

/*
 * Datum conversion functions
 */

/// ```c
/// static inline ItemPointer
/// DatumGetItemPointer(Datum X)
/// {
///     return (ItemPointer) DatumGetPointer(X);
/// }
/// ```
#[inline(always)]
pub fn DatumGetItemPointer(X: Datum) -> ItemPointer {
    DatumGetPointer(X) as ItemPointer
}

/// ```c
/// static inline Datum
/// ItemPointerGetDatum(const ItemPointerData *X)
/// {
///     return PointerGetDatum(X);
/// }
/// ```
#[inline(always)]
pub fn ItemPointerGetDatum(X: *const ItemPointerData) -> Datum {
    PointerGetDatum(X)
}

/// `#define PG_GETARG_ITEMPOINTER(n) DatumGetItemPointer(PG_GETARG_DATUM(n))`
///
/// `PG_RETURN_ITEMPOINTER(x)` is written `return ItemPointerGetDatum(x)`.
#[inline(always)]
pub unsafe fn PG_GETARG_ITEMPOINTER(fcinfo: FunctionCallInfo, n: usize) -> ItemPointer {
    DatumGetItemPointer(PG_GETARG_DATUM(fcinfo, n))
}

/// ItemPointerSetInvalid
///     Sets a disk item pointer to be invalid.
///
/// ```c
/// static inline void
/// ItemPointerSetInvalid(ItemPointerData *pointer)
/// {
///     Assert(pointer);
///     BlockIdSet(&pointer->ip_blkid, InvalidBlockNumber);
///     pointer->ip_posid = InvalidOffsetNumber;
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerSetInvalid(pointer: *mut ItemPointerData) {
    Assert!(!pointer.is_null());
    BlockIdSet(&raw mut (*pointer).ip_blkid, InvalidBlockNumber);
    (*pointer).ip_posid = InvalidOffsetNumber;
}

/// ItemPointerIndicatesMovedPartitions
///      True iff the block number indicates the tuple has moved to another
///      partition.
///
/// ```c
/// static inline bool
/// ItemPointerIndicatesMovedPartitions(const ItemPointerData *pointer)
/// {
///     return
///         ItemPointerGetOffsetNumber(pointer) == MovedPartitionsOffsetNumber &&
///         ItemPointerGetBlockNumberNoCheck(pointer) == MovedPartitionsBlockNumber;
/// }
/// ```
///
/// The OffsetNumber (uint16) is promoted to int for the comparison with the
/// int MovedPartitionsOffsetNumber.
#[inline(always)]
pub unsafe fn ItemPointerIndicatesMovedPartitions(pointer: *const ItemPointerData) -> bool {
    ItemPointerGetOffsetNumber(pointer) as c_int == MovedPartitionsOffsetNumber
        && ItemPointerGetBlockNumberNoCheck(pointer) == MovedPartitionsBlockNumber
}

/// ItemPointerIsValid
///      True iff the disk item pointer is not NULL.
///
/// ```c
/// static inline bool
/// ItemPointerIsValid(const ItemPointerData *pointer)
/// {
///     return pointer && pointer->ip_posid != 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerIsValid(pointer: *const ItemPointerData) -> bool {
    !pointer.is_null() && (*pointer).ip_posid != 0
}

/// ItemPointerGetBlockNumber
///      As above, but verifies that the item pointer looks valid.
///
/// ```c
/// static inline BlockNumber
/// ItemPointerGetBlockNumber(const ItemPointerData *pointer)
/// {
///     Assert(ItemPointerIsValid(pointer));
///     return ItemPointerGetBlockNumberNoCheck(pointer);
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerGetBlockNumber(pointer: *const ItemPointerData) -> BlockNumber {
    Assert!(ItemPointerIsValid(pointer));
    ItemPointerGetBlockNumberNoCheck(pointer)
}

/// ItemPointerGetOffsetNumber
///      As above, but verifies that the item pointer looks valid.
///
/// ```c
/// static inline OffsetNumber
/// ItemPointerGetOffsetNumber(const ItemPointerData *pointer)
/// {
///     Assert(ItemPointerIsValid(pointer));
///     return ItemPointerGetOffsetNumberNoCheck(pointer);
/// }
/// ```
#[inline(always)]
pub unsafe fn ItemPointerGetOffsetNumber(pointer: *const ItemPointerData) -> OffsetNumber {
    Assert!(ItemPointerIsValid(pointer));
    ItemPointerGetOffsetNumberNoCheck(pointer)
}

/// ItemPointerSetMovedPartitions
///      Indicate that the item referenced by the itempointer has moved into a
///      different partition.
///
/// ```c
/// static inline void
/// ItemPointerSetMovedPartitions(ItemPointerData *pointer)
/// {
///     ItemPointerSet(pointer, MovedPartitionsBlockNumber, MovedPartitionsOffsetNumber);
/// }
/// ```
///
/// MovedPartitionsOffsetNumber (an int, 0xfffd) is converted to
/// OffsetNumber by the call.
#[inline(always)]
pub unsafe fn ItemPointerSetMovedPartitions(pointer: *mut ItemPointerData) {
    ItemPointerSet(
        pointer,
        MovedPartitionsBlockNumber,
        MovedPartitionsOffsetNumber as OffsetNumber,
    );
}
