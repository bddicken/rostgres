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

/// BufferIsValid
///      True iff the given buffer number is valid (either as a shared
///      or local buffer).
///
/// Note: For a long time this was defined the same as BufferIsPinned,
/// that is it would say False if you didn't hold a pin on the buffer.
/// I believe this was bogus and served only to mask logic errors.
/// Code should always know whether it has a buffer reference,
/// independently of the pin state.
///
/// Note: For a further long time this was not quite the inverse of the
/// BufferIsInvalid() macro, in that it also did sanity checks to verify
/// that the buffer number was in range.  Most likely, this macro was
/// originally intended only to be used in assertions, but its use has
/// since expanded quite a bit, and the overhead of making those checks
/// even in non-assert-enabled builds can be significant.  Thus, we've
/// now demoted the range checks to assertions within the macro itself.
///
/// ```c
/// static inline bool
/// BufferIsValid(Buffer bufnum)
/// {
///     Assert(bufnum <= NBuffers);
///     Assert(bufnum >= -NLocBuffer);
///
///     return bufnum != InvalidBuffer;
/// }
/// ```
///
/// `#define InvalidBuffer 0` is an int, as Buffer is.
#[inline(always)]
pub unsafe fn BufferIsValid(bufnum: Buffer) -> bool {
    Assert!(bufnum <= NBuffers);
    Assert!(bufnum >= NLocBuffer.wrapping_neg());

    bufnum != InvalidBuffer
}
