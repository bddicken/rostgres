//! Twins of the macros in src/include/access/brin_page.h.

use crate::*;
use core::mem::offset_of;

/// ```c
/// #define REVMAP_CONTENT_SIZE \
///     (BLCKSZ - MAXALIGN(SizeOfPageHeaderData) - \
///      offsetof(RevmapContents, rm_tids) - \
///      MAXALIGN(sizeof(BrinSpecialSpace)))
/// ```
///
/// BLCKSZ (an int) is converted to size_t for the subtraction; the result is
/// a size_t.
pub const REVMAP_CONTENT_SIZE: usize = (BLCKSZ as usize)
    - MAXALIGN(SizeOfPageHeaderData)
    - offset_of!(RevmapContents, rm_tids)
    - MAXALIGN(size_of::<BrinSpecialSpace>());

/// max num of items in the array
///
/// `#define REVMAP_PAGE_MAXITEMS (REVMAP_CONTENT_SIZE / sizeof(ItemPointerData))`
pub const REVMAP_PAGE_MAXITEMS: usize = REVMAP_CONTENT_SIZE / size_of::<ItemPointerData>();
