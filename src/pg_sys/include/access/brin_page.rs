//! Twins of the macros in src/include/access/brin_page.h.

use crate::*;
use core::ffi::*;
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

/// ```c
/// #define BrinPageType(page)        \
///     (((BrinSpecialSpace *)        \
///       PageGetSpecialPointer(page))->vector[MAXALIGN(1) / sizeof(uint16) - 1])
/// ```
///
/// Used as an lvalue (`BrinPageType(page) = type`), so the twin returns the
/// element's address; callers read it with `*BrinPageType(page)`.
#[inline(always)]
pub unsafe fn BrinPageType(page: Page) -> *mut uint16 {
    (&raw mut (*(PageGetSpecialPointer(page) as *mut BrinSpecialSpace)).vector as *mut uint16)
        .add(MAXALIGN(1) / size_of::<uint16>() - 1)
}

/// ```c
/// #define BrinPageFlags(page)        \
///     (((BrinSpecialSpace *)        \
///       PageGetSpecialPointer(page))->vector[MAXALIGN(1) / sizeof(uint16) - 2])
/// ```
///
/// Used as an lvalue (`BrinPageFlags(page) |= ...`): returns the element's
/// address.
#[inline(always)]
pub unsafe fn BrinPageFlags(page: Page) -> *mut uint16 {
    (&raw mut (*(PageGetSpecialPointer(page) as *mut BrinSpecialSpace)).vector as *mut uint16)
        .add(MAXALIGN(1) / size_of::<uint16>() - 2)
}

/// `#define BRIN_IS_META_PAGE(page) (BrinPageType(page) == BRIN_PAGETYPE_META)`
///
/// The uint16 is promoted to int and compared with the int constant.
#[inline(always)]
pub unsafe fn BRIN_IS_META_PAGE(page: Page) -> bool {
    *BrinPageType(page) as c_int == BRIN_PAGETYPE_META as c_int
}

/// `#define BRIN_IS_REVMAP_PAGE(page) (BrinPageType(page) == BRIN_PAGETYPE_REVMAP)`
#[inline(always)]
pub unsafe fn BRIN_IS_REVMAP_PAGE(page: Page) -> bool {
    *BrinPageType(page) as c_int == BRIN_PAGETYPE_REVMAP as c_int
}

/// `#define BRIN_IS_REGULAR_PAGE(page) (BrinPageType(page) == BRIN_PAGETYPE_REGULAR)`
#[inline(always)]
pub unsafe fn BRIN_IS_REGULAR_PAGE(page: Page) -> bool {
    *BrinPageType(page) as c_int == BRIN_PAGETYPE_REGULAR as c_int
}
