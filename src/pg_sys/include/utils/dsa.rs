//! Twins of the macros in src/include/utils/dsa.h.

use core::ffi::*;

use crate::*;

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

/// `#define DSA_MIN_SEGMENT_SIZE ((size_t) (256 * 1024))`
///
/// The minimum size of a DSM segment.
pub const DSA_MIN_SEGMENT_SIZE: Size = (256 * 1024) as Size;

/// `#define DSA_DEFAULT_INIT_SEGMENT_SIZE ((size_t) (1 * 1024 * 1024))`
///
/// The default size of the initial DSM segment that backs a dsa_area.
#[allow(clippy::identity_op)] /* the C's "1 *" */
pub const DSA_DEFAULT_INIT_SEGMENT_SIZE: Size = (1 * 1024 * 1024) as Size;

/// `#define DSA_MAX_SEGMENT_SIZE ((size_t) 1 << DSA_OFFSET_WIDTH)`
///
/// The maximum size of a DSM segment.  DSA_OFFSET_WIDTH (27 or 40, chosen
/// by the header's #if on SIZEOF_DSA_POINTER) comes from the bindings, which
/// follow that #if.
pub const DSA_MAX_SEGMENT_SIZE: Size = (1 as Size) << DSA_OFFSET_WIDTH;

/// `#define DSA_HANDLE_INVALID ((dsa_handle) DSM_HANDLE_INVALID)`
///
/// Sentinel value to use for invalid dsa_handles.
pub const DSA_HANDLE_INVALID: dsa_handle = DSM_HANDLE_INVALID as dsa_handle;

/// ```c
/// #define dsa_create_in_place(place, size, tranche_id, segment) \
///     dsa_create_in_place_ext(place, size, tranche_id, segment, \
///                             DSA_DEFAULT_INIT_SEGMENT_SIZE, \
///                             DSA_MAX_SEGMENT_SIZE)
/// ```
#[inline(always)]
pub unsafe fn dsa_create_in_place(
    place: *mut c_void,
    size: usize,
    tranche_id: c_int,
    segment: *mut dsm_segment,
) -> *mut dsa_area {
    dsa_create_in_place_ext(
        place,
        size,
        tranche_id,
        segment,
        DSA_DEFAULT_INIT_SEGMENT_SIZE,
        DSA_MAX_SEGMENT_SIZE,
    )
}
