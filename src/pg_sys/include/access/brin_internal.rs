//! Twins of the macros in src/include/access/brin_internal.h.

use crate::*;

/// the size of a BrinOpcInfo for the given number of columns
///
/// ```c
/// #define SizeofBrinOpcInfo(ncols) \
///     (offsetof(BrinOpcInfo, oi_typcache) + sizeof(TypeCacheEntry *) * ncols)
/// ```
///
/// Computed in size_t; every caller passes a small int constant.
#[inline(always)]
pub const fn SizeofBrinOpcInfo(ncols: usize) -> usize {
    core::mem::offset_of!(BrinOpcInfo, oi_typcache) + size_of::<*mut TypeCacheEntry>() * ncols
}
