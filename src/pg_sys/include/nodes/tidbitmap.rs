//! Twins of the macros and inline functions in src/include/nodes/tidbitmap.h.

use core::ffi::*;

use crate::*;

/// The maximum number of tuples per page is not large (typically 256 with
/// 8K pages, or 1024 with 32K pages).  So there's not much point in making
/// the per-page bitmaps variable size.  We just legislate that the size
/// is this:
///
/// `#define TBM_MAX_TUPLES_PER_PAGE  MaxHeapTuplesPerPage`
///
/// An int, as MaxHeapTuplesPerPage is.
pub const TBM_MAX_TUPLES_PER_PAGE: c_int = MaxHeapTuplesPerPage;

/// ```c
/// static inline bool
/// tbm_exhausted(TBMIterator *iterator)
/// {
///     /*
///      * It doesn't matter if we check the private or shared iterator here. If
///      * tbm_end_iterate() was called, they will be NULL
///      */
///     return !iterator->i.private_iterator;
/// }
/// ```
#[inline(always)]
pub unsafe fn tbm_exhausted(iterator: *mut TBMIterator) -> bool {
    /*
     * It doesn't matter if we check the private or shared iterator here. If
     * tbm_end_iterate() was called, they will be NULL
     */
    (*iterator).i.private_iterator.is_null()
}
