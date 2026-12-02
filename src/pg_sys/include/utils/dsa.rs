//! Twins of the macros in src/include/utils/dsa.h.

use crate::{DSA_ALLOC_ZERO, dsa_allocate_extended, dsa_area, dsa_pointer};

/// `#define InvalidDsaPointer ((dsa_pointer) 0)`
///
/// A sentinel value for dsa_pointer used to indicate failure to allocate.
pub const InvalidDsaPointer: dsa_pointer = 0;

/// `#define DsaPointerIsValid(x) ((x) != InvalidDsaPointer)`
///
/// Check if a dsa_pointer value is valid.
#[inline(always)]
pub fn DsaPointerIsValid(x: dsa_pointer) -> bool {
    x != InvalidDsaPointer
}

/// `#define dsa_allocate(area, size) dsa_allocate_extended(area, size, 0)`
///
/// Allocate uninitialized memory with error on out-of-memory.
#[inline(always)]
pub unsafe fn dsa_allocate(area: *mut dsa_area, size: usize) -> dsa_pointer {
    dsa_allocate_extended(area, size, 0)
}

/// `#define dsa_allocate0(area, size) dsa_allocate_extended(area, size, DSA_ALLOC_ZERO)`
///
/// Allocate zero-initialized memory with error on out-of-memory.
#[inline(always)]
pub unsafe fn dsa_allocate0(area: *mut dsa_area, size: usize) -> dsa_pointer {
    dsa_allocate_extended(area, size, DSA_ALLOC_ZERO)
}
