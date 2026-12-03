//! Twins of the macros in src/include/lib/binaryheap.h.

use crate::*;

/// `#define binaryheap_empty(h) ((h)->bh_size == 0)`
#[inline(always)]
pub unsafe fn binaryheap_empty(h: *const binaryheap) -> bool {
    (*h).bh_size == 0
}

/// `#define binaryheap_size(h) ((h)->bh_size)`
///
/// bh_size is an int.
#[inline(always)]
pub unsafe fn binaryheap_size(h: *const binaryheap) -> core::ffi::c_int {
    (*h).bh_size
}
