//! Twins of the inline functions in src/include/storage/block.h.

use crate::*;

/// `#define InvalidBlockNumber ((BlockNumber) 0xFFFFFFFF)`
pub const InvalidBlockNumber: BlockNumber = 0xFFFFFFFF;

/// `#define MaxBlockNumber ((BlockNumber) 0xFFFFFFFE)`
pub const MaxBlockNumber: BlockNumber = 0xFFFFFFFE;

/// BlockIdSet
///      Sets a block identifier to the specified value.
///
/// ```c
/// static inline void
/// BlockIdSet(BlockIdData *blockId, BlockNumber blockNumber)
/// {
///     blockId->bi_hi = blockNumber >> 16;
///     blockId->bi_lo = blockNumber & 0xffff;
/// }
/// ```
///
/// Both right-hand sides are computed in uint32 and truncated to uint16 by
/// the assignment.
#[inline(always)]
pub unsafe fn BlockIdSet(blockId: *mut BlockIdData, blockNumber: BlockNumber) {
    (*blockId).bi_hi = (blockNumber >> 16) as uint16;
    (*blockId).bi_lo = (blockNumber & 0xffff) as uint16;
}

/// BlockIdGetBlockNumber
///      Retrieve the block number from a block identifier.
///
/// ```c
/// static inline BlockNumber
/// BlockIdGetBlockNumber(const BlockIdData *blockId)
/// {
///     return (((BlockNumber) blockId->bi_hi) << 16) | ((BlockNumber) blockId->bi_lo);
/// }
/// ```
#[inline(always)]
pub unsafe fn BlockIdGetBlockNumber(blockId: *const BlockIdData) -> BlockNumber {
    (((*blockId).bi_hi as BlockNumber) << 16) | ((*blockId).bi_lo as BlockNumber)
}

/// BlockNumberIsValid
///      True iff blockNumber is valid.
///
/// ```c
/// static inline bool
/// BlockNumberIsValid(BlockNumber blockNumber)
/// {
///     return blockNumber != InvalidBlockNumber;
/// }
/// ```
#[inline(always)]
pub fn BlockNumberIsValid(blockNumber: BlockNumber) -> bool {
    blockNumber != InvalidBlockNumber
}
