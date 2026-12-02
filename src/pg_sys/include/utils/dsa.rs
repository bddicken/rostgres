//! Twins of the macros in src/include/utils/dsa.h.

use core::ffi::*;

use crate::*;

/// ```c
/// #if SIZEOF_DSA_POINTER == 4
/// ...
/// #else
/// typedef uint64 dsa_pointer;
/// typedef pg_atomic_uint64 dsa_pointer_atomic;
/// #define dsa_pointer_atomic_init pg_atomic_init_u64
/// #define dsa_pointer_atomic_read pg_atomic_read_u64
/// #define dsa_pointer_atomic_write pg_atomic_write_u64
/// #define dsa_pointer_atomic_fetch_add pg_atomic_fetch_add_u64
/// #define dsa_pointer_atomic_compare_exchange pg_atomic_compare_exchange_u64
/// ...
/// #endif
/// ```
///
/// The 4-byte branch is for platforms without 64-bit atomics or with a
/// 4-byte size_t, which pg_sys does not support (port/atomics.rs); there
/// bindgen makes dsa_pointer_atomic a pg_atomic_uint32 and these twins fail
/// to compile.
#[inline(always)]
pub unsafe fn dsa_pointer_atomic_init(ptr: *mut dsa_pointer_atomic, val: dsa_pointer) {
    pg_atomic_init_u64(ptr, val)
}

/// `#define dsa_pointer_atomic_read pg_atomic_read_u64`; see dsa_pointer_atomic_init.
#[inline(always)]
pub unsafe fn dsa_pointer_atomic_read(ptr: *mut dsa_pointer_atomic) -> dsa_pointer {
    pg_atomic_read_u64(ptr)
}

/// `#define dsa_pointer_atomic_write pg_atomic_write_u64`; see dsa_pointer_atomic_init.
#[inline(always)]
pub unsafe fn dsa_pointer_atomic_write(ptr: *mut dsa_pointer_atomic, val: dsa_pointer) {
    pg_atomic_write_u64(ptr, val)
}

/// `#define dsa_pointer_atomic_compare_exchange pg_atomic_compare_exchange_u64`;
/// see dsa_pointer_atomic_init.
#[inline(always)]
pub unsafe fn dsa_pointer_atomic_compare_exchange(
    ptr: *mut dsa_pointer_atomic,
    expected: *mut dsa_pointer,
    newval: dsa_pointer,
) -> bool {
    pg_atomic_compare_exchange_u64(ptr, expected, newval)
}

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
/// #define dsa_create(tranche_id) \
///     dsa_create_ext(tranche_id, DSA_DEFAULT_INIT_SEGMENT_SIZE, \
///                    DSA_MAX_SEGMENT_SIZE)
/// ```
#[inline(always)]
pub unsafe fn dsa_create(tranche_id: c_int) -> *mut dsa_area {
    dsa_create_ext(
        tranche_id,
        DSA_DEFAULT_INIT_SEGMENT_SIZE,
        DSA_MAX_SEGMENT_SIZE,
    )
}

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
