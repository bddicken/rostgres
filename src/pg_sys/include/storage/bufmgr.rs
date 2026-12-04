//! Twins of the macros and static inline functions in src/include/storage/bufmgr.h.

use core::ffi::*;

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

/// BufferGetBlock
///     Returns a reference to a disk page image associated with a buffer.
///
/// Note:
///     Assumes buffer is valid.
///
/// ```c
/// static inline Block
/// BufferGetBlock(Buffer buffer)
/// {
///     Assert(BufferIsValid(buffer));
///
///     if (BufferIsLocal(buffer))
///         return LocalBufferBlockPointers[-buffer - 1];
///     else
///         return (Block) (BufferBlocks + ((Size) (buffer - 1)) * BLCKSZ);
/// }
/// ```
///
/// `-buffer - 1` and `buffer - 1` are computed in int, BLCKSZ (an int) is
/// converted to Size for the product.
#[inline(always)]
pub unsafe fn BufferGetBlock(buffer: Buffer) -> Block {
    Assert!(BufferIsValid(buffer));

    if BufferIsLocal(buffer) {
        *LocalBufferBlockPointers.offset(buffer.wrapping_neg().wrapping_sub(1) as isize)
    } else {
        BufferBlocks.wrapping_add((buffer.wrapping_sub(1) as Size).wrapping_mul(BLCKSZ as Size))
            as Block
    }
}

/// BufferGetPageSize
///     Returns the page size within a buffer.
///
/// Notes:
///     Assumes buffer is valid.
///
///     The buffer can be a raw disk block and need not contain a valid
///     (formatted) disk page.
///
/// XXX should dig out of buffer descriptor
///
/// ```c
/// static inline Size
/// BufferGetPageSize(Buffer buffer)
/// {
///     Assert(BufferIsValid(buffer));
///     return (Size) BLCKSZ;
/// }
/// ```
#[inline(always)]
pub unsafe fn BufferGetPageSize(buffer: Buffer) -> Size {
    Assert!(BufferIsValid(buffer));
    BLCKSZ as Size
}

/// BufferGetPage
///     Returns the page associated with a buffer.
///
/// ```c
/// static inline Page
/// BufferGetPage(Buffer buffer)
/// {
///     return (Page) BufferGetBlock(buffer);
/// }
/// ```
#[inline(always)]
pub unsafe fn BufferGetPage(buffer: Buffer) -> Page {
    BufferGetBlock(buffer) as Page
}

/// ```c
/// #define BMR_GET_SMGR(bmr) \
///     (RelationIsValid((bmr).rel) ? RelationGetSmgr((bmr).rel) : (bmr).smgr)
/// ```
///
/// The C macro evaluates `bmr` up to twice; callers pass a plain variable.
#[inline(always)]
pub unsafe fn BMR_GET_SMGR(bmr: BufferManagerRelation) -> SMgrRelation {
    if RelationIsValid(bmr.rel) {
        RelationGetSmgr(bmr.rel)
    } else {
        bmr.smgr
    }
}

/// `#define P_NEW InvalidBlockNumber /* grow the file to get a new page */`
pub const P_NEW: BlockNumber = InvalidBlockNumber;

/// ```c
/// #define BMR_REL(p_rel) \
///     ((BufferManagerRelation){.rel = p_rel})
/// ```
///
/// The members the compound literal does not name are zero.
#[inline(always)]
pub fn BMR_REL(p_rel: Relation) -> BufferManagerRelation {
    BufferManagerRelation {
        rel: p_rel,
        smgr: core::ptr::null_mut(),
        relpersistence: 0 as c_char,
    }
}

/* added by e34 */

/// ```c
/// #define BMR_SMGR(p_smgr, p_relpersistence) \
///     ((BufferManagerRelation){.smgr = p_smgr, .relpersistence = p_relpersistence})
/// ```
///
/// The member the compound literal does not name (rel) is zero.  The
/// caller converts the persistence to char, as the initializer does.
#[inline(always)]
pub fn BMR_SMGR(p_smgr: SMgrRelation, p_relpersistence: c_char) -> BufferManagerRelation {
    BufferManagerRelation {
        rel: core::ptr::null_mut(),
        smgr: p_smgr,
        relpersistence: p_relpersistence,
    }
}
