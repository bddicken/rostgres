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

/// Handling BUFFER_LOCK_UNLOCK in bufmgr.c leads to sufficiently worse branch
/// prediction to impact performance. Therefore handle that switch here, where
/// most of the time `mode` will be a constant and thus can be optimized out by
/// the compiler.
///
/// ```c
/// static inline void
/// LockBuffer(Buffer buffer, BufferLockMode mode)
/// {
///     if (mode == BUFFER_LOCK_UNLOCK)
///         UnlockBuffer(buffer);
///     else
///         LockBufferInternal(buffer, mode);
/// }
/// ```
#[inline(always)]
pub unsafe fn LockBuffer(buffer: Buffer, mode: BufferLockMode) {
    if mode == BUFFER_LOCK_UNLOCK {
        UnlockBuffer(buffer);
    } else {
        LockBufferInternal(buffer, mode);
    }
}
