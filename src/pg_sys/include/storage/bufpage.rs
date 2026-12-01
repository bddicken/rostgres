//! Twins of the macros and inline functions in src/include/storage/bufpage.h.

use core::ffi::*;
use core::mem::offset_of;

use crate::*;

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
