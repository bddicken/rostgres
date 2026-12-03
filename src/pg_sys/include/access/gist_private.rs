//! Twins of the macros in src/include/access/gist_private.h.

use core::ffi::*;

use crate::*;

/* Buffer lock modes */

/// `#define GIST_SHARE BUFFER_LOCK_SHARE`
pub const GIST_SHARE: BufferLockMode = BUFFER_LOCK_SHARE;
/// `#define GIST_EXCLUSIVE BUFFER_LOCK_EXCLUSIVE`
pub const GIST_EXCLUSIVE: BufferLockMode = BUFFER_LOCK_EXCLUSIVE;
/// `#define GIST_UNLOCK BUFFER_LOCK_UNLOCK`
pub const GIST_UNLOCK: BufferLockMode = BUFFER_LOCK_UNLOCK;

/// `#define BUFFER_PAGE_DATA_OFFSET MAXALIGN(offsetof(GISTNodeBufferPage, tupledata))`
///
/// A uintptr_t, from MAXALIGN.
pub const BUFFER_PAGE_DATA_OFFSET: usize =
    MAXALIGN(core::mem::offset_of!(GISTNodeBufferPage, tupledata));

/// Returns free space in node buffer page
///
/// `#define PAGE_FREE_SPACE(nbp) (nbp->freespace)`
///
/// The C macro is used as an lvalue; the twin returns a pointer to the
/// field, dereferenced where the C reads it.
#[inline(always)]
pub unsafe fn PAGE_FREE_SPACE(nbp: *mut GISTNodeBufferPage) -> *mut uint32 {
    &raw mut (*nbp).freespace
}

/// Checks if node buffer page is empty
///
/// `#define PAGE_IS_EMPTY(nbp) (nbp->freespace == BLCKSZ - BUFFER_PAGE_DATA_OFFSET)`
///
/// BLCKSZ (an int) is converted to uintptr_t for the subtraction, and the
/// uint32 freespace to uintptr_t for the comparison.
#[inline(always)]
pub unsafe fn PAGE_IS_EMPTY(nbp: *mut GISTNodeBufferPage) -> bool {
    (*nbp).freespace as usize == BLCKSZ as usize - BUFFER_PAGE_DATA_OFFSET
}

/// Checks if node buffers page don't contain sufficient space for index tuple
///
/// ```c
/// #define PAGE_NO_SPACE(nbp, itup) (PAGE_FREE_SPACE(nbp) < \
///                                   MAXALIGN(IndexTupleSize(itup)))
/// ```
///
/// The uint32 free space is converted to uintptr_t for the comparison.
#[inline(always)]
pub unsafe fn PAGE_NO_SPACE(nbp: *mut GISTNodeBufferPage, itup: IndexTuple) -> bool {
    ((*PAGE_FREE_SPACE(nbp)) as usize) < MAXALIGN(IndexTupleSize(itup))
}

/// ```c
/// #define GISTSearchItemIsHeap(item)  ((item).blkno == InvalidBlockNumber)
/// ```
///
/// The C macro takes the item as an lvalue; the twin takes its address.
#[inline(always)]
pub unsafe fn GISTSearchItemIsHeap(item: *const GISTSearchItem) -> bool {
    (*item).blkno == InvalidBlockNumber
}

/// ```c
/// #define SizeOfGISTSearchItem(n_distances) \
///     (offsetof(GISTSearchItem, distances) + \
///      sizeof(IndexOrderByDistance) * (n_distances))
/// ```
///
/// Computed in size_t: callers pass an int, converted as the C's
/// multiplication converts it.
#[inline(always)]
pub const fn SizeOfGISTSearchItem(n_distances: usize) -> usize {
    core::mem::offset_of!(GISTSearchItem, distances)
        .wrapping_add(size_of::<IndexOrderByDistance>().wrapping_mul(n_distances))
}

/// ```c
/// #define  GistTupleIsInvalid(itup)   ( ItemPointerGetOffsetNumber( &((itup)->t_tid) ) == TUPLE_IS_INVALID )
/// ```
///
/// The OffsetNumber is promoted to int for the comparison with the int
/// constant.
#[inline(always)]
pub unsafe fn GistTupleIsInvalid(itup: IndexTuple) -> bool {
    ItemPointerGetOffsetNumber(&raw const (*itup).t_tid) as c_int == TUPLE_IS_INVALID as c_int
}

/// ```c
/// #define  GistTupleSetValid(itup)    ItemPointerSetOffsetNumber( &((itup)->t_tid), TUPLE_IS_VALID )
/// ```
#[inline(always)]
pub unsafe fn GistTupleSetValid(itup: IndexTuple) {
    ItemPointerSetOffsetNumber(&raw mut (*itup).t_tid, TUPLE_IS_VALID as OffsetNumber)
}

/// ```c
/// #define LEVEL_HAS_BUFFERS(nlevel, gfbb) \
///     ((nlevel) != 0 && (nlevel) % (gfbb)->levelStep == 0 && \
///      (nlevel) != (gfbb)->rootlevel)
/// ```
///
/// Every caller passes an int level.  The C's `%` is int remainder, which
/// for levelStep 0 is undefined; levelStep is at least 1 (gistInitBuffering).
#[inline(always)]
pub unsafe fn LEVEL_HAS_BUFFERS(nlevel: c_int, gfbb: *mut GISTBuildBuffers) -> bool {
    nlevel != 0 && nlevel.wrapping_rem((*gfbb).levelStep) == 0 && nlevel != (*gfbb).rootlevel
}

/// Is specified buffer at least half-filled (should be queued for emptying)?
///
/// ```c
/// #define BUFFER_HALF_FILLED(nodeBuffer, gfbb) \
///     ((nodeBuffer)->blocksCount > (gfbb)->pagesPerBuffer / 2)
/// ```
#[inline(always)]
pub unsafe fn BUFFER_HALF_FILLED(
    nodeBuffer: *mut GISTNodeBuffer,
    gfbb: *mut GISTBuildBuffers,
) -> bool {
    (*nodeBuffer).blocksCount > (*gfbb).pagesPerBuffer / 2
}

/// ```c
/// #define BUFFER_OVERFLOWED(nodeBuffer, gfbb) \
///     ((nodeBuffer)->blocksCount > (gfbb)->pagesPerBuffer)
/// ```
#[inline(always)]
pub unsafe fn BUFFER_OVERFLOWED(
    nodeBuffer: *mut GISTNodeBuffer,
    gfbb: *mut GISTBuildBuffers,
) -> bool {
    (*nodeBuffer).blocksCount > (*gfbb).pagesPerBuffer
}

/// ```c
/// #define GiSTPageSize   \
///     ( BLCKSZ - SizeOfPageHeaderData - MAXALIGN(sizeof(GISTPageOpaqueData)) )
/// ```
///
/// A size_t: BLCKSZ (an int) is converted for the subtraction.
pub const GiSTPageSize: usize =
    BLCKSZ as usize - SizeOfPageHeaderData - MAXALIGN(size_of::<GISTPageOpaqueData>());
