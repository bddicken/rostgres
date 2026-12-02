//! Twins of the inline functions in src/include/port/atomics.h.
//!
//! Each public function of atomics.h calls a `_impl` function that the
//! architecture's header (port/atomics/arch-*.h), the compiler's
//! (port/atomics/generic-gcc.h) or port/atomics/generic.h provides.  The
//! twins carry the public function's body and give the `_impl` its effect:
//!
//! * `pg_atomic_init_u32_impl` is generic.h's plain store to `ptr->value`
//!   (no barrier), a volatile write here.
//! * `pg_atomic_fetch_add_u32_impl` is `__sync_fetch_and_add` (generic-gcc.h)
//!   or `lock xaddl` (arch-x86.h), and `pg_atomic_fetch_sub_u32_impl` is
//!   `__sync_fetch_and_sub` (generic-gcc.h): read-modify-write operations
//!   with full barrier semantics, which `Ordering::SeqCst` gives.
//! * `pg_atomic_add_fetch_u32_impl` and `pg_atomic_sub_fetch_u32_impl` are
//!   generic.h's: the fetch form, then the same arithmetic on the old value,
//!   in uint32.
//!
//! Only what ported files use so far is here.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::*;

/// pg_atomic_init_u32 - initialize atomic variable
///
/// Has to be done before any concurrent usage..
///
/// No barrier semantics.
#[inline(always)]
pub unsafe fn pg_atomic_init_u32(ptr: *mut pg_atomic_uint32, val: uint32) {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);

    /* pg_atomic_init_u32_impl(ptr, val): ptr->value = val_ */
    core::ptr::write_volatile(&raw mut (*ptr).value, val);
}

/// pg_atomic_add_fetch_u32 - atomically add to variable
///
/// Returns the value of ptr after the arithmetic operation.
///
/// Full barrier semantics.
#[inline(always)]
pub unsafe fn pg_atomic_add_fetch_u32(ptr: *mut pg_atomic_uint32, add_: int32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);
    /* pg_atomic_add_fetch_u32_impl: pg_atomic_fetch_add_u32_impl(ptr, add_) + add_ */
    AtomicU32::from_ptr(&raw mut (*ptr).value)
        .fetch_add(add_ as uint32, Ordering::SeqCst)
        .wrapping_add(add_ as uint32)
}

/// pg_atomic_sub_fetch_u32 - atomically subtract from variable
///
/// Returns the value of ptr after the arithmetic operation. Note that sub_ may
/// not be INT_MIN due to platform limitations.
///
/// Full barrier semantics.
#[inline(always)]
pub unsafe fn pg_atomic_sub_fetch_u32(ptr: *mut pg_atomic_uint32, sub_: int32) -> uint32 {
    /* AssertPointerAlignment(ptr, 4) */
    Assert!(TYPEALIGN(4, ptr as usize) == ptr as usize);
    Assert!(sub_ != crate::libc::INT_MIN);
    /* pg_atomic_sub_fetch_u32_impl: pg_atomic_fetch_sub_u32_impl(ptr, sub_) - sub_ */
    AtomicU32::from_ptr(&raw mut (*ptr).value)
        .fetch_sub(sub_ as uint32, Ordering::SeqCst)
        .wrapping_sub(sub_ as uint32)
}
