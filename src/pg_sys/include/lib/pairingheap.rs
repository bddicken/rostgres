//! Twins of the macros in src/include/lib/pairingheap.h.

use crate::pairingheap;

/// Resets the heap to be empty.
///
/// `#define pairingheap_reset(h) ((h)->ph_root = NULL)`
#[inline(always)]
pub unsafe fn pairingheap_reset(h: *mut pairingheap) {
    (*h).ph_root = core::ptr::null_mut();
}

/// Is the heap empty?
///
/// `#define pairingheap_is_empty(h) ((h)->ph_root == NULL)`
#[inline(always)]
pub unsafe fn pairingheap_is_empty(h: *const pairingheap) -> bool {
    (*h).ph_root.is_null()
}
