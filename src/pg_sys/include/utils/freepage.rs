//! Twins of the macros in src/include/utils/freepage.h.
//!
//! The pointer arithmetic is wrapping: `base` may be NULL when the manager
//! works on backend-private memory (see FreePageManagerInitialize).

use core::ffi::*;

use crate::*;

/// ```c
/// #define fpm_page_to_pointer(base, page) \
///     (StaticAssertVariableIsOfTypeMacro(page, Size), \
///      (base) + FPM_PAGE_SIZE * (page))
/// ```
#[inline(always)]
pub fn fpm_page_to_pointer(base: *mut c_char, page: Size) -> *mut c_char {
    base.wrapping_add((FPM_PAGE_SIZE as Size).wrapping_mul(page))
}

/// ```c
/// #define fpm_pointer_to_page(base, ptr) \
///     (((Size) (((char *) (ptr)) - (base))) / FPM_PAGE_SIZE)
/// ```
#[inline(always)]
pub fn fpm_pointer_to_page<T>(base: *mut c_char, ptr: *mut T) -> Size {
    (ptr.addr().wrapping_sub(base.addr()) as Size) / FPM_PAGE_SIZE as Size
}

/// ```c
/// #define fpm_size_to_pages(sz) \
///     (((sz) + FPM_PAGE_SIZE - 1) / FPM_PAGE_SIZE)
/// ```
///
/// Every caller passes a `Size`.
#[inline(always)]
pub fn fpm_size_to_pages(sz: Size) -> Size {
    sz.wrapping_add(FPM_PAGE_SIZE as Size).wrapping_sub(1) / FPM_PAGE_SIZE as Size
}

/// ```c
/// #define fpm_pointer_is_page_aligned(base, ptr) \
///     (((Size) (((char *) (ptr)) - (base))) % FPM_PAGE_SIZE == 0)
/// ```
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
#[inline(always)]
pub fn fpm_pointer_is_page_aligned<T>(base: *mut c_char, ptr: *mut T) -> bool {
    (ptr.addr().wrapping_sub(base.addr()) as Size) % FPM_PAGE_SIZE as Size == 0
}

/// ```c
/// #define fpm_relptr_is_page_aligned(base, relptr) \
///     (relptr_offset(relptr) % FPM_PAGE_SIZE == 0)
/// ```
#[allow(clippy::manual_is_multiple_of)] /* the C's % */
#[inline(always)]
pub fn fpm_relptr_is_page_aligned<R: Relptr>(_base: *mut c_char, relptr: R) -> bool {
    relptr_offset(relptr) % FPM_PAGE_SIZE as Size == 0
}

/// ```c
/// #define fpm_segment_base(fpm) \
///     (((char *) fpm) - relptr_offset(fpm->self))
/// ```
#[inline(always)]
pub unsafe fn fpm_segment_base(fpm: *mut FreePageManager) -> *mut c_char {
    fpm.cast::<c_char>()
        .wrapping_sub(relptr_offset(unsafe { (*fpm).self_ }))
}

/// `#define fpm_largest(fpm) (fpm->contiguous_pages)`
#[inline(always)]
pub unsafe fn fpm_largest(fpm: *mut FreePageManager) -> Size {
    unsafe { (*fpm).contiguous_pages }
}
