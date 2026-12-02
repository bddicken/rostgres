//! Twins of the macros and static inline functions in src/include/storage/bufmgr.h.

use crate::*;

/// ```c
/// #define RelationGetNumberOfBlocks(reln) \
///     RelationGetNumberOfBlocksInFork(reln, MAIN_FORKNUM)
/// ```
#[inline(always)]
pub unsafe fn RelationGetNumberOfBlocks(reln: Relation) -> BlockNumber {
    RelationGetNumberOfBlocksInFork(reln, MAIN_FORKNUM)
}
