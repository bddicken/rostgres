//! Twins of the macros and inline functions in
//! src/include/utils/memutils_memorychunk.h.
//!
//! The struct MemoryChunk itself comes from the bindings, which follow the
//! header's `#ifdef MEMORY_CONTEXT_CHECKING`: 16 bytes with requested_size
//! in a build with it, 8 bytes without.
//!
//! The header #undefs its private macros at its end (MEMORYCHUNK_MAGIC,
//! the *_BASEBIT numbers, MEMORYCHUNK_BLOCKOFFSET_MASK and the HdrMask*
//! macros), so that no other file can use them.  Their twins are private to
//! this module for the same reason, and their names are in BLOCKLIST in
//! build.rs, so that bindgen's untyped copies of them are not visible
//! either.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// The maximum allowed value that MemoryContexts can store in the value
/// field.  Must be 1 less than a power of 2.
///
/// `#define MEMORYCHUNK_MAX_VALUE UINT64CONST(0x3FFFFFFF)`
pub const MEMORYCHUNK_MAX_VALUE: uint64 = 0x3FFFFFFF;

/// The maximum distance in bytes that a MemoryChunk can be offset from the
/// block that is storing the chunk.  Must be 1 less than a power of 2.
///
/// `#define MEMORYCHUNK_MAX_BLOCKOFFSET UINT64CONST(0x3FFFFFFF)`
pub const MEMORYCHUNK_MAX_BLOCKOFFSET: uint64 = 0x3FFFFFFF;

/// As above, but mask out the lowest-order (always zero) bit as this is shared
/// with the MemoryChunkGetValue field.
///
/// `#define MEMORYCHUNK_BLOCKOFFSET_MASK UINT64CONST(0x3FFFFFFE)`
///
/// Private: the header #undefs it.
const MEMORYCHUNK_BLOCKOFFSET_MASK: uint64 = 0x3FFFFFFE;

/* define the least significant base-0 bit of each portion of the hdrmask */

/// `#define MEMORYCHUNK_EXTERNAL_BASEBIT MEMORY_CONTEXT_METHODID_BITS`
///
/// A plain int, as MEMORY_CONTEXT_METHODID_BITS is.  Private: the header
/// #undefs it.
const MEMORYCHUNK_EXTERNAL_BASEBIT: c_int = MEMORY_CONTEXT_METHODID_BITS as c_int;

/// `#define MEMORYCHUNK_VALUE_BASEBIT (MEMORYCHUNK_EXTERNAL_BASEBIT + 1)`
///
/// Private: the header #undefs it.
const MEMORYCHUNK_VALUE_BASEBIT: c_int = MEMORYCHUNK_EXTERNAL_BASEBIT + 1;

/// `#define MEMORYCHUNK_BLOCKOFFSET_BASEBIT (MEMORYCHUNK_VALUE_BASEBIT + 29)`
///
/// Private: the header #undefs it.
const MEMORYCHUNK_BLOCKOFFSET_BASEBIT: c_int = MEMORYCHUNK_VALUE_BASEBIT + 29;

/// A magic number for storing in the free bits of an external chunk.  This
/// must mask out the bits used for storing the MemoryContextMethodID and the
/// external bit.
///
/// ```c
/// #define MEMORYCHUNK_MAGIC (UINT64CONST(0xB1A8DB858EB6EFBA) >> \
///                            MEMORYCHUNK_VALUE_BASEBIT << \
///                            MEMORYCHUNK_VALUE_BASEBIT)
/// ```
///
/// Private: the header #undefs it.
const MEMORYCHUNK_MAGIC: uint64 =
    0xB1A8DB858EB6EFBA_u64 >> MEMORYCHUNK_VALUE_BASEBIT << MEMORYCHUNK_VALUE_BASEBIT;

/// Get the MemoryChunk from the pointer
///
/// ```c
/// #define PointerGetMemoryChunk(p) \
///     ((MemoryChunk *) ((char *) (p) - sizeof(MemoryChunk)))
/// ```
///
/// Generic where the C takes any pointer.
#[inline(always)]
pub fn PointerGetMemoryChunk<T>(p: *const T) -> *mut MemoryChunk {
    (p as *mut c_char).wrapping_sub(size_of::<MemoryChunk>()) as *mut MemoryChunk
}

/// Get the pointer from the MemoryChunk
///
/// ```c
/// #define MemoryChunkGetPointer(c) \
///     ((void *) ((char *) (c) + sizeof(MemoryChunk)))
/// ```
#[inline(always)]
pub fn MemoryChunkGetPointer(c: *const MemoryChunk) -> *mut c_void {
    (c as *mut c_char).wrapping_add(size_of::<MemoryChunk>()) as *mut c_void
}

/* private macros for making the inline functions below more simple */

/// ```c
/// #define HdrMaskIsExternal(hdrmask) \
///     ((hdrmask) & (((uint64) 1) << MEMORYCHUNK_EXTERNAL_BASEBIT))
/// ```
///
/// A uint64, which the callers test as a truth value.  Private: the header
/// #undefs it.
#[inline(always)]
fn HdrMaskIsExternal(hdrmask: uint64) -> uint64 {
    hdrmask & ((1 as uint64) << MEMORYCHUNK_EXTERNAL_BASEBIT)
}

/// ```c
/// #define HdrMaskGetValue(hdrmask) \
///     (((hdrmask) >> MEMORYCHUNK_VALUE_BASEBIT) & MEMORYCHUNK_MAX_VALUE)
/// ```
///
/// Private: the header #undefs it.
#[inline(always)]
fn HdrMaskGetValue(hdrmask: uint64) -> uint64 {
    (hdrmask >> MEMORYCHUNK_VALUE_BASEBIT) & MEMORYCHUNK_MAX_VALUE
}

/// Shift the block offset down to the 0th bit position and mask off the single
/// bit that's shared with the MemoryChunkGetValue field.
///
/// ```c
/// #define HdrMaskBlockOffset(hdrmask) \
///     (((hdrmask) >> MEMORYCHUNK_BLOCKOFFSET_BASEBIT) & MEMORYCHUNK_BLOCKOFFSET_MASK)
/// ```
///
/// Private: the header #undefs it.
#[inline(always)]
fn HdrMaskBlockOffset(hdrmask: uint64) -> uint64 {
    (hdrmask >> MEMORYCHUNK_BLOCKOFFSET_BASEBIT) & MEMORYCHUNK_BLOCKOFFSET_MASK
}

/// For external chunks only, check the magic number matches
///
/// ```c
/// #define HdrMaskCheckMagic(hdrmask) \
///     (MEMORYCHUNK_MAGIC == \
///      ((hdrmask) >> MEMORYCHUNK_VALUE_BASEBIT << MEMORYCHUNK_VALUE_BASEBIT))
/// ```
///
/// Private: the header #undefs it.
#[inline(always)]
fn HdrMaskCheckMagic(hdrmask: uint64) -> bool {
    MEMORYCHUNK_MAGIC == (hdrmask >> MEMORYCHUNK_VALUE_BASEBIT << MEMORYCHUNK_VALUE_BASEBIT)
}

/// MemoryChunkSetHdrMask
///     Store the given 'block', 'chunk_size' and 'methodid' in the given
///     MemoryChunk.
///
/// The number of bytes between 'block' and 'chunk' must be <=
/// MEMORYCHUNK_MAX_BLOCKOFFSET.
/// 'value' must be <= MEMORYCHUNK_MAX_VALUE.
/// Both 'chunk' and 'block' must be MAXALIGNed pointers.
///
/// ```c
/// static inline void
/// MemoryChunkSetHdrMask(MemoryChunk *chunk, void *block,
///                       Size value, MemoryContextMethodID methodid)
/// {
///     Size        blockoffset = (char *) chunk - (char *) block;
///
///     Assert((char *) chunk >= (char *) block);
///     Assert((blockoffset & MEMORYCHUNK_BLOCKOFFSET_MASK) == blockoffset);
///     Assert(value <= MEMORYCHUNK_MAX_VALUE);
///     Assert((int) methodid <= MEMORY_CONTEXT_METHODID_MASK);
///
///     chunk->hdrmask = (((uint64) blockoffset) << MEMORYCHUNK_BLOCKOFFSET_BASEBIT) |
///         (((uint64) value) << MEMORYCHUNK_VALUE_BASEBIT) |
///         methodid;
/// }
/// ```
///
/// Generic where the C takes `void *block`.  The pointer difference is a
/// ptrdiff_t converted to Size, computed on the addresses.  In the
/// assertions, blockoffset and value are converted to uint64 for the
/// comparisons with the uint64 masks, and `(int) methodid` too.
#[inline(always)]
pub unsafe fn MemoryChunkSetHdrMask<T>(
    chunk: *mut MemoryChunk,
    block: *mut T,
    value: Size,
    methodid: MemoryContextMethodID,
) {
    let blockoffset: Size = (chunk as usize).wrapping_sub(block as usize);

    Assert!(chunk as *const c_char >= block as *const c_char);
    Assert!((blockoffset as uint64 & MEMORYCHUNK_BLOCKOFFSET_MASK) == blockoffset as uint64);
    Assert!(value as uint64 <= MEMORYCHUNK_MAX_VALUE);
    Assert!(methodid as c_int as uint64 <= MEMORY_CONTEXT_METHODID_MASK);

    (*chunk).hdrmask = ((blockoffset as uint64) << MEMORYCHUNK_BLOCKOFFSET_BASEBIT)
        | ((value as uint64) << MEMORYCHUNK_VALUE_BASEBIT)
        | methodid as uint64;
}

/// MemoryChunkSetHdrMaskExternal
///     Set 'chunk' as an externally managed chunk.  Here we only record the
///     MemoryContextMethodID and set the external chunk bit.
///
/// ```c
/// static inline void
/// MemoryChunkSetHdrMaskExternal(MemoryChunk *chunk,
///                               MemoryContextMethodID methodid)
/// {
///     Assert((int) methodid <= MEMORY_CONTEXT_METHODID_MASK);
///
///     chunk->hdrmask = MEMORYCHUNK_MAGIC | (((uint64) 1) << MEMORYCHUNK_EXTERNAL_BASEBIT) |
///         methodid;
/// }
/// ```
#[inline(always)]
pub unsafe fn MemoryChunkSetHdrMaskExternal(
    chunk: *mut MemoryChunk,
    methodid: MemoryContextMethodID,
) {
    Assert!(methodid as c_int as uint64 <= MEMORY_CONTEXT_METHODID_MASK);

    (*chunk).hdrmask =
        MEMORYCHUNK_MAGIC | ((1 as uint64) << MEMORYCHUNK_EXTERNAL_BASEBIT) | methodid as uint64;
}

/// MemoryChunkIsExternal
///     Return true if 'chunk' is marked as external.
///
/// ```c
/// static inline bool
/// MemoryChunkIsExternal(MemoryChunk *chunk)
/// {
///     /*
///      * External chunks should always store MEMORYCHUNK_MAGIC in the upper
///      * portion of the hdrmask, check that nothing has stomped on that.
///      */
///     Assert(!HdrMaskIsExternal(chunk->hdrmask) ||
///            HdrMaskCheckMagic(chunk->hdrmask));
///
///     return HdrMaskIsExternal(chunk->hdrmask);
/// }
/// ```
#[inline(always)]
pub unsafe fn MemoryChunkIsExternal(chunk: *const MemoryChunk) -> bool {
    /*
     * External chunks should always store MEMORYCHUNK_MAGIC in the upper
     * portion of the hdrmask, check that nothing has stomped on that.
     */
    Assert!(HdrMaskIsExternal((*chunk).hdrmask) == 0 || HdrMaskCheckMagic((*chunk).hdrmask));

    HdrMaskIsExternal((*chunk).hdrmask) != 0
}

/// MemoryChunkGetValue
///     For non-external chunks, returns the value field as it was set in
///     MemoryChunkSetHdrMask.
///
/// ```c
/// static inline Size
/// MemoryChunkGetValue(MemoryChunk *chunk)
/// {
///     Assert(!HdrMaskIsExternal(chunk->hdrmask));
///
///     return HdrMaskGetValue(chunk->hdrmask);
/// }
/// ```
#[inline(always)]
pub unsafe fn MemoryChunkGetValue(chunk: *const MemoryChunk) -> Size {
    Assert!(HdrMaskIsExternal((*chunk).hdrmask) == 0);

    HdrMaskGetValue((*chunk).hdrmask) as Size
}

/// MemoryChunkGetBlock
///     For non-external chunks, returns the pointer to the block as was set
///     in MemoryChunkSetHdrMask.
///
/// ```c
/// static inline void *
/// MemoryChunkGetBlock(MemoryChunk *chunk)
/// {
///     Assert(!HdrMaskIsExternal(chunk->hdrmask));
///
///     return (void *) ((char *) chunk - HdrMaskBlockOffset(chunk->hdrmask));
/// }
/// ```
#[inline(always)]
pub unsafe fn MemoryChunkGetBlock(chunk: *const MemoryChunk) -> *mut c_void {
    Assert!(HdrMaskIsExternal((*chunk).hdrmask) == 0);

    (chunk as *mut c_char).wrapping_sub(HdrMaskBlockOffset((*chunk).hdrmask) as usize)
        as *mut c_void
}
