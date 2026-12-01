//! Twins of the inline functions in src/include/common/kwlookup.h.

use core::ffi::*;

use crate::*;

/// Code that wants to retrieve the text of the N'th keyword should use this.
///
/// ```c
/// static inline const char *
/// GetScanKeyword(int n, const ScanKeywordList *keywords)
/// {
///     return keywords->kw_string + keywords->kw_offsets[n];
/// }
/// ```
///
/// The uint16 offset is promoted to int and added to the pointer.
#[inline(always)]
pub unsafe fn GetScanKeyword(n: c_int, keywords: *const ScanKeywordList) -> *const c_char {
    (*keywords)
        .kw_string
        .offset(*(*keywords).kw_offsets.offset(n as isize) as c_int as isize)
}
