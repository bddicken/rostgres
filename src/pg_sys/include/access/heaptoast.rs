//! Twins of the macros in src/include/access/heaptoast.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// If an index value is larger than TOAST_INDEX_TARGET, we will try to
/// compress it (we can't move it out-of-line, however).  Note that this
/// number is per-datum, not per-tuple, for simplicity in index_form_tuple().
///
/// `#define TOAST_INDEX_TARGET (MaxHeapTupleSize / 16)`
///
/// A size_t, as MaxHeapTupleSize is.
pub const TOAST_INDEX_TARGET: Size = MaxHeapTupleSize / 16;

/// Find the maximum size of a tuple if there are to be N tuples per page.
///
/// ```c
/// #define MaximumBytesPerTuple(tuplesPerPage) \
///     MAXALIGN_DOWN((BLCKSZ - \
///                    MAXALIGN(SizeOfPageHeaderData + (tuplesPerPage) * sizeof(ItemIdData))) \
///                   / (tuplesPerPage))
/// ```
///
/// Every use passes an int constant, which the multiplication by sizeof
/// converts to size_t; BLCKSZ is converted to the uintptr_t that MAXALIGN
/// yields, and the result is a size_t.
pub const fn MaximumBytesPerTuple(tuplesPerPage: c_int) -> Size {
    MAXALIGN_DOWN(
        (BLCKSZ as usize).wrapping_sub(MAXALIGN(
            SizeOfPageHeaderData + (tuplesPerPage as usize) * size_of::<ItemIdData>(),
        )) / (tuplesPerPage as usize),
    )
}

/// `#define TOAST_TUPLE_THRESHOLD MaximumBytesPerTuple(TOAST_TUPLES_PER_PAGE)`
pub const TOAST_TUPLE_THRESHOLD: Size = MaximumBytesPerTuple(TOAST_TUPLES_PER_PAGE as c_int);

/// `#define TOAST_TUPLE_TARGET TOAST_TUPLE_THRESHOLD`
pub const TOAST_TUPLE_TARGET: Size = TOAST_TUPLE_THRESHOLD;

/// `#define TOAST_TUPLE_TARGET_MAIN MaximumBytesPerTuple(TOAST_TUPLES_PER_PAGE_MAIN)`
pub const TOAST_TUPLE_TARGET_MAIN: Size = MaximumBytesPerTuple(TOAST_TUPLES_PER_PAGE_MAIN as c_int);

const _: () = assert!(TOAST_TUPLE_TARGET == 2032);
const _: () = assert!(TOAST_TUPLE_TARGET_MAIN == 8160);

/// When we store an oversize datum externally, we divide it into chunks
/// containing at most TOAST_MAX_CHUNK_SIZE data bytes.
///
/// ```c
/// #define EXTERN_TUPLE_MAX_SIZE   MaximumBytesPerTuple(EXTERN_TUPLES_PER_PAGE)
///
/// #define TOAST_MAX_CHUNK_SIZE    \
///     (EXTERN_TUPLE_MAX_SIZE -                            \
///      MAXALIGN(SizeofHeapTupleHeader) -                  \
///      sizeof(Oid) -                                      \
///      sizeof(int32) -                                    \
///      VARHDRSZ)
/// ```
///
/// A size_t in C (VARHDRSZ, an int, is converted to it).
pub const TOAST_MAX_CHUNK_SIZE: Size = MaximumBytesPerTuple(EXTERN_TUPLES_PER_PAGE as c_int)
    - MAXALIGN(SizeofHeapTupleHeader)
    - size_of::<Oid>()
    - size_of::<int32>()
    - VARHDRSZ as usize;

/* the value the C compiler gives (oracle headers, BLCKSZ 8192) */
const _: () = assert!(BLCKSZ != 8192 || TOAST_MAX_CHUNK_SIZE == 1996);
