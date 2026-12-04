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

/// PageGetContents
///      To be used in cases where the page does not contain line pointers.
///
/// Note: prior to 8.3 this was not guaranteed to yield a MAXALIGN'd result.
/// Now it is.  Beware of old code that might think the offset to the contents
/// is just SizeOfPageHeaderData rather than MAXALIGN(SizeOfPageHeaderData).
///
/// ```c
/// static inline char *
/// PageGetContents(Page page)
/// {
///     return (char *) page + MAXALIGN(SizeOfPageHeaderData);
/// }
/// ```
#[inline(always)]
pub unsafe fn PageGetContents(page: Page) -> *mut c_char {
    page.cast::<c_char>()
        .wrapping_add(MAXALIGN(SizeOfPageHeaderData))
}

/// PageGetPageSize
///      Returns the page size of a page.
///
/// this can only be called on a formatted page (unlike
/// BufferGetPageSize, which can be called on an unformatted page).
/// however, it can be called on a page that is not stored in a buffer.
///
/// ```c
/// static inline Size
/// PageGetPageSize(const PageData *page)
/// {
///     return (Size) (((const PageHeaderData *) page)->pd_pagesize_version & (uint16) 0xFF00);
/// }
/// ```
///
/// Both operands of the `&` are promoted to int; the int result is converted
/// to Size.
#[inline(always)]
pub unsafe fn PageGetPageSize(page: *const PageData) -> Size {
    ((*(page as *const PageHeaderData)).pd_pagesize_version as c_int & (0xFF00 as uint16) as c_int)
        as Size
}

/// PageSetPageSizeAndVersion
///      Sets the page size and page layout version number of a page.
///
/// We could support setting these two values separately, but there's
/// no real need for it at the moment.
///
/// ```c
/// static inline void
/// PageSetPageSizeAndVersion(Page page, Size size, uint8 version)
/// {
///     Assert((size & 0xFF00) == size);
///     Assert((version & 0x00FF) == version);
///
///     ((PageHeader) page)->pd_pagesize_version = size | version;
/// }
/// ```
///
/// `size | version` is computed in size_t and truncated to the uint16 field.
#[inline(always)]
pub unsafe fn PageSetPageSizeAndVersion(page: Page, size: Size, version: uint8) {
    Assert!((size & 0xFF00) == size);
    Assert!((version as c_int & 0x00FF) == version as c_int);

    (*(page as PageHeader)).pd_pagesize_version = (size | version as Size) as uint16;
}

/// PageGetSpecialSize
///      Returns size of special space on a page.
///
/// ```c
/// static inline uint16
/// PageGetSpecialSize(const PageData *page)
/// {
///     return (PageGetPageSize(page) - ((const PageHeaderData *) page)->pd_special);
/// }
/// ```
///
/// pd_special is converted to Size for the subtraction, which wraps when it
/// exceeds the page size; the result is truncated to uint16.
#[inline(always)]
pub unsafe fn PageGetSpecialSize(page: *const PageData) -> uint16 {
    PageGetPageSize(page).wrapping_sub((*(page as *const PageHeaderData)).pd_special as Size)
        as uint16
}

/// ```c
/// static inline bool
/// PageHasFreeLinePointers(const PageData *page)
/// {
///     return ((const PageHeaderData *) page)->pd_flags & PD_HAS_FREE_LINES;
/// }
/// ```
#[inline(always)]
pub unsafe fn PageHasFreeLinePointers(page: *const PageData) -> bool {
    ((*(page as *const PageHeaderData)).pd_flags as c_int & PD_HAS_FREE_LINES) != 0
}

/// ```c
/// static inline void
/// PageSetHasFreeLinePointers(Page page)
/// {
///     ((PageHeader) page)->pd_flags |= PD_HAS_FREE_LINES;
/// }
/// ```
///
/// Computed in int and truncated to the uint16 field.
#[inline(always)]
pub unsafe fn PageSetHasFreeLinePointers(page: Page) {
    (*(page as PageHeader)).pd_flags =
        ((*(page as PageHeader)).pd_flags as c_int | PD_HAS_FREE_LINES) as uint16;
}

/// ```c
/// static inline void
/// PageClearHasFreeLinePointers(Page page)
/// {
///     ((PageHeader) page)->pd_flags &= ~PD_HAS_FREE_LINES;
/// }
/// ```
///
/// Computed in int and truncated to the uint16 field.
#[inline(always)]
pub unsafe fn PageClearHasFreeLinePointers(page: Page) {
    (*(page as PageHeader)).pd_flags =
        ((*(page as PageHeader)).pd_flags as c_int & !PD_HAS_FREE_LINES) as uint16;
}

/// ```c
/// static inline void
/// PageClearFull(Page page)
/// {
///     ((PageHeader) page)->pd_flags &= ~PD_PAGE_FULL;
/// }
/// ```
///
/// Computed in int and truncated to the uint16 field.
#[inline(always)]
pub unsafe fn PageClearFull(page: Page) {
    (*(page as PageHeader)).pd_flags =
        ((*(page as PageHeader)).pd_flags as c_int & !PD_PAGE_FULL) as uint16;
}

/// ```c
/// static inline void
/// PageClearAllVisible(Page page)
/// {
///     ((PageHeader) page)->pd_flags &= ~PD_ALL_VISIBLE;
/// }
/// ```
///
/// Computed in int and truncated to the uint16 field.
#[inline(always)]
pub unsafe fn PageClearAllVisible(page: Page) {
    (*(page as PageHeader)).pd_flags =
        ((*(page as PageHeader)).pd_flags as c_int & !PD_ALL_VISIBLE) as uint16;
}

/* added by e32 */

/// ```c
/// static inline void
/// PageSetAllVisible(Page page)
/// {
///     ((PageHeader) page)->pd_flags |= PD_ALL_VISIBLE;
/// }
/// ```
///
/// Computed in int and truncated to the uint16 field.
#[inline(always)]
pub unsafe fn PageSetAllVisible(page: Page) {
    (*(page as PageHeader)).pd_flags =
        ((*(page as PageHeader)).pd_flags as c_int | PD_ALL_VISIBLE) as uint16;
}

/// ```c
/// #define PageSetPrunable(page, xid) \
/// do { \
///     Assert(TransactionIdIsNormal(xid)); \
///     if (!TransactionIdIsValid(((PageHeader) (page))->pd_prune_xid) || \
///         TransactionIdPrecedes(xid, ((PageHeader) (page))->pd_prune_xid)) \
///         ((PageHeader) (page))->pd_prune_xid = (xid); \
/// } while (0)
/// ```
///
/// Every caller passes a TransactionId; `xid` is evaluated once here, where
/// the macro evaluates it up to three times (no caller's argument has a
/// side effect).
#[inline(always)]
pub unsafe fn PageSetPrunable(page: Page, xid: TransactionId) {
    Assert!(TransactionIdIsNormal(xid));
    if !TransactionIdIsValid((*(page as PageHeader)).pd_prune_xid)
        || TransactionIdPrecedes(xid, (*(page as PageHeader)).pd_prune_xid)
    {
        (*(page as PageHeader)).pd_prune_xid = xid;
    }
}

/// ```c
/// #define PageClearPrunable(page) \
///     (((PageHeader) (page))->pd_prune_xid = InvalidTransactionId)
/// ```
#[inline(always)]
pub unsafe fn PageClearPrunable(page: Page) {
    (*(page as PageHeader)).pd_prune_xid = InvalidTransactionId;
}

/// ```c
/// static inline bool
/// PageIsAllVisible(const PageData *page)
/// {
///     return ((const PageHeaderData *) page)->pd_flags & PD_ALL_VISIBLE;
/// }
/// ```
///
/// pd_flags (uint16) is promoted to int; the int result converts to bool.
#[inline(always)]
pub unsafe fn PageIsAllVisible(page: *const PageData) -> bool {
    ((*(page as *const PageHeaderData)).pd_flags as c_int & PD_ALL_VISIBLE) != 0
}

/// ```c
/// static inline bool
/// PageIsFull(const PageData *page)
/// {
///     return ((const PageHeaderData *) page)->pd_flags & PD_PAGE_FULL;
/// }
/// ```
///
/// pd_flags (uint16) is promoted to int; the int result converts to bool.
#[inline(always)]
pub unsafe fn PageIsFull(page: *const PageData) -> bool {
    ((*(page as *const PageHeaderData)).pd_flags as c_int & PD_PAGE_FULL) != 0
}

/// ```c
/// static inline TransactionId
/// PageGetPruneXid(const PageData *page)
/// {
///     return ((const PageHeaderData *) page)->pd_prune_xid;
/// }
/// ```
#[inline(always)]
pub unsafe fn PageGetPruneXid(page: *const PageData) -> TransactionId {
    (*(page as *const PageHeaderData)).pd_prune_xid
}

/* added by e51 */

/// ```c
/// static inline void
/// PageSetFull(Page page)
/// {
///     ((PageHeader) page)->pd_flags |= PD_PAGE_FULL;
/// }
/// ```
///
/// Computed in int and truncated to the uint16 field.
#[inline(always)]
pub unsafe fn PageSetFull(page: Page) {
    (*(page as PageHeader)).pd_flags =
        ((*(page as PageHeader)).pd_flags as c_int | PD_PAGE_FULL) as uint16;
}
