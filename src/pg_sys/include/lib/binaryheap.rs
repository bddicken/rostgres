//! Twins of the macros in src/include/lib/binaryheap.h.

use crate::*;

/// `#define binaryheap_empty(h) ((h)->bh_size == 0)`
#[inline(always)]
pub unsafe fn binaryheap_empty(h: *const binaryheap) -> bool {
    (*h).bh_size == 0
}
