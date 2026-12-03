//! Twins of the inline function and macro in src/include/port/pg_numa.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// With USE_LIBNUMA:
///
/// ```c
/// /*
///  * This is required on Linux, before pg_numa_query_pages() as we
///  * need to page-fault before move_pages(2) syscall returns valid results.
///  */
/// static inline void
/// pg_numa_touch_mem_if_required(void *ptr)
/// {
///     volatile uint64 touch pg_attribute_unused();
///
///     touch = *(volatile uint64 *) ptr;
/// }
/// ```
///
/// Both the read and the store to the volatile local are volatile
/// accesses, as in the C.
#[cfg(USE_LIBNUMA)]
#[inline(always)]
pub unsafe fn pg_numa_touch_mem_if_required(ptr: *mut c_void) {
    #[allow(unused_assignments)]
    let mut touch: uint64 = 0;

    core::ptr::write_volatile(
        &raw mut touch,
        core::ptr::read_volatile(ptr as *const uint64),
    );
}

/// Without USE_LIBNUMA:
///
/// ```c
/// #define pg_numa_touch_mem_if_required(ptr) \
///     do {} while(0)
/// ```
///
/// The macro does not evaluate its argument; every caller passes an
/// expression without side effects (`page_ptrs[i]` in shmem.c), which the
/// twin's call evaluates to no effect.
#[cfg(not(USE_LIBNUMA))]
#[inline(always)]
pub unsafe fn pg_numa_touch_mem_if_required(_ptr: *mut c_void) {}
