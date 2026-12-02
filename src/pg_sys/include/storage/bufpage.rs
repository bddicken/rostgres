//! Twins of the macros and inline functions in src/include/storage/bufpage.h.

use core::ffi::*;
use core::mem::offset_of;
use core::ptr::write_volatile;

use crate::*;

/// ```c
/// static inline void
/// PageXLogRecPtrSet(volatile PageXLogRecPtr *ptr, XLogRecPtr lsn)
/// {
///     ptr->lsn = lsn;
/// }
/// ```
#[cfg(WORDS_BIGENDIAN)]
#[inline(always)]
pub unsafe fn PageXLogRecPtrSet(ptr: *mut PageXLogRecPtr, lsn: XLogRecPtr) {
    write_volatile(&raw mut (*ptr).lsn, lsn);
}

/// ```c
/// static inline void
/// PageXLogRecPtrSet(volatile PageXLogRecPtr *ptr, XLogRecPtr lsn)
/// {
///     ptr->lsn = (lsn << 32) | (lsn >> 32);
/// }
/// ```
#[cfg(not(WORDS_BIGENDIAN))]
#[inline(always)]
#[allow(clippy::manual_rotate)]
pub unsafe fn PageXLogRecPtrSet(ptr: *mut PageXLogRecPtr, lsn: XLogRecPtr) {
    write_volatile(&raw mut (*ptr).lsn, (lsn << 32) | (lsn >> 32));
}

/// line pointer(s) do not count as part of header
///
/// `#define SizeOfPageHeaderData (offsetof(PageHeaderData, pd_linp))`
pub const SizeOfPageHeaderData: usize = offset_of!(PageHeaderData, pd_linp);

/// Using assertions, validate that the page special pointer is OK.
///
/// This is intended to catch use of the pointer before page initialization.
///
/// pd_special is a uint16.  It is promoted to int for the comparison with
/// BLCKSZ and converted to size_t for the one with SizeOfPageHeaderData.
#[inline(always)]
pub unsafe fn PageValidateSpecialPointer(page: *const PageData) {
    Assert!(!page.is_null());
    Assert!((*(page as *const PageHeaderData)).pd_special as c_int <= BLCKSZ);
    Assert!((*(page as *const PageHeaderData)).pd_special as usize >= SizeOfPageHeaderData);
}

/// PageGetSpecialPointer
///      Returns pointer to special space on a page.
///
/// ```c
/// #define PageGetSpecialPointer(page) \
/// ( \
///     PageValidateSpecialPointer(page), \
///     ((page) + ((PageHeader) (page))->pd_special) \
/// )
/// ```
///
/// The result has the type of the argument, which is a Page wherever the
/// macro is used.
#[inline(always)]
pub unsafe fn PageGetSpecialPointer(page: Page) -> Page {
    PageValidateSpecialPointer(page);
    page.add((*(page as PageHeader)).pd_special as usize)
}

/// ```c
/// static inline void
/// PageSetLSN(Page page, XLogRecPtr lsn)
/// {
///     PageXLogRecPtrSet(&((PageHeader) page)->pd_lsn, lsn);
/// }
/// ```
#[inline(always)]
pub unsafe fn PageSetLSN(page: Page, lsn: XLogRecPtr) {
    PageXLogRecPtrSet(&raw mut (*(page as PageHeader)).pd_lsn, lsn);
}

/// ```c
/// #define PageAddItem(page, item, size, offsetNumber, overwrite, is_heap) \
///     PageAddItemExtended(page, item, size, offsetNumber, \
///                         ((overwrite) ? PAI_OVERWRITE : 0) | \
///                         ((is_heap) ? PAI_IS_HEAP : 0))
/// ```
#[inline(always)]
pub unsafe fn PageAddItem<T>(
    page: Page,
    item: *const T,
    size: Size,
    offsetNumber: OffsetNumber,
    overwrite: bool,
    is_heap: bool,
) -> OffsetNumber {
    PageAddItemExtended(
        page,
        item as *const c_void,
        size,
        offsetNumber,
        (if overwrite { PAI_OVERWRITE } else { 0 }) | (if is_heap { PAI_IS_HEAP } else { 0 }),
    )
}
