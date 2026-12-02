//! Twins of the macros and inline functions in src/include/storage/bufpage.h.

use core::ffi::*;
use core::mem::{offset_of, size_of};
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

/// PageIsEmpty
///      returns true iff no itemid has been allocated on the page
///
/// ```c
/// static inline bool
/// PageIsEmpty(const PageData *page)
/// {
///     return ((const PageHeaderData *) page)->pd_lower <= SizeOfPageHeaderData;
/// }
/// ```
///
/// pd_lower, a uint16, is converted to size_t for the comparison.
#[inline(always)]
pub unsafe fn PageIsEmpty(page: *const PageData) -> bool {
    (*(page as *const PageHeaderData)).pd_lower as usize <= SizeOfPageHeaderData
}

/// PageIsNew
///      returns true iff page has not been initialized (by PageInit)
///
/// ```c
/// static inline bool
/// PageIsNew(const PageData *page)
/// {
///     return ((const PageHeaderData *) page)->pd_upper == 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn PageIsNew(page: *const PageData) -> bool {
    (*(page as *const PageHeaderData)).pd_upper as c_int == 0
}

/// PageGetItemId
///      Returns an item identifier of a page.
///
/// ```c
/// static inline ItemId
/// PageGetItemId(Page page, OffsetNumber offsetNumber)
/// {
///     return &((PageHeader) page)->pd_linp[offsetNumber - 1];
/// }
/// ```
///
/// The index `offsetNumber - 1` is computed in int.
#[inline(always)]
pub unsafe fn PageGetItemId(page: Page, offsetNumber: OffsetNumber) -> ItemId {
    (&raw mut (*(page as PageHeader)).pd_linp)
        .cast::<ItemIdData>()
        .wrapping_offset((offsetNumber as c_int - 1) as isize)
}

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

/// PageGetItem
///      Retrieves an item on the given page.
///
/// Note:
///      This does not change the status of any of the resources passed.
///      The semantics may change in the future.
///
/// ```c
/// static inline void *
/// PageGetItem(PageData *page, const ItemIdData *itemId)
/// {
///     Assert(page);
///     Assert(ItemIdHasStorage(itemId));
///
///     return (char *) page + ItemIdGetOffset(itemId);
/// }
/// ```
#[inline(always)]
pub unsafe fn PageGetItem(page: *mut PageData, itemId: *const ItemIdData) -> *mut c_void {
    Assert!(!page.is_null());
    Assert!(ItemIdHasStorage(itemId));

    page.cast::<c_char>()
        .wrapping_offset(ItemIdGetOffset(itemId) as isize)
        .cast::<c_void>()
}

/// PageGetMaxOffsetNumber
///      Returns the maximum offset number used by the given page.
///      Since offset numbers are 1-based, this is also the number
///      of items on the page.
///
///      NOTE: if the page is not initialized (pd_lower == 0), we must
///      return zero to ensure sane behavior.
///
/// ```c
/// static inline OffsetNumber
/// PageGetMaxOffsetNumber(const PageData *page)
/// {
///     const PageHeaderData *pageheader = (const PageHeaderData *) page;
///
///     if (pageheader->pd_lower <= SizeOfPageHeaderData)
///         return 0;
///     else
///         return (pageheader->pd_lower - SizeOfPageHeaderData) / sizeof(ItemIdData);
/// }
/// ```
///
/// Computed in size_t and converted to OffsetNumber; the subtraction
/// cannot wrap, pd_lower being larger than SizeOfPageHeaderData there.
#[inline(always)]
pub unsafe fn PageGetMaxOffsetNumber(page: *const PageData) -> OffsetNumber {
    let pageheader: *const PageHeaderData = page as *const PageHeaderData;

    if (*pageheader).pd_lower as usize <= SizeOfPageHeaderData {
        0
    } else {
        (((*pageheader).pd_lower as usize - SizeOfPageHeaderData) / size_of::<ItemIdData>())
            as OffsetNumber
    }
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

/// For historical reasons, the 64-bit LSN value is stored as two 32-bit
/// values in the opposite order of the platform's endianness on
/// little-endian machines (the halves are swapped); see the header.
///
/// ```c
/// #ifdef WORDS_BIGENDIAN
/// static inline XLogRecPtr
/// PageXLogRecPtrGet(const volatile PageXLogRecPtr *val)
/// {
///     return val->lsn;
/// }
/// #else
/// static inline XLogRecPtr
/// PageXLogRecPtrGet(const volatile PageXLogRecPtr *val)
/// {
///     PageXLogRecPtr tmp = {val->lsn};
///
///     return (tmp.lsn << 32) | (tmp.lsn >> 32);
/// }
/// #endif
/// ```
#[inline(always)]
#[allow(clippy::manual_rotate)] /* as the header writes it */
pub unsafe fn PageXLogRecPtrGet(val: *const PageXLogRecPtr) -> XLogRecPtr {
    #[cfg(WORDS_BIGENDIAN)]
    {
        core::ptr::read_volatile(&raw const (*val).lsn)
    }
    #[cfg(not(WORDS_BIGENDIAN))]
    {
        let tmp: PageXLogRecPtr = PageXLogRecPtr {
            lsn: core::ptr::read_volatile(&raw const (*val).lsn),
        };

        (tmp.lsn << 32) | (tmp.lsn >> 32)
    }
}

/// Additional functions for access to page headers.
///
/// ```c
/// static inline XLogRecPtr
/// PageGetLSN(const PageData *page)
/// {
///     return PageXLogRecPtrGet(&((const PageHeaderData *) page)->pd_lsn);
/// }
/// ```
#[inline(always)]
pub unsafe fn PageGetLSN(page: *const PageData) -> XLogRecPtr {
    PageXLogRecPtrGet(&raw const (*(page as *const PageHeaderData)).pd_lsn)
}
