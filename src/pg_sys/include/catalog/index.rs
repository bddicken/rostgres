//! Twins of the static inline functions in src/include/catalog/index.h.

use crate::*;

/// itemptr_encode - Encode ItemPointer as int64/int8
///
/// This representation must produce values encoded as int64 that sort in the
/// same order as their corresponding original TID values would (using the
/// default int8 opclass to produce a result equivalent to the default TID
/// opclass).
///
/// As noted in validate_index(), this can be significantly faster.
///
/// ```c
/// static inline int64
/// itemptr_encode(const ItemPointerData *itemptr)
/// {
///     BlockNumber block = ItemPointerGetBlockNumber(itemptr);
///     OffsetNumber offset = ItemPointerGetOffsetNumber(itemptr);
///     int64       encoded;
///
///     encoded = ((uint64) block << 16) | (uint16) offset;
///
///     return encoded;
/// }
/// ```
///
/// The C computes in uint64 (the `(uint16)` operand is converted to it) and
/// converts to int64 by the assignment.
#[inline(always)]
pub unsafe fn itemptr_encode(itemptr: *const ItemPointerData) -> int64 {
    let block: BlockNumber = ItemPointerGetBlockNumber(itemptr);
    let offset: OffsetNumber = ItemPointerGetOffsetNumber(itemptr);
    let encoded: int64;

    /*
     * Use the 16 least significant bits for the offset.  32 adjacent bits are
     * used for the block number.  Since remaining bits are unused, there
     * cannot be negative encoded values (We assume a two's complement
     * representation).
     */
    encoded = (((block as uint64) << 16) | (offset as uint16 as uint64)) as int64;

    encoded
}
